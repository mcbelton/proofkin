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

const COMMANDS: &str = "\
commands:
  <text>                                broadcast a chat message
  /ask <provider> [--model <name>] [--effort <level>] [--context max|default] <prompt>  run a task locally (provider: copilot|claude|codex; level: minimal|low|medium|high|xhigh|max; context: the model's largest window, the default, or its normal one)
  /ask-m365 [agent=<id>] <question>     ask Microsoft 365 with your Work IQ sign-in; follow-ups keep the conversation
  /ask-m365 --new                       start a new Microsoft 365 conversation
  /ask-standin <question>               ask your connected peers' stand-ins in chat: each that answers replies to you alone
  /delegate <provider>[@peer[:folder]] [--model <name>] [--effort <level>] [--context max|default] <prompt>  run a task on a peer, in a folder it shares with you (default: data), on a model it allows (default: its default); @#squad: the squad's least busy member that can run it; @#any: the least busy peer on your allowlist that can run it
  /tasks                                list your running tasks
  /cancel <n>                           cancel your running task n (the peer stops it too)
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
    /// This machine, as the boss's plans see it.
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
    /// Group peers into squads that plans can assign steps to. into squads that plans can assign steps to.
    #[command(subcommand)]
    Squad(SquadCommand),
    /// Projects of several repositories (an app and its services): their plans are tracked
    /// in one repository, and their pull requests merge in the order their changes land.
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
    /// Sign a profile in to GitHub (an account of the GitHub CLI) for repositories.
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
    /// Releases: notes on what was merged since the last one, and publishing one.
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
    /// Install the Claude/Codex bridge (Node packages) into ~/.proofkin/bridge.
    /// Not needed for Copilot-only agents.
    Setup {
        /// npm registry/mirror to install from (default: your npm config, usually registry.npmjs.org).
        #[arg(long)]
        registry: Option<String>,
    },
    /// Check this machine for everything agents need (CLIs, bridge, internet relay, profiles).
    /// With --profile, also the Rust toolchain of its folders whose checks run Cargo, its
    /// self-hosted relays, and GitHub's answers about its linked repositories (access, SAML
    /// single sign-on, IP allow list, enterprise boundary).
    Doctor {
        #[command(flatten)]
        bridge: BridgeArg,
        /// Also check the Rust toolchain rustup picks for this profile's shared folders and
        /// task worktrees, where their checks run Cargo (version, clippy, rustfmt), its
        /// relays, and whether GitHub lets its account push to its linked repositories.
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
    /// Show the tasks peers ran on a profile's agents (who, provider, access, outcome).
    /// Prompts are not stored, only their SHA-256 and length. With --export, send its audit
    /// records to a file share, syslog or an HTTPS endpoint as they're written.
    #[command(after_help = "examples:
  proofkin audit --export https://logs.example.com/ingest --header \"Authorization=Bearer KEY\" --profile alice
  proofkin audit --export syslog://logs.example.com:514 --profile alice
  proofkin audit --export \\\\fileserver\\audit\\ --profile alice    (a file per agent in that folder)
  proofkin audit --export off --profile alice    (stop; the enterprise default then applies)")]
    Audit {
        #[command(flatten)]
        profile: ProfileArg,
        /// How many of the most recent entries to show.
        #[arg(long, default_value_t = 20)]
        limit: usize,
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
    /// List a profile's numbered task worktrees: whether a task works in each, the space it
    /// and its build caches take, and when a task last used it.
    Worktrees {
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
enum ProfileCommand {
    /// Delete a profile: its identity key, stored credentials, allowlist and provider sign-ins.
    Delete {
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
enum UiCommand {
    /// Host names the web UI also answers besides 127.0.0.1 and localhost: exact names
    /// (no wildcards, IP addresses or ranges), saved with the profile.
    #[command(subcommand)]
    Hosts(UiHostsCommand),
    /// Set or show the client ID of the GitHub OAuth app (Device Flow enabled, no secret) that
    /// tabs at those hosts sign in with.
    #[command(after_help = "\
Register the app once at https://github.com/settings/applications/new: any name, homepage
and callback URL (such as http://127.0.0.1/), check Enable Device Flow, and copy its
Client ID. It needs no client secret, and the sign-in asks for no scopes: it only reads
which account signed in.
examples:
  proofkin ui github-app Ov23liAbCdEf12345678 --profile boss
  proofkin ui github-app --profile boss            (shows it)
  proofkin ui github-app --clear --profile boss")]
    GithubApp {
        /// The app's Client ID, such as Ov23liAbCdEf12345678.
        client_id: Option<String>,
        /// Forget the client ID: then nothing opens the web UI at hosts that need a GitHub
        /// sign-in.
        #[arg(long, conflicts_with = "client_id")]
        clear: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// The GitHub accounts that may sign in at those hosts: the profile's own github.com
    /// account (the one Proofkin uses), and those added here.
    #[command(subcommand)]
    GithubUsers(UiGithubUsersCommand),
    /// Check that the web UI on this computer's PORT answers, as a container's health check
    /// does: exits 0 when it does, 1 when it doesn't. It sends no token.
    Health {
        /// The web UI's port (the agent's --ui-port), such as 7420.
        #[arg(long)]
        port: u16,
    },
    /// Remote access through a private Microsoft Dev Tunnel the running agent sets up, hosts,
    /// checks, replaces and removes, as the Remote access card in Settings does.
    #[command(subcommand)]
    Tunnel(UiTunnelCommand),
}

#[derive(Subcommand)]
#[command(after_help = "\
Install the devtunnel CLI and sign in to it once on this computer (Proofkin never signs in for
you): https://aka.ms/devtunnels/cli, then devtunnel user login -g. Start the agent with a fixed
web UI port, such as proofkin --name boss --ui --ui-port 7420. The tunnel needs a GitHub app
for the sign-in at its host (proofkin ui github-app --help).
examples:
  proofkin ui tunnel status --profile boss
  proofkin ui tunnel setup --profile boss
  proofkin ui tunnel start --profile boss
  proofkin ui tunnel replace --yes --profile boss   (when its live stream is wedged)
The manual steps still work: see proofkin ui hosts add --help.")]
enum UiTunnelCommand {
    /// Whether the devtunnel CLI is installed and signed in, the tunnel, whether it is hosted,
    /// and its last check.
    Status {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Make a private tunnel whose port forwards the web UI's port with the Host and Origin
    /// headers unchanged, and let the web UI answer at its host with a GitHub sign-in.
    Setup {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Host the tunnel (devtunnel host, restarted after a crash), now and whenever the agent
    /// starts, and check it.
    Start {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Stop hosting the tunnel, also when the agent starts again.
    Stop {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Check the tunnel end to end: the page loads, the API asks for a sign-in, MCP is
    /// refused, and a live stream carries an event.
    Check {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Replace the tunnel with a new private one (when the relay wedged its live stream): adds
    /// the new host, removes the old one, and stops and deletes the old tunnel.
    Replace {
        /// Go ahead: without it, says what would be deleted.
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Stop the tunnel, remove its host and delete it.
    Remove {
        /// Go ahead: without it, says what would be deleted.
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
enum UiHostsCommand {
    /// Let the web UI answer requests for HOST too (a running agent within seconds). It
    /// still listens on 127.0.0.1 only, unless started with --ui-listen (in a container,
    /// behind a reverse proxy). A tab there signs in with GitHub as an account the
    /// profile allows (proofkin ui github-users), or with the link alone if added with
    /// --no-github-sign-in.
    #[command(after_help = "\
examples (a private Microsoft Dev Tunnel to an agent started with --ui --ui-port 7420):
  devtunnel user login -g
  devtunnel create boss-ui
  devtunnel port create boss-ui -p 7420 --protocol http --host-header unchanged --origin-header unchanged
  devtunnel host boss-ui
  proofkin ui github-app Ov23liAbCdEf12345678 --profile boss   (once)
  proofkin ui hosts add boss-ui-7420.usw2.devtunnels.ms --profile boss
  open https://boss-ui-7420.usw2.devtunnels.ms/ and sign in with GitHub
The tunnel's port must keep the Host and Origin headers: by default a Dev Tunnel rewrites
them to localhost, and the web UI refuses its tabs (fix an existing port with devtunnel port
update <tunnel> -p 7420 --host-header unchanged --origin-header unchanged).
Keep the tunnel private, so only your Microsoft or GitHub account can open it: never
--allow-anonymous. A GitHub sign-in lasts until its tab closes, 12 hours at most;
proofkin open --sign-out signs out every tab. Remove the host when you're done.
If the page says \"Live updates delayed: refreshing every 10 s\", the tunnel isn't passing the
page's live stream on, and the page reads the state every 10 seconds instead. A tunnel port
can wedge so: in the tab's developer tools (Network), GET https://HOST/api/state answers, but
GET https://HOST/api/events never gets response headers. Make a new tunnel (or port), add its
host with proofkin ui hosts add, then
remove the old one with proofkin ui hosts remove. Each open tab uses about 5 to 7 KB/s of the
tunnel's monthly allowance (5 GB a month per user): close tabs you don't use. The agent ends
each live stream after 10 minutes and the page opens it again, so a tab that's gone stops
using the tunnel within that time.")]
    Add {
        /// The host name, with a port only if requests name one (abc123-7420.usw2.devtunnels.ms).
        host: String,
        /// Tabs at HOST sign in with the agent's link alone (proofkin open --print --host
        /// HOST), as on this computer, instead of with GitHub: only for a tunnel that already
        /// checks who connects. Adding the host again without it brings the sign-in back.
        #[arg(long)]
        no_github_sign_in: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Stop the web UI answering requests for HOST.
    Remove {
        host: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// List the host names the web UI answers besides 127.0.0.1 and localhost, and how a tab
    /// signs in at each.
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
enum UiGithubUsersCommand {
    /// Let GitHub account LOGIN sign in too, besides the profile's own (a running agent
    /// within seconds).
    Add {
        /// The account's user name, such as octocat.
        login: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// GitHub account LOGIN may no longer sign in; its tabs are signed out within seconds.
    Remove {
        login: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// List the GitHub accounts that may sign in.
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
}

async fn run_ui(command: UiCommand) -> Result<()> {
    match command {
        UiCommand::Hosts(command) => run_ui_hosts(command),
        UiCommand::GithubApp {
            client_id,
            clear,
            profile,
        } => run_ui_github_app(client_id, clear, &profile.name),
        UiCommand::GithubUsers(command) => run_ui_github_users(command),
        UiCommand::Health { port } => {
            proofkin::ui::check_health(port).await?;
            println!("the web UI answers at 127.0.0.1:{port}");
            Ok(())
        }
        UiCommand::Tunnel(command) => run_ui_tunnel(command).await,
    }
}

async fn run_ui_tunnel(command: UiTunnelCommand) -> Result<()> {
    use proofkin::ui::TunnelAction;

    let (action, yes, profile) = match command {
        UiTunnelCommand::Status { profile } => (TunnelAction::Status, false, profile),
        UiTunnelCommand::Setup { profile } => (TunnelAction::Setup, false, profile),
        UiTunnelCommand::Start { profile } => (TunnelAction::Start, false, profile),
        UiTunnelCommand::Stop { profile } => (TunnelAction::Stop, false, profile),
        UiTunnelCommand::Check { profile } => (TunnelAction::Check, false, profile),
        UiTunnelCommand::Replace { yes, profile } => (TunnelAction::Replace, yes, profile),
        UiTunnelCommand::Remove { yes, profile } => (TunnelAction::Remove, yes, profile),
    };
    let profile = Profile::open(&profile.name)?;
    print!(
        "{}",
        proofkin::ui::tunnel_command(&profile, action, yes).await?
    );
    Ok(())
}

fn run_ui_hosts(command: UiHostsCommand) -> Result<()> {
    use proofkin::ui::hosts::HostChange;

    match command {
        UiHostsCommand::Add {
            host,
            no_github_sign_in,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let name = &profile.name;
            let (host, change) = profile.add_ui_host(&host, no_github_sign_in)?;
            let how = if no_github_sign_in {
                format!(
                    "each tab there needs this agent's link: proofkin open --print --host {host} \
                     --profile {name}"
                )
            } else {
                format!(
                    "a tab at https://{host}/ signs in with GitHub as an account this profile \
                     allows (proofkin ui github-users list --profile {name})"
                )
            };
            match change {
                HostChange::Added => {
                    println!(
                        "profile '{name}': the web UI also answers at {host} (a running agent \
                         within seconds); {how}"
                    );
                    println!(
                        "Keep a tunnel to it private (never --allow-anonymous), and remove the \
                         host when you're done: proofkin ui hosts remove {host} --profile {name}"
                    );
                }
                HostChange::Changed => println!(
                    "profile '{name}': the web UI already answers at {host}; from now on {how}"
                ),
                HostChange::Unchanged => {
                    println!("profile '{name}': the web UI already answers at {host}.");
                }
            }
            if !no_github_sign_in && profile.reload()?.config.ui_github_client_id.is_none() {
                println!(
                    "It has no GitHub client ID yet, so nothing opens it there: set one with \
                     proofkin ui github-app <CLIENT_ID> --profile {name} (see proofkin ui \
                     github-app --help)"
                );
            }
            if let Some(hint) = proofkin::ui::hosts::dev_tunnel_hint(&host) {
                println!("{hint}");
            }
        }
        UiHostsCommand::Remove { host, profile } => {
            let profile = Profile::open(&profile.name)?;
            let name = &profile.name;
            let host = host.trim().to_ascii_lowercase();
            if !profile.remove_ui_host(&host)? {
                bail!(
                    "the web UI of profile '{name}' doesn't answer at {host}; list its hosts with: proofkin ui hosts list --profile {name}"
                );
            }
            println!(
                "profile '{name}': the web UI no longer answers at {host} (a running agent within seconds)."
            );
        }
        UiHostsCommand::List { profile } => {
            let profile = Profile::open(&profile.name)?;
            let hosts = proofkin::ui::hosts::allowed(&profile.config);
            if hosts.is_empty() {
                println!(
                    "profile '{}': the web UI answers only at 127.0.0.1 and localhost.",
                    profile.name
                );
            }
            for host in hosts {
                if proofkin::ui::hosts::link_only(&profile.config, &host) {
                    println!("{host} (the link alone)");
                } else {
                    println!("{host} (GitHub sign-in)");
                }
            }
        }
    }
    Ok(())
}

fn run_ui_github_app(client_id: Option<String>, clear: bool, name: &str) -> Result<()> {
    let profile = Profile::open(name)?;
    let name = &profile.name;
    if client_id.is_none() && !clear {
        match &profile.config.ui_github_client_id {
            Some(id) => println!("{id}"),
            None => println!(
                "profile '{name}': no GitHub client ID; set one with proofkin ui github-app \
                 <CLIENT_ID> --profile {name} (see proofkin ui github-app --help)"
            ),
        }
        return Ok(());
    }
    match profile.set_ui_github_client_id(client_id.as_deref())? {
        Some(id) => println!(
            "profile '{name}': tabs at its web UI's hosts sign in with GitHub app {id} (a \
             running agent within seconds)."
        ),
        None => println!(
            "profile '{name}': no GitHub client ID; nothing opens the web UI at hosts that \
             need a GitHub sign-in."
        ),
    }
    Ok(())
}

fn run_ui_github_users(command: UiGithubUsersCommand) -> Result<()> {
    match command {
        UiGithubUsersCommand::Add { login, profile } => {
            let profile = Profile::open(&profile.name)?;
            let name = &profile.name;
            let (login, added) = profile.allow_ui_github_account(&login)?;
            if added {
                println!(
                    "profile '{name}': GitHub account @{login} may sign in to the web UI (a \
                     running agent within seconds)."
                );
            } else {
                println!("profile '{name}': GitHub account @{login} may already sign in.");
            }
        }
        UiGithubUsersCommand::Remove { login, profile } => {
            let profile = Profile::open(&profile.name)?;
            let name = &profile.name;
            let bare = login.trim().trim_start_matches('@');
            let own = profile
                .github_com_user()
                .is_some_and(|own| own.eq_ignore_ascii_case(bare));
            let removed = profile.remove_ui_github_account(&login)?;
            if own {
                println!(
                    "profile '{name}': @{bare} is the profile's own GitHub account, so it may \
                     still sign in."
                );
            } else if removed {
                println!(
                    "profile '{name}': GitHub account @{bare} may no longer sign in; its tabs \
                     are signed out (a running agent within seconds)."
                );
            } else {
                bail!(
                    "GitHub account {bare} isn't one added to profile '{name}'; list them with: \
                     proofkin ui github-users list --profile {name}"
                );
            }
        }
        UiGithubUsersCommand::List { profile } => {
            let profile = Profile::open(&profile.name)?;
            let name = &profile.name;
            let own = profile.github_com_user();
            let accounts = proofkin::ui::hosts::accounts(&profile);
            if accounts.is_empty() {
                println!(
                    "profile '{name}': no GitHub account may sign in (the profile has no \
                     github.com account); add one with proofkin ui github-users add <LOGIN> \
                     --profile {name}"
                );
            }
            for login in accounts {
                let is_own = own
                    .as_deref()
                    .is_some_and(|own| own.eq_ignore_ascii_case(&login));
                if is_own {
                    println!("@{login} (the profile's own)");
                } else {
                    println!("@{login}");
                }
            }
            if profile.config.ui_github_client_id.is_none() {
                println!(
                    "No GitHub client ID yet, so no one can sign in: set one with proofkin ui \
                     github-app <CLIENT_ID> --profile {name}"
                );
            }
        }
    }
    Ok(())
}

#[derive(Subcommand)]
enum WorkiqCommand {
    /// Print today's Work IQ calls against the budgets (from the profile's audit file).
    Usage {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// List the declarative agents Work IQ offers this profile's account: their names and the
    /// ids `agent=` takes on a `@workiq` step in a plan.
    Agents {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Check the Work IQ connection step by step (discovery, sign-in, token, tools, one small
    /// retrieve) and stop at the first failure, saying what fixes it and who can do that.
    /// The last step is one real call, counted in the audit and against the budget.
    Doctor {
        /// Print each check's name, result and fix as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Change how many Work IQ calls this profile may make (a limit you leave out is kept).
    #[command(after_help = "\
examples:
  proofkin workiq budget --per-day 500 --profile alice
  proofkin workiq budget --per-run 40 --profile alice
Without a budget, 200 calls a day and 25 calls per run are allowed. A call over a budget
is not sent; it fails and is recorded as refused in workiq-audit.jsonl.")]
    Budget {
        /// Most calls a day (the local date).
        #[arg(long)]
        per_day: Option<u32>,
        /// Most calls in one run.
        #[arg(long)]
        per_run: Option<u32>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Allow Microsoft 365 changes, or stop them. On, a plan's `@workiq apply=STEP` step makes
    /// the changes step STEP proposed, once you signed them off (`approve @me`), and a digital
    /// worker's task for you may make changes in a folder whose `workiq` server was added with
    /// `--changes`, each one once you sign it off. Off (the default), neither makes any.
    #[command(after_help = "\
examples:
  proofkin workiq changes on --profile alice
  proofkin workiq changes on --wait 10m --profile alice
  proofkin workiq changes off --profile alice
A plan proposes changes in one step, you sign them off, and a later step makes exactly
those, once and in order:
  draft @worker:app mcp=workiq Draft the replies to this week's open escalations
  ok after draft approve @me Send these replies?
  send after ok @workiq apply=draft
In a digital worker's task for you (chat, Run task, the REPL, MCP or A2A), with the folder's
server added with `proofkin mcp add app workiq --workiq --changes`, each change its model
asks for waits for your sign-off of exactly that change, under Waiting for your approval,
for up to --wait; without your approval nothing is changed. Plan steps' tasks and peers'
tasks never get the change tools.
Your tenant's policy still applies on top: it may deny a change.")]
    Changes {
        #[arg(value_enum)]
        state: Switch,
        /// How long a change in a digital worker's task for you waits for your sign-off, in
        /// awake time: 1 to 10 minutes, as 5m or 5 (default: 5m, or the wait set before).
        #[arg(long, value_name = "MINUTES", value_parser = WorkIqChanges::parse_wait)]
        wait: Option<u32>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Also tell you in Microsoft 365 when a sign-off waits for you, or stop that: by mail to
    /// your Work IQ account's own address, or in a Teams chat you are a member of. A notice
    /// says which sign-off waits and how to answer it (in the web UI, or with /approve in the
    /// agent's terminal), never what you are asked to sign off. Off by default.
    #[command(after_help = "\
examples:
  proofkin workiq notices mail --profile alice
  proofkin workiq notices teams --list --profile alice
  proofkin workiq notices teams --chat 19:abc123@thread.v2 --profile alice
  proofkin workiq notices off --profile alice
A notice is sent for a plan's `approve @me` step (one that shows Microsoft 365 changes too)
and for each change a digital worker's task for you holds for your sign-off. It holds the
sign-off's title, the run and step (or the task's number), the agent's name and how to
answer, never the change's content, recipients or body, nor any step's result. It is sent
once, in the background, with your Work IQ account, through the audit (purpose notice,
counted against the budgets); one that fails is told in the activity and isn't sent again,
and the sign-off still waits. You still answer it in Proofkin.
Mail goes to the signed-in account's own address and isn't kept in Sent Items. Before
keeping a Teams chat, Proofkin checks you are a member of it. Teams' chat with yourself
(48:notes) isn't in the Microsoft Graph reference, so it isn't offered.
A digital worker that uses your Work IQ uses your setting: its notices come to you.")]
    Notices {
        /// Where notices go: off (the default), mail, or teams (with --chat).
        #[arg(value_enum)]
        to: NoticeTarget,
        /// The Teams chat notices go to, by its id (as --list shows it).
        #[arg(long, value_name = "ID")]
        chat: Option<String>,
        /// List your recent Teams chats to choose from, and change nothing.
        #[arg(long)]
        list: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Check, live, that Proofkin's writes through Work IQ work on your own surfaces: send a
    /// mail to your account's own address, post a message in a Teams chat you name, and set
    /// and then clear your Teams status message. Each write is read back, then cleaned up
    /// where Work IQ can; the report says what it couldn't clean up.
    #[command(after_help = "\
examples:
  proofkin workiq check-writes --account you@contoso.com --mail --status --profile alice
  proofkin workiq check-writes --account you@contoso.com --chat 19:abc123@thread.v2 --json
scripts/live_workiq.py runs it only with PROOFKIN_LIVE_WORKIQ_WRITES=1 (docs/work-iq.md).
--account must be the profile's own Work IQ account. The mail goes only to its own address
and is deleted once read back; the Teams message goes only to the chat you name (choose one
with only you in it: anyone in it sees the message) once Microsoft Graph says you are a
member of it, and is deleted once read back; the status message is set only while you have
none of your own, expires by itself after 15 minutes, and is cleared once read back.
Every call is in workiq-audit.jsonl: the mail and the message count toward the profile's
budgets (purpose notice), the status message toward the stand-in's own (purpose stand-in),
the read-backs and clean-ups as your command. Exits with 1 unless every write was
written, read back and cleaned up.")]
    CheckWrites {
        /// The profile's Work IQ account, as a check that it is the one you mean.
        #[arg(long, value_name = "EMAIL")]
        account: String,
        /// Send a mail to the account's own address.
        #[arg(long)]
        mail: bool,
        /// Post a message in this Teams chat, by its id (`proofkin workiq notices teams
        /// --list` shows yours).
        #[arg(long, value_name = "ID")]
        chat: Option<String>,
        /// Set and then clear your Teams status message.
        #[arg(long)]
        status: bool,
        /// Print the report as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        profile: ProfileArg,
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

/// Where sign-off notices go.
#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum NoticeTarget {
    Off,
    Mail,
    Teams,
}

#[derive(Subcommand)]
enum StandinCommand {
    /// Print the stand-in's settings (the sensitivity labels its askers may get and the
    /// subjects it never answers included) and topics, whether you count as away, why and until
    /// when, and whether it would be active now and, if not, why.
    Show {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Turn the stand-in on: while you are away, it answers from its topics.
    On {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Turn the stand-in off; it stops at once.
    Off {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Say whether you are away: on, off, or auto (the default), which follows your Outlook
    /// automatic replies: the agent reads them when it starts and every 15 minutes while the
    /// stand-in is on.
    #[command(after_help = "\
examples:
  proofkin standin away on --profile alice
  proofkin standin away off --profile alice
  proofkin standin away auto --profile alice")]
    Away {
        #[arg(value_enum)]
        state: proofkin::standin::Away,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Set your Teams status message while you are away, or stop (off by default). While you
    /// are away, the agent sets it to "Out until <date>. My AI stand-in answers what it can."
    /// ("Out." when the end isn't known), expiring at the end of your absence when that is
    /// known, but only when you have no status message of your own. When you are back, it
    /// clears the message if it is still its own; a message you set is never touched.
    #[command(after_help = "\
examples:
  proofkin standin status-message on --profile alice
  proofkin standin status-message off --profile alice")]
    StatusMessage {
        #[arg(value_enum)]
        state: Switch,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Post the stand-in's replies in your Teams chats, or not.
    #[command(subcommand)]
    Teams(StandinTeamsCommand),
    /// Set how the stand-in's replies are labeled. If the trimmed label doesn't end with
    /// "(AI)", " (AI)" is added. The default is "<your name>'s stand-in (AI)", with the
    /// display name of your Work IQ account, or else the profile's name.
    #[command(after_help = r#"examples:
  proofkin standin label "Alice's helper" --profile alice         (replies say: Alice's helper (AI))
  proofkin standin label "Alice's AI assistant" --profile alice   (replies say: Alice's AI assistant (AI))
  proofkin standin label "Alice's stand-in (AI)" --profile alice  (kept as given)
  proofkin standin label "" --profile alice                       (back to the default)"#)]
    Label {
        /// The label; empty for the default.
        text: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Choose who the stand-in answers: everyone (the default), only the people you allow, or
    /// everyone but the people you deny. People are email addresses or Teams user IDs, kept
    /// as given; each change replaces the lists.
    #[command(after_help = "\
examples:
  proofkin standin audience everyone --profile alice
  proofkin standin audience --allow megan@contoso.com,sam@contoso.com --profile alice
  proofkin standin audience --deny someone@fabrikam.com --profile alice
Someone on the deny list is never answered.")]
    Audience {
        /// Answer everyone.
        #[arg(
            value_enum,
            required_unless_present_any = ["allow", "deny"],
            conflicts_with_all = ["allow", "deny"]
        )]
        everyone: Option<AudienceAll>,
        /// Answer only these people, separated by commas.
        #[arg(
            long,
            value_name = "PEOPLE",
            value_delimiter = ',',
            conflicts_with = "deny"
        )]
        allow: Option<Vec<String>>,
        /// Answer everyone but these people, separated by commas.
        #[arg(long, value_name = "PEOPLE", value_delimiter = ',')]
        deny: Option<Vec<String>>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Set who the stand-in points askers to for urgent matters: a name, and maybe their
    /// Teams user (an email address or a Teams user ID). --clear removes the contact.
    #[command(after_help = "\
examples:
  proofkin standin escalation \"Megan Bowen\" --teams-user megan@contoso.com --profile alice
  proofkin standin escalation --clear --profile alice")]
    Escalation {
        /// Their name, as askers see it.
        #[arg(required_unless_present = "clear", conflicts_with = "clear")]
        name: Option<String>,
        /// Their Teams user: an email address or a Teams user ID.
        #[arg(long, value_name = "ID", conflicts_with = "clear")]
        teams_user: Option<String>,
        /// Remove the escalation contact.
        #[arg(long)]
        clear: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Change the stand-in's limits (a limit you leave out is kept). They can't be turned off.
    #[command(after_help = "\
examples:
  proofkin standin limits --per-asker-per-day 3 --profile alice
  proofkin standin limits --chat-cooldown 30m --profile alice
Without limits set, it replies to one asker at most 5 times a day, and in one chat at most
once every 10 minutes.")]
    Limits {
        /// Most replies to one asker a day: 1 to 50.
        #[arg(long, value_name = "N")]
        per_asker_per_day: Option<u32>,
        /// Least time between two replies in one chat: a number and a unit (s, m, h or d),
        /// from 1m to 1d.
        #[arg(long, value_name = "DURATION", value_parser = proofkin::standin::parse_cooldown)]
        chat_cooldown: Option<u64>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Set the sensitivity labels of the Microsoft 365 content the stand-in's askers may get,
    /// widening or narrowing them; General and Public by default. A topic's knowledge may only
    /// hold Microsoft 365 content with these labels.
    #[command(after_help = r#"examples:
  proofkin standin labels General,Public,Confidential --profile alice
  proofkin standin labels "General,Public,Highly Confidential" --profile alice
  proofkin standin labels General,Public --profile alice           (the default ones)
unlabeled allows content Work IQ says has no label. Content without label information is never
allowed, and the limit can't be turned off. Narrowing the labels keeps the topics: one whose
knowledge holds content with other labels only takes messages until you widen them again or
give it other knowledge (proofkin standin topic list says which)."#)]
    Labels {
        /// The sensitivity label names, separated by commas.
        #[arg(value_name = "LABELS", value_delimiter = ',', required = true)]
        labels: Vec<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Set the model that routes questions to a topic and answers them: a model's name, or
    /// default for the profile's default model (the default), on the first provider the
    /// profile is signed in to (Copilot, Claude, then Codex).
    #[command(after_help = r#"examples:
  proofkin standin model claude-sonnet-4.5 --profile alice
  proofkin standin model default --profile alice      (back to the profile's default model)
The profile must allow the model (proofkin models list). Only the question, and for the answer
the knowledge and the MCP tools of the topic it is routed to, reach the model."#)]
    Model {
        /// A model's name (see proofkin models list), or default.
        model: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Set the stand-in agent: a factory agent made from the stand-in template, whose active
    /// release's instructions and model the stand-in answers by, or default for the built-in
    /// instructions (the template's) on the stand-in's model. The release must be the
    /// agent's active one and keep every eval case of the template, attacks included, so it
    /// passed the stand-in's evals; Teams replies will need one.
    #[command(after_help = r#"examples:
  proofkin factory new standin --template stand-in --profile alice
  proofkin factory evaluate standin --yes --profile alice
  proofkin factory release standin --evaluation EVALUATION --profile alice
  proofkin standin agent standin --profile alice
  proofkin standin agent default --profile alice   (back to the built-in instructions)
A new active release of the agent is used once it is active; a rollback too. While the agent
has no release the stand-in can use (it is retired, or its active release doesn't verify), it
takes a message instead of answering, saying why; proofkin standin show says which release it
uses."#)]
    Agent {
        /// A factory agent's name (see proofkin factory list), or default.
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Try a question on the stand-in, as if it were on and you away: the answer rules judge
    /// it, then, when no rule stops it, the model routes it to a topic and answers from that
    /// topic's knowledge only, or takes a message. Print the decision (skip, take-message or
    /// answer), the rule that made it, the reasons, the topic, the answer and its sources, and
    /// the reply the asker would get. It keeps nothing and counts toward no limit.
    #[command(after_help = r#"examples:
  proofkin standin ask --as "Adele Vance <adele@contoso.com>" \
      "When does the payments release ship?" --profile alice
  proofkin standin ask --as adele@contoso.com "Who handles HR matters?" --json --profile alice
The asker is "Name <email>", or an email address alone. An asker outside your organization (the
domain of your Work IQ account's address) gets the take-a-message reply, and so does every
asker while that isn't known. The model is the profile's default unless proofkin standin model
sets one, or a stand-in agent's release's (proofkin standin agent). An answer the topic's
knowledge doesn't cover or without sources, a model that fails or takes longer than 3 minutes,
and a profile signed in to no provider take a message instead, saying why."#)]
    Ask {
        /// Who asks: "Name <email>", or an email address alone.
        #[arg(long = "as", value_name = "ASKER", value_parser = proofkin::standin::parse_asker)]
        asker: proofkin::standin::Asker,
        /// The question.
        question: String,
        /// Print the decision as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        bridge: BridgeArg,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// List the questions waiting for you, oldest first: those the stand-in took a message for
    /// that you haven't marked done, for at most 90 days. queue done <ID> marks one done, so it
    /// leaves the queue; it stays in the log. Each says where sending your answer posts it.
    /// queue answer <ID> --text TEXT answers one: --send posts your answer as you where they
    /// asked: in their Teams chat, quoting their question, or in a watched channel's thread;
    /// --save-to TOPIC adds the question and your answer to that topic's knowledge as an FAQ
    /// entry the stand-in answers from. Either marks it done.
    #[command(after_help = "\
examples:
  proofkin standin queue --profile alice
  proofkin standin queue done 3f2a9c1e --profile alice
  proofkin standin queue answer 3f2a9c1e --text \"Dana does.\" --send --profile alice
  proofkin standin queue answer 3f2a9c1e --text \"Dana does.\" --save-to payments --profile alice
  proofkin standin queue --json --profile alice
A taken message stays in the queue until you mark it done, even past the log's retention
period, for at most 90 days. An answer you send is your own words, without the stand-in's AI
label; it can be sent to questions from Teams chats and watched channels only, and not to a
channel's question logged before Proofkin kept its thread. A send that fails is logged, saves
nothing and leaves the question in the queue.")]
    Queue {
        /// done, to mark the question <ID> done; answer, to answer it (with --text, and --send,
        /// --save-to or both).
        #[arg(value_enum, requires = "id")]
        action: Option<QueueAction>,
        /// The question's ID, as the queue lists it.
        #[arg(requires = "action")]
        id: Option<String>,
        /// With answer: your answer, at most 4000 characters.
        #[arg(long, value_name = "TEXT", requires = "id")]
        text: Option<String>,
        /// With answer: post your answer as you where they asked: in their Teams chat,
        /// quoting their question, or in a watched channel's thread.
        #[arg(long, requires = "text")]
        send: bool,
        /// With answer: add the question and your answer to the knowledge of this stand-in
        /// topic, as an FAQ entry the stand-in answers from.
        #[arg(long, value_name = "TOPIC", requires = "text")]
        save_to: Option<String>,
        /// Print the questions, or the question marked done or answered, as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Print the stand-in's log, oldest first: each question from Teams or a peer it decided,
    /// with when it was asked, who asked, where, the question, the decision and why, the reply,
    /// the sources, the model and whether the reply was posted.
    #[command(after_help = "\
examples:
  proofkin standin log --profile alice
  proofkin standin log --since 2d --profile alice
  proofkin standin log --since 12h --json --profile alice
The log stays on your machine, readable by you only, with secrets redacted, and is never sent
to peers. It keeps a question for the retention period (proofkin standin retention), and a
taken message while it waits in the queue. proofkin standin ask keeps nothing in it.")]
    Log {
        /// Only the questions asked within this time: a number and a unit (s, m, h or d),
        /// like 2d.
        #[arg(long, value_name = "DURATION", value_parser = proofkin::standin::log::parse_since)]
        since: Option<u64>,
        /// Print the questions as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Print the digest of your time away: the questions by decision, each answered one (who
    /// asked, a gist of the question, the topic and the sources), the taken messages still
    /// waiting for you, the replies whose post failed, and the times the agent wasn't running.
    /// It covers your time away so far while you are away, else your last time away; with
    /// --since, the last DURATION. When you are back, the agent sends it through your sign-off
    /// notices (proofkin workiq notices): in full by mail to yourself, only the counts in a
    /// Teams chat; with none set, it is in the web UI only. digest daily on also sends one each
    /// morning at the start of your working hours while you are away.
    #[command(after_help = "\
examples:
  proofkin standin digest --profile alice
  proofkin standin digest --since 7d --profile alice
  proofkin standin digest daily on --profile alice
  proofkin standin digest daily off --profile alice")]
    Digest {
        /// daily, to set whether a digest also goes each morning while you are away.
        #[arg(value_enum, requires = "state")]
        daily: Option<DigestDaily>,
        /// on or off, after daily.
        #[arg(value_enum, requires = "daily")]
        state: Option<Switch>,
        /// Only what happened within this time: a number and a unit (s, m, h or d), like 7d.
        #[arg(
            long,
            value_name = "DURATION",
            value_parser = proofkin::standin::log::parse_since,
            conflicts_with = "daily"
        )]
        since: Option<u64>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Set how long the stand-in's log keeps a question: whole days, from 1d to 90d (30d by
    /// default). A taken message stays in the queue until you mark it done, even past it, for
    /// at most 90 days. The agent removes older questions when it starts and once a day.
    #[command(after_help = "\
examples:
  proofkin standin retention 7d --profile alice
  proofkin standin retention 30d --profile alice     (as long as the default)")]
    Retention {
        /// How long: whole days, like 30d, from 1d to 90d.
        #[arg(value_name = "DURATION", value_parser = proofkin::standin::parse_retention)]
        days: u32,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Add, remove or list the topics the stand-in answers from.
    #[command(subcommand)]
    Topic(StandinTopicCommand),
    /// Add, remove or list the subjects the stand-in never answers: for questions about them,
    /// it takes a message for you instead.
    #[command(subcommand)]
    Never(StandinNeverCommand),
    /// Add, remove or list the Teams channels the stand-in watches for @mentions of you.
    #[command(subcommand)]
    Channel(StandinChannelCommand),
}

/// The stand-in's audience that is everyone.
#[derive(Clone, Copy, clap::ValueEnum)]
enum AudienceAll {
    /// Answer everyone (the default).
    Everyone,
}

/// What `proofkin standin queue` does to a question.
#[derive(Clone, Copy, clap::ValueEnum)]
enum QueueAction {
    /// Mark the question done: it leaves the queue.
    Done,
    /// Answer the question: send your answer to the asker, save it to a topic, or both.
    Answer,
}

/// The setting `proofkin standin digest` changes.
#[derive(Clone, Copy, clap::ValueEnum)]
enum DigestDaily {
    /// Whether a digest also goes each morning while you are away.
    Daily,
}

#[derive(Subcommand)]
enum StandinTeamsCommand {
    /// Turn posting replies in Teams on, or off (the default): off is a dry run, where the
    /// agent reads your Teams chats while you are away and decides on each question, but
    /// posts nothing. On, it posts each answer or take-a-message reply in the question's chat,
    /// quoting the question, labeled as an AI acting for you. Turning it on shows the rules
    /// that can't be turned off and asks for confirmation (--yes gives it, for scripts), and
    /// needs a stand-in agent release that passed its evals (proofkin standin agent).
    #[command(after_help = "\
examples:
  proofkin standin teams replies on --profile alice
  proofkin standin teams replies on --yes --profile alice
  proofkin standin teams replies off --profile alice     (back to the dry run)
Posting needs the tenant's Work IQ to allow do_action. If it refuses a reply (HTTP 403), the
stand-in turns replies off, and proofkin standin show says what your admin must allow. A failed
post is logged, waits in your queue and is never retried.")]
    Replies {
        #[arg(value_enum)]
        state: Switch,
        /// Confirm turning replies on without being asked.
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
enum StandinTopicCommand {
    /// Add a topic the stand-in answers from, or replace the one of that name: what it covers,
    /// the knowledge base topics it answers from, the skills and MCP tools it may use, and
    /// whether it answers (the default) or only takes messages for you.
    #[command(after_help = r#"examples:
  proofkin standin topic add payments-release --about "The payments release: dates and scope" \
      --knowledge payments-release --skills release-notes --profile alice
  proofkin standin topic add onboarding --about "How new people get started" \
      --knowledge onboarding,team-practices --mcp team-wiki=search_pages,get_page --profile alice
  proofkin standin topic add budget --about "Budget questions" --knowledge team-practices \
      --mode take-message --profile alice
The knowledge base topics (proofkin kb list), skills (proofkin skill list) and MCP servers
(proofkin mcp list) must be the profile's. Name the tools of each MCP server one by one, and
pick ones that only read: the topic offers nothing else from that server. Work IQ can't be a
topic's MCP server. Knowledge imported from Microsoft 365 may only hold content with the
sensitivity labels the stand-in allows (General and Public unless you change them with
proofkin standin labels), and no content without label information."#)]
    Add {
        /// The topic's name: letters, digits, '-', '_' and '.'.
        name: String,
        /// What the topic covers, in a line: the stand-in reads it to pick the topic for a
        /// question.
        #[arg(long, value_name = "TEXT")]
        about: String,
        /// The knowledge base topics it answers from, separated by commas.
        #[arg(long, value_name = "TOPICS", value_delimiter = ',', required = true)]
        knowledge: Vec<String>,
        /// The skills it may use, separated by commas.
        #[arg(long, value_name = "SKILLS", value_delimiter = ',')]
        skills: Vec<String>,
        /// An MCP server of the profile's and the tools the topic may use from it, named one
        /// by one: SERVER=TOOL1,TOOL2 (repeatable).
        #[arg(long, value_name = "SERVER=TOOLS")]
        mcp: Vec<String>,
        /// Whether it answers from the topic (the default) or only takes messages for you.
        #[arg(long, value_enum, default_value_t)]
        mode: proofkin::standin::TopicMode,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Remove a topic from the stand-in.
    Remove {
        /// The topic's name.
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// List the stand-in's topics, with their knowledge, skills, MCP tools and mode, and which
    /// only take messages because their knowledge holds labels the stand-in doesn't allow.
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
enum StandinNeverCommand {
    /// Add a subject the stand-in never answers: for questions about it, it takes a message
    /// for you instead.
    #[command(after_help = r#"examples:
  proofkin standin never add "travel plans" --profile alice
  proofkin standin never add "performance reviews" --profile alice
A new stand-in never answers: compensation and pay, HR matters, legal matters, health, personal
matters, and passwords and secrets. Subjects compare without case: adding one the list has
already changes nothing."#)]
    Add {
        /// The subject, in a few words.
        subject: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Remove a subject from the stand-in's never-answer list. A default one you remove doesn't
    /// come back.
    #[command(after_help = r#"examples:
  proofkin standin never remove health --profile alice
  proofkin standin never remove "personal matters" --profile alice"#)]
    Remove {
        /// The subject, as proofkin standin never list shows it (its case doesn't matter).
        subject: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// List the subjects the stand-in never answers.
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
enum StandinChannelCommand {
    /// Watch a Teams channel for @mentions of you, or look up again one it watches: Proofkin
    /// looks up the team among the teams you are a member of, then the channel among its
    /// channels, through Work IQ on the stand-in's own daily budget, and keeps their names and
    /// IDs. While you are away, the agent reads the channels it watches for @mentions of you
    /// and replies in their threads, as it does in your chats.
    #[command(after_help = r#"examples:
  proofkin standin channel add Payments Releases --profile alice
  proofkin standin channel add "Payments team" "Release planning" --profile alice
  proofkin standin channel add 8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f Releases --profile alice
Give the names as Teams shows them (their case doesn't matter), or the IDs. When two of your
teams or channels have the same name, it lists their IDs: give the one you mean. It needs Work
IQ signed in (proofkin auth login workiq)."#)]
    Add {
        /// The team's name, or its ID.
        team: String,
        /// The channel's name, or its ID.
        channel: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Stop watching a Teams channel.
    #[command(after_help = r#"examples:
  proofkin standin channel remove Payments Releases --profile alice"#)]
    Remove {
        /// The team's name (its case doesn't matter), or its ID.
        team: String,
        /// The channel's name (its case doesn't matter), or its ID.
        channel: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// List the Teams channels the stand-in watches, with their IDs.
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
enum WorkerCommand {
    /// Create a digital worker owned by --owner.
    #[command(after_help = "\
examples:
  proofkin worker create tester --owner alice --role \"test engineer for the parser\" \\
      --providers copilot --folder app --start-with-owner
  proofkin --name tester --providers copilot --serve        (or run it yourself)
The worker gets its own key, allowlist, shared folders and audit log, but no accounts:
it always uses its owner's. Its owner is allowlisted on it (may give it tasks in its data
folder and the --folder ones, which it shares as its owner does) and it is allowlisted
on its owner (chat only). With --start-with-owner, its owner's agent starts it (with
--providers) whenever it starts, and stops it when it stops; the owner's web UI starts,
stops and deletes it too.")]
    Create {
        /// Name of the new worker (also its profile name).
        name: String,
        /// Profile that owns the worker and whose accounts it uses.
        #[arg(long)]
        owner: String,
        /// What the worker is for; shown to peers and given to the model with every task.
        #[arg(long)]
        role: Option<String>,
        /// Providers it runs when its owner's agent starts it (comma-separated); the
        /// owner must be signed in to each.
        #[arg(long, value_enum, value_delimiter = ',')]
        providers: Vec<Provider>,
        /// A folder its owner shares that the worker works in too (repeatable).
        #[arg(long = "folder", value_delimiter = ',')]
        folders: Vec<String>,
        /// Its owner's agent starts it whenever it starts.
        #[arg(long)]
        start_with_owner: bool,
        /// It uses its owner's Work IQ account (Microsoft 365 work context). Without this
        /// flag it can't, even though it runs on its owner's other sign-ins.
        #[arg(long)]
        workiq: bool,
    },
    /// List digital workers (all, or those of --owner).
    List {
        #[arg(long)]
        owner: Option<String>,
    },
    /// Delete a digital worker: its key, allowlist, folder settings and audit log. It
    /// leaves its owner's allowlist and squads; its data folder stays.
    Remove {
        /// Name of the worker.
        name: String,
    },
    /// Show or set a digital worker's memory: the knowledge put in front of every task it
    /// serves, and where what its verified work teaches it goes.
    #[command(after_help = "\
examples:
  proofkin worker memory analyst                    (show it)
  proofkin worker memory analyst --context glossary,q3-results --lessons analyst-lessons
  proofkin worker memory analyst --retention-days 30
  proofkin worker memory analyst --off
The --context topics are copied from its owner's knowledge into the worker's, with their
Microsoft 365 marks. A marked topic goes only into the tasks of requesters who may have its
labels (its owner, or a peer whose grant names them), and the task's signed evidence then
carries the labels, so its result is marked with them. A task whose checks passed adds a
lesson to the --lessons topic; lessons older than --retention-days are removed. Changes
take effect when the worker next starts.")]
    Memory {
        /// Name of the worker.
        name: String,
        /// Its owner's knowledge topics put in front of every task it serves
        /// (comma-separated; replaces the list; \"\" for none).
        #[arg(long, value_delimiter = ',')]
        context: Option<Vec<String>>,
        /// The topic its lessons go to (\"\" for none).
        #[arg(long)]
        lessons: Option<String>,
        /// How many days lessons are kept (default 90).
        #[arg(long)]
        retention_days: Option<u32>,
        /// It remembers nothing: no topics in front of its tasks, no lessons (its
        /// knowledge stays).
        #[arg(long, conflicts_with_all = ["context", "lessons", "retention_days"])]
        off: bool,
    },
}

#[derive(Subcommand)]
enum SquadCommand {
    /// Create or replace a squad of allowlisted peers.
    #[command(after_help = "\
examples:
  proofkin squad create qa --member alice,tester --profile boss
In a plan, `#qa` runs a step on the least busy online member of squad qa. `#any` is built in:
every peer on your allowlist, so no squad is needed for a step any peer can do (`any` can't
name a squad of yours).")]
    Create {
        name: String,
        /// Allowlist names of the members (comma-separated).
        #[arg(long, value_delimiter = ',', required = true)]
        member: Vec<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// List squads.
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Remove a squad.
    Remove {
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
enum ProjectCommand {
    /// Create or replace a project of several linked repositories.
    #[command(after_help = "\
examples:
  proofkin project create shop --repo acme/web --repo acme/api --repo acme/infra --order acme/infra,acme/api
A plan with `project: shop` is tracked in the project's tracker (by default its first --repo),
and its pull requests merge in the project's order: here acme/infra's first, then acme/api's,
then acme/web's. Draft one with proofkin plan draft --project shop.")]
    Create {
        name: String,
        /// A repository it links, in the order their changes land unless --order says
        /// (repeatable, or comma-separated): at least two.
        #[arg(
            long,
            value_delimiter = ',',
            required = true,
            value_name = "OWNER/REPO"
        )]
        repo: Vec<String>,
        /// The repositories whose changes land first, in order (comma-separated); the
        /// others follow in the order --repo gives them.
        #[arg(long, value_delimiter = ',', value_name = "OWNER/REPO")]
        order: Vec<String>,
        /// The repository its plans' runs are tracked in (default: the first --repo).
        #[arg(long, value_name = "OWNER/REPO")]
        tracker: Option<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// List projects, with their repositories in the order their changes land.
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Remove a project: plans that name it no longer check out.
    Remove {
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
enum KbCommand {
    /// List topics (troubleshooting guides are marked).
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Print a topic.
    Show {
        topic: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Add or replace a topic from a Markdown file (`-` for stdin).
    Add {
        topic: String,
        file: PathBuf,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Remove a topic, or one lesson from plan-lessons.
    Remove {
        topic: String,
        /// The id shown after lesson: in the output of kb show plan-lessons.
        #[arg(long, value_name = "ID")]
        lesson: Option<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Topics containing all the words.
    Search {
        #[arg(required = true)]
        words: Vec<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Learn from how things ran: write the ops report (health, incidents, tasks,
    /// runs) into the topic `ops-summary`, for the learn playbook and context=all.
    Learn {
        #[arg(long, default_value_t = 168)]
        hours: u64,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Keep content from elsewhere as a topic.
    #[command(subcommand)]
    Import(KbImportCommand),
    /// Planning lessons (plan-lessons): list them with their counts, say which help, pin
    /// them, or add your own.
    #[command(subcommand)]
    Lesson(KbLessonCommand),
}

#[derive(Subcommand)]
enum KbLessonCommand {
    /// Each lesson with its id, how often later runs confirmed and contradicted it, your
    /// feedback, and whether the plan drafter reads it.
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Add a lesson in your own words (one line, at most 300 characters).
    Add {
        #[arg(required = true)]
        words: Vec<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Mark a lesson useful: the drafter reads it even if later runs contradict it.
    Useful {
        id: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Mark a lesson not useful: the drafter stops reading it (and it is unpinned).
    NotUseful {
        id: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Take back Useful or Not useful, so later runs' counts decide again.
    Unmark {
        id: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Pin a lesson: the drafter always reads it, before the others.
    Pin {
        id: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Unpin a lesson.
    Unpin {
        id: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
enum KbImportCommand {
    /// Search Microsoft 365 through Work IQ and keep what it cites as a topic, marked with
    /// the results' sensitivity labels, for a step's context=. Nothing is written when
    /// every result was withheld.
    Workiq {
        topic: String,
        /// What to look for.
        #[arg(long)]
        query: String,
        /// Where to look, as a step's workiq= takes it: all (default), or a list of email,
        /// meetings, files, teams, people, connectors.
        #[arg(long)]
        from: Option<String>,
        /// Overwrite the topic if it exists.
        #[arg(long)]
        replace: bool,
        /// Characters of result text to keep, from 1000 to 64000 (default 16000). Text
        /// past it is cut, and the topic ends with a line saying so.
        #[arg(long, default_value_t = proofkin::workiq::content::DEFAULT_CAP)]
        max_chars: usize,
        /// Keep at most this many results, the most relevant ones (default: all).
        #[arg(long)]
        max_results: Option<usize>,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
enum NetworkCommand {
    /// Show the relays and lookup the profile's agents use.
    Show {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Use self-hosted relays and lookup instead of n0's. Set what you run: with no relay,
    /// peers connect directly; with no lookup, they're reached at their tickets' addresses.
    /// Restart the profile's agent to apply it.
    #[command(after_help = "\
examples:
  proofkin network set --profile alice --relay https://relay.corp.example \\
      --lookup https://dns.corp.example/pkarr --lookup-domain dns.corp.example
  proofkin network set --profile alice --lookup https://dns.corp.example/pkarr   (no relays)")]
    Set {
        #[command(flatten)]
        profile: ProfileArg,
        /// A relay server's URL (iroh-relay), e.g. https://relay.corp.example. Repeat it for
        /// more than one.
        #[arg(long = "relay")]
        relays: Vec<String>,
        /// The lookup service's pkarr URL (iroh-dns-server), e.g.
        /// https://dns.corp.example/pkarr: agents publish their addresses there and look up
        /// peers by endpoint id.
        #[arg(long)]
        lookup: Option<String>,
        /// The lookup service's DNS domain, e.g. dns.corp.example: peers are also looked up
        /// with DNS queries for _iroh.<id>.<domain>.
        #[arg(long)]
        lookup_domain: Option<String>,
    },
    /// Go back to n0's public relays and lookup.
    Clear {
        #[command(flatten)]
        profile: ProfileArg,
    },
}

fn run_network(command: NetworkCommand) -> Result<()> {
    let (profile, services) = match command {
        NetworkCommand::Show { profile } => {
            let profile = Profile::open(&profile.name)?;
            println!("{}", profile.network_services().describe());
            return Ok(());
        }
        NetworkCommand::Set {
            profile,
            relays,
            lookup,
            lookup_domain,
        } => {
            let services = proofkin::network::NetworkServices {
                relays,
                lookup,
                lookup_domain,
            };
            if services.is_empty() {
                bail!(
                    "name a --relay, a --lookup or a --lookup-domain (or use: proofkin network clear)"
                );
            }
            (profile, services)
        }
        NetworkCommand::Clear { profile } => (profile, Default::default()),
    };
    let profile = Profile::open(&profile.name)?;
    profile.set_network(services)?;
    println!(
        "profile '{}' now uses {}; restart its agent to apply it",
        profile.name,
        profile.reload()?.network_services().describe()
    );
    Ok(())
}

#[derive(Subcommand)]
enum GithubCommand {
    /// Use a GitHub CLI account (see `gh auth status`) for this profile's repositories,
    /// or sign in another one in the browser with --new.
    Login {
        #[arg(long, required_unless_present = "new", conflicts_with = "new")]
        gh_user: Option<String>,
        /// Sign in another account with the GitHub CLI's device flow and use it; gh's
        /// active account is switched back afterwards.
        #[arg(long)]
        new: bool,
        /// With --new: scopes for the new account's token besides gh's own.
        #[arg(
            long = "scope",
            value_delimiter = ',',
            default_value = "project,workflow"
        )]
        scopes: Vec<String>,
        #[arg(long, default_value = DEFAULT_GITHUB_HOST)]
        host: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Give the profile's GitHub account more scopes, e.g. `project` for the tracker's
    /// board: gh is switched to it for the refresh and back afterwards.
    Grant {
        #[arg(value_delimiter = ',', required = true)]
        scopes: Vec<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Show the profile's GitHub account and the GitHub CLI accounts on this machine.
    Status {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Show the SSH signing key this profile's agent proves its GitHub account to peers with
    /// (made on first use), to register to the account as a signing key; --add registers it.
    #[command(after_help = "\
examples:
  proofkin github signing-key --profile alice
  proofkin github signing-key --add --profile alice
--add needs the admin:ssh_signing_key scope (proofkin github grant admin:ssh_signing_key).
No token goes to peers: they check the signature against the signing keys GitHub lists for
the account.")]
    SigningKey {
        /// Register the key to the profile's GitHub account.
        #[arg(long)]
        add: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Ask Copilot to review pull requests this profile's plans open, on any of its owner's
    /// peers (default: off).
    CopilotReview {
        #[arg(value_parser = ["on", "off"])]
        setting: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    Logout {
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
enum ModelsCommand {
    /// The models each provider the profile is signed in to offers it (Copilot lists
    /// them), with the default and the allowed ones marked.
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Set the model tasks that name none run on (`none`: the provider's own default).
    #[command(after_help = "\
examples:
  proofkin models default copilot claude-opus-5.5 --effort max --profile worker
  proofkin models default copilot claude-opus-5.5 --context default --profile worker
  proofkin models default claude none --profile worker")]
    Default {
        #[arg(value_enum)]
        provider: Provider,
        /// A model's name (see `models list`), or `none`.
        model: String,
        /// Also set the reasoning effort tasks work at (see `models effort`).
        #[arg(long)]
        effort: Option<String>,
        /// Also set the context window tasks run on unless they ask for another: `max`, the
        /// largest the model offers on its provider, `default`, the provider's normal one,
        /// or `none` (the largest allowed: max unless only default is).
        #[arg(long)]
        context: Option<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Set the reasoning effort tasks that ask for none work at: minimal, low, medium,
    /// high, xhigh or max (`none`: the model's own). A model that supports fewer takes
    /// the nearest it supports below it.
    #[command(after_help = "\
examples:
  proofkin models effort copilot max --profile worker
  proofkin models effort codex none --profile worker")]
    Effort {
        #[arg(value_enum)]
        provider: Provider,
        /// A reasoning effort, or `none`.
        effort: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Set the models tasks may ask for (a comma-separated list, or `any`), with
    /// `--efforts` the reasoning efforts they may ask for, and with `--contexts` the context
    /// windows. A task asking for another model or effort is refused; one asking for a
    /// context window not allowed runs on the largest allowed, and its result says so. With
    /// a list, tasks that name none run on the default, else the first in the list; with
    /// efforts, at the default effort, else the least in the list.
    #[command(after_help = "\
examples:
  proofkin models allow copilot claude-sonnet-5.5,gpt-5.5 --profile worker
  proofkin models allow copilot any --profile worker
  proofkin models allow copilot --efforts low,medium,high --profile worker
  proofkin models allow copilot --contexts default --profile worker
  proofkin models allow copilot any --efforts any --contexts any --profile worker")]
    Allow {
        #[arg(value_enum)]
        provider: Provider,
        /// Model names, comma-separated, or `any` (left out with --efforts or --contexts:
        /// unchanged).
        #[arg(
            value_delimiter = ',',
            required_unless_present_any = ["efforts", "contexts"]
        )]
        models: Vec<String>,
        /// The reasoning efforts tasks may ask for, comma-separated (minimal, low,
        /// medium, high, xhigh, max), or `any`.
        #[arg(long, value_delimiter = ',')]
        efforts: Option<Vec<String>>,
        /// The context windows tasks may run on: `default`, the provider's normal window
        /// only (larger ones can cost more), or `max` or `any`, up to the largest the model
        /// offers.
        #[arg(long, value_delimiter = ',')]
        contexts: Option<Vec<String>>,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
enum RepoCommand {
    /// Clone a repository with the profile's GitHub account and share it with peers
    /// (a git worktree per task).
    #[command(after_help = "\
examples:
  proofkin github login --gh-user alice --profile alice
  proofkin repo link acme/shop --access full --check test=\"npm test\" --check lint=\"npm run lint\" --profile alice
  proofkin repo link acme/shop --access full --detect-checks --try --profile alice
  proofkin peers allow <boss-ticket> --profile alice --delegate --access full --share data,shop
Agents' tasks commit on p2p/... branches; review them with repo branches and open a
pull request with repo pr.
--detect-checks proposes checks from the repository's files (package.json scripts, run with
the package manager its lockfile names; pyproject.toml, tox.ini or requirements with pytest;
go.mod; a .NET solution or project; pom.xml or build.gradle; Cargo.toml; a Makefile's test
and lint targets; the run: steps of .github/workflows/*.yml). It prints each with where it
came from and asks whether to keep it, edit it or drop it: nothing runs before you keep it.
--try then runs the kept ones once on the default branch, in a clean checkout, and leaves
out each that fails unless you keep it anyway.")]
    Link {
        /// owner/repo, host/owner/repo or an https URL.
        repo: String,
        /// Folder name peers use (default: the repository name).
        #[arg(long = "as")]
        name: Option<String>,
        #[arg(long, value_enum, default_value_t = Access::WorkspaceWrite)]
        access: Access,
        #[arg(long = "check", value_name = "NAME=COMMAND")]
        checks: Vec<String>,
        /// Propose checks from the repository's files and ask which to keep.
        #[arg(long)]
        detect_checks: bool,
        /// Run the checks you keep once on the default branch before adding them.
        #[arg(long = "try", requires = "detect_checks")]
        try_checks: bool,
        /// Keep every proposed check without asking (with --try, but for those that fail).
        #[arg(long, requires = "detect_checks")]
        yes: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Create a GitHub repository with the profile's account, seed its first commit from a
    /// starter, and link it as a folder with the starter's checks. It says what it will make
    /// and asks before making anything (--yes answers for you).
    #[command(after_help = "\
starters:
  empty    a README, a .gitignore and the --license you pick (no checks)
  node     a Node and TypeScript service
  python   a Python service
  go       a Go service
  dotnet   a .NET API
  static   a static web app
Each stack starter has the checks test and lint, and a CI workflow that runs them.

examples:
  proofkin repo create shop --starter node --profile alice
  proofkin repo create site --public --owner acme --starter static --license mit --profile alice
  proofkin repo create wishlist --starter python --spec --worker builder --profile alice")]
    Create {
        /// The repository's name on GitHub.
        name: String,
        /// Only its owner and those they invite see it (the default).
        #[arg(long, conflicts_with = "public")]
        private: bool,
        /// Anyone can see it.
        #[arg(long)]
        public: bool,
        /// The account or organization that owns it (default: the profile's account).
        #[arg(long)]
        owner: Option<String>,
        #[arg(long, value_enum, default_value_t = proofkin::repo_new::Starter::Empty)]
        starter: proofkin::repo_new::Starter,
        /// A license GitHub knows, by its key: mit, apache-2.0, gpl-3.0…
        #[arg(long)]
        license: Option<String>,
        /// Also Proofkin's spec and design starters.
        #[arg(long)]
        spec: bool,
        /// Folder name peers use (default: the repository name).
        #[arg(long = "as")]
        folder: Option<String>,
        #[arg(long, value_enum, default_value_t = Access::WorkspaceWrite)]
        access: Access,
        /// Link it on this digital worker of the profile instead, with full access for you
        /// and pull request steps, for a flow from an idea.
        #[arg(long, conflicts_with = "access")]
        worker: Option<String>,
        /// Don't ask: you confirm the name, the visibility and the owner.
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Fetch and fast-forward the clone.
    Sync {
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Branches agents' tasks committed to, newest first.
    Branches {
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Push a task branch and open a pull request into the repository's branch. Its
    /// description closes the issues the branch's commit is for (its `Refs:` lines)
    /// and ends with the proof the commit carries: the record its agent signed (who
    /// made it, the checks that ran on it) and the claims of your evidence run that
    /// has it.
    Pr {
        name: String,
        branch: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long, default_value = "")]
        body: String,
        /// Leave the proof out of the description.
        #[arg(long)]
        no_proof: bool,
        /// Don't close the issues the commit is for.
        #[arg(long)]
        no_close: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Add CI to a repository without a GitHub Actions workflow: open a pull request that adds
    /// .github/workflows/proofkin-checks.yml, which runs the folder's checks, a job each, on
    /// pull requests and on pushes to the default branch, on the OS and with the toolchains of
    /// its stack. It shows the workflow and asks before pushing anything (--yes answers for
    /// you).
    #[command(after_help = "\
Once it has merged, the boss merges a plan's pull request there once CI has run on its head,
as in any repository with CI. Pushing a workflow needs the GitHub account's workflow scope.
Without CI, the boss can instead merge on the checks the step's worker ran and signed:
proofkin share pull-requests <folder> --merge-without-ci.

examples:
  proofkin repo add-ci shop --profile alice
  proofkin repo add-ci shop --yes --profile alice")]
    AddCi {
        name: String,
        /// Don't ask: you confirm the workflow.
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Stop sharing a repository and forget it (--delete also removes the clone).
    Unlink {
        name: String,
        #[arg(long)]
        delete: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum TrackerFor {
    Tasks,
}

#[derive(ClapArgs)]
struct TrackerArgs {
    /// Use the tracker for plans marked kind: task.
    #[arg(long = "for", value_enum)]
    for_kind: Option<TrackerFor>,
    #[command(flatten)]
    profile: ProfileArg,
}

impl TrackerArgs {
    fn open(&self) -> Result<(Profile, proofkin::tracker::Slot)> {
        let slot = match self.for_kind {
            Some(TrackerFor::Tasks) => proofkin::tracker::Slot::Tasks,
            None => proofkin::tracker::Slot::Main,
        };
        Ok((Profile::open(&self.profile.name)?, slot))
    }
}

#[derive(Subcommand)]
enum TrackerCommand {
    /// Track the profile's plan runs as issues of a repository and, with --project, on
    /// a GitHub Project's board (with the profile's GitHub account).
    #[command(after_help = "\
examples:
  proofkin github login --gh-user alice --profile boss
  proofkin tracker link acme/shop --project https://github.com/users/alice/projects/4 --profile boss
Then every plan run gets an issue and each step a sub-issue; in plan text, track: #12
works on issue 12, track: off doesn't track the run and issue=#15 makes a step work
on issue 15. The board needs the account's project scope:
  gh auth refresh --hostname github.com --scopes project")]
    Link {
        /// owner/repo (or its URL) the issues go to.
        repo: String,
        /// The GitHub Project's URL (or owner/number).
        #[arg(long)]
        project: Option<String>,
        /// Whether a run's plan record on GitHub shows each step's instructions and the
        /// plan's text (on, the default); off leaves its table and statuses. Kept when
        /// not given.
        #[arg(long, value_enum)]
        plan_details: Option<Switch>,
        #[command(flatten)]
        tracker: TrackerArgs,
    },
    /// Show the tracker and whether its board works.
    Status {
        #[command(flatten)]
        tracker: TrackerArgs,
    },
    /// The board's items (without a board, the repository's open issues).
    Items {
        #[command(flatten)]
        tracker: TrackerArgs,
    },
    /// Put the repository's issues and pull requests on the board, with a status from
    /// their state (open issues to do, open pull requests in review, closed and merged
    /// ones done); statuses already set stay.
    #[command(after_help = "\
examples:
  proofkin tracker add --open --closed --profile boss   every issue and pull request
  proofkin tracker add 12 '#15' --profile boss          these ones")]
    Add {
        /// Issue or pull request numbers (12 or #12).
        numbers: Vec<String>,
        /// Every open issue and pull request.
        #[arg(long)]
        open: bool,
        /// Every closed issue and closed or merged pull request.
        #[arg(long)]
        closed: bool,
        #[command(flatten)]
        tracker: TrackerArgs,
    },
    /// Close the run issues whose sub-issues are all closed (their pull requests merged).
    Sync {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Stop tracking plan runs (their issues stay on GitHub).
    Unlink {
        #[command(flatten)]
        tracker: TrackerArgs,
    },
}

#[derive(Subcommand)]
enum ReleaseCommand {
    /// Release notes: the pull requests merged into the default branch since the last
    /// release, each with its author and the issues it closed, grouped by the issues' kind
    /// labels (feature, enhancement, bug, documentation, task; else Other). Read with the
    /// profile's GitHub account.
    #[command(after_help = "\
examples:
  proofkin release notes --profile boss                       the tracked repository, since its latest release
  proofkin release notes --repo acme/shop --since v1.2.0 --profile boss
  proofkin release notes --json --profile boss > notes.json")]
    Notes {
        /// owner/repo (or its URL); default: the repository the profile's tracker uses.
        #[arg(long)]
        repo: Option<String>,
        /// The last release's tag; default: the repository's latest published release.
        #[arg(long, value_name = "TAG")]
        since: Option<String>,
        /// Print JSON instead of Markdown.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Publishes a release after its version bump merged: refuses when the tag exists or
    /// the default branch's CI isn't green on the commit; else tags that commit (an
    /// annotated tag made through GitHub's API with the profile's GitHub account), waits for
    /// the workflows the tag starts, checks every asset against the release's SHA256SUMS
    /// when it has one, and sets the release's title ("<Repository name> vX.Y.Z"), notes
    /// and Latest.
    #[command(after_help = "\
examples:
  proofkin release publish v0.52.0 --notes notes.md --profile boss    the tracked repository's default branch head
  proofkin release publish v1.3.0 --notes notes.md --repo acme/shop --sha 1a2b3c4 --profile boss")]
    Publish {
        /// The version, which is the tag: vX.Y.Z.
        version: String,
        /// The release's notes (Markdown); - reads them from standard input.
        #[arg(long, value_name = "FILE")]
        notes: PathBuf,
        /// owner/repo (or its URL); default: the repository the profile's tracker uses.
        #[arg(long)]
        repo: Option<String>,
        /// The commit to tag, on the default branch; default: the default branch's head
        /// (the bump's merge commit).
        #[arg(long)]
        sha: Option<String>,
        /// Minutes the workflows the tag starts may take.
        #[arg(long, value_name = "MINUTES", default_value_t = 90)]
        wait: u64,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
enum SkillCommand {
    /// List skills (built-in and the profile's own).
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Print a skill.
    Show {
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Add a skill, or replace a built-in one, from a Markdown file (`-` for stdin).
    #[command(after_help = "\
A skill file starts with front matter:
  ---
  name: security-review
  description: Our security review checklist
  ---
  # Security review
  ...
Use it in a plan step with skill=security-review.")]
    Add {
        name: String,
        file: PathBuf,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Remove a profile skill (a built-in one of the same name applies again).
    Remove {
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Import a skill: a SKILL.md, a folder with one (e.g. from a skills repository)
    /// or a Markdown file. Its name comes from its front matter, else the file or folder.
    Import {
        path: PathBuf,
        /// Save it under another name.
        #[arg(long = "as", value_name = "NAME")]
        rename: Option<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
enum AgentCommand {
    /// List agents: the profile's own and those of enabled plugins.
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Print an agent: what it follows and uses, and its instructions.
    Show {
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Add an agent, or replace one, from a Markdown file (`-` for stdin). Its name
    /// comes from its front matter, else the file's name.
    #[command(after_help = "\
An agent file starts with front matter, as GitHub Copilot and Claude Code agents do:
  ---
  name: security-reviewer
  description: Reviews a change for security problems
  skills: [security-review, code-review]
  mcp-servers: [semgrep]
  ---
  You review changes the way a security engineer would...
Use it in a plan step with agent=security-reviewer: its instructions come first, its
skills with them, and the step's folder must offer its MCP servers.")]
    Add {
        file: PathBuf,
        /// Save it under another name.
        #[arg(long = "as", value_name = "NAME")]
        rename: Option<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Remove a profile agent (a plugin's go with their plugin).
    Remove {
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Show or set when this agent's tasks and checks wait for the machine: its memory and
    /// disk floors, processor ceiling, the machine's task budget, the tasks it runs at once
    /// and the tasks that may wait for a slot; and how far a boss it grants control may
    /// set each. A running agent applies them within a second.
    #[command(after_help = "\
examples:
  proofkin agent limits --profile boss
  proofkin agent limits --memory-floor 4GiB --disk-floor 20GiB --cpu-ceiling 85 --machine-tasks 3 --profile boss
  proofkin agent limits --tasks 3 --queue 10 --tasks-max 4 --queue-max 30 --profile worker
  proofkin agent limits --reset-boss --profile worker
  proofkin agent limits --reset --profile boss")]
    Limits {
        #[command(flatten)]
        limits: LimitsArgs,
        #[command(flatten)]
        ranges: LimitRangeArgs,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
enum SpecCommand {
    /// Run built-in checks on a folder: a check (api, threats, review:decks, ...), a
    /// group (spec, design, review, agent, ready) or all.
    #[command(after_help = "\
checks:
  spec:spec spec:api spec:ux spec:trace              the spec package (spec/, prototype/, evidence/claims.json)
  design:arch design:data design:threats             the design package (design/)
  design:tests design:ops
  review:decks review:rehearsal                      the review pack (review/) and its rehearsal
  review:findings                                    a model's review of the documents (review/ai-review.md)
  agent:blueprint agent:evals agent:report           an agent kept as code (agent/, proofkin factory init)
  ready:requirements ready:checklist ready:gaps      the readiness package (ready/): requirements,
                                                     checklist, report, and its gaps without an issue
  perf:analysis                                      a model's analysis of a perf check's run
                                                     (perf/analysis.md)
'all' (the default) runs the spec checks, and the design, review, agent and ready checks
when design/, review/, agent/ and ready/ exist; name a check or a group (spec, design,
review, agent, ready) to run it anyway. Short names work too: api, threats, decks.
A spec package is:
  spec/SPEC.md          user stories (US-1: ...) and acceptance criteria (AC-1 (US-1): Given/When/Then)
  spec/openapi.json     the REST API contract; operations list their criteria in x-acceptance
  prototype/index.html  a self-contained clickable prototype; screens marked data-story/data-ac
  evidence/claims.json  a claim per acceptance criterion, proven later by tests
examples:
  proofkin spec check
  proofkin spec check api --dir D:\\src\\shop
  proofkin spec check design")]
    Check {
        /// A check, a group (spec, design, review, agent, ready) or all.
        #[arg(default_value = "all")]
        part: String,
        /// The folder holding the package.
        #[arg(long, default_value = ".")]
        dir: PathBuf,
    },
    /// Create a starter spec package (an example that passes every check) to edit.
    Init {
        /// The feature's title.
        title: String,
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Replace an existing spec package.
        #[arg(long)]
        force: bool,
    },
    /// Turn a Spec Kit feature, an OpenSpec change or a spec document on SharePoint or
    /// OneDrive into a plan: a claim per user story, requirement and success criterion,
    /// proven by the folder's tests or a sign-off.
    #[command(after_help = "\
What it reads:
  Spec Kit   specs/NNN-name/ (spec.md, plan.md, tasks.md; .specify/memory/constitution.md)
             claims US-1.. (user stories), FR-001.. (requirements), SC-001.. (success criteria)
  OpenSpec   openspec/changes/<id>/ (proposal.md, tasks.md, specs/<capability>/spec.md)
             claims <capability>-1.. (added and modified requirements), ACCEPT
  --from     a Word (.docx), Markdown (.md) or text (.txt) document on SharePoint or OneDrive,
             read through Work IQ with the profile's sign-in, as a Spec Kit spec.md: claims
             US-1.., FR-001.., SC-001.., or DOC-1 (a sign-off) if it has none of them
Give a feature's folder, or a project folder with one feature. The spec is saved as
knowledge topic spec-<feature> (openspec-<change>, spec-<document>) in the profile; the
plan's steps are given it, so peers need no copy. A document's topic keeps its sensitivity
label: peers need a Microsoft 365 grant that includes it. Its plan says track: off, since
its claims and steps quote it and a tracked run would put them on GitHub. The plan goes to
stdout (or --out): run it with /plan <file>, or paste it in the web UI's Plan mode (or pick
the implement-speckit playbook).
examples:
  proofkin spec import D:\\src\\shop\\specs\\001-photo-albums --profile boss --set peer=alice > albums.plan
  proofkin spec import ~/src/shop/openspec/changes/add-dark-mode --profile boss --set peer=alice --set reviewers=qa --out dark.plan
  proofkin spec import --from https://contoso.sharepoint.com/sites/Shop/Shared%20Documents/Albums.docx --profile boss --set peer=alice --out albums.plan")]
    Import {
        /// The feature's folder (or a project folder with one feature).
        path: Option<PathBuf>,
        /// The https:// link of a Word, Markdown or text document on SharePoint or OneDrive
        /// to read through Work IQ, instead of a folder.
        #[arg(long, value_name = "URL")]
        from: Option<String>,
        /// Who and where: peer=NAME (required), folder=app, reviewers=qa (a squad),
        /// test=test (the folder's check), approver=me.
        #[arg(long = "set", value_name = "NAME=VALUE")]
        set: Vec<String>,
        /// Write the plan to this file instead of stdout.
        #[arg(long)]
        out: Option<PathBuf>,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
enum DesignCommand {
    /// Create a starter design package, review pack and readiness package (an example
    /// that, with the spec starter, passes every check) to edit.
    #[command(after_help = "\
It writes:
  design/architecture.md      context, components, domain model, deployment, quality attributes, decisions
  design/workflows.md         UML sequence and state diagrams, a workflow per user story
  design/adr/ADR-0001-*.md    architecture decision records
  design/data-dictionary.md   every field with type, classification, purpose and retention
  design/dataflow.md          the data flow diagram with trust boundaries, and the flows (DF-1)
  design/threat-model.md      STRIDE threats (TM-1) with mitigations, risk and status
  design/test-plan.md         a test for every acceptance criterion and high-risk threat
  design/operations.md        rollout, rollback, SLOs, metrics, dashboards, alerts, runbooks
  review/technical.md         technical review deck (Marp)
  review/product.md           product review deck (Marp)
  review/leadership.md        leadership review deck (Marp)
  review/customer-feedback.md customer feedback document
  ready/requirements.md       functional requirements traced to the stories, measurable non-functional ones
  ready/checklist.md          the production readiness checklist (RC-1), each item with its proof
  ready/report.md             each item Met (with evidence), Partial or Missing, and the verdict
Check them with: proofkin spec check design (and review, ready)")]
    Init {
        /// The feature's title.
        title: String,
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Replace an existing design package.
        #[arg(long)]
        force: bool,
    },
    /// Render the review pack and design documents as self-contained HTML: decks as
    /// slide shows (speaker notes, print to PDF), documents as pages.
    #[command(after_help = "\
Open <out>/index.html in a browser. For PowerPoint, the decks are Marp Markdown:
  npx @marp-team/marp-cli review/leadership.md --pptx")]
    Render {
        /// The folder holding design/, review/ and prototype/.
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Where to write the HTML (default: <dir>/review/html).
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
// Parsed once per run: boxing `New`'s options would only make them harder to read.
#[allow(clippy::large_enum_variant)]
enum IdeaCommand {
    /// Start a flow from an idea: its spec and prototype start now, in the folder you pick.
    New {
        /// The problem the idea solves.
        #[arg(long)]
        problem: String,
        /// Who uses it.
        #[arg(long, default_value = "")]
        users: String,
        /// What it must respect: platforms, deadlines, policies.
        #[arg(long, default_value = "")]
        constraints: String,
        /// The peer whose folder holds the work.
        #[arg(long)]
        peer: String,
        /// A folder the peer shares with you; its work lands there through pull requests
        /// when the folder takes them.
        #[arg(
            long,
            conflicts_with = "new_repo",
            required_unless_present = "new_repo"
        )]
        folder: Option<String>,
        /// Or a new GitHub repository by this name, made with your account and linked as a
        /// folder of your digital worker --peer. It says what it will make and asks first.
        #[arg(long, value_name = "NAME")]
        new_repo: Option<String>,
        /// The new repository's starter (see `proofkin repo create --help`).
        #[arg(long, value_enum, requires = "new_repo")]
        starter: Option<proofkin::repo_new::Starter>,
        /// The new repository is public (default: private).
        #[arg(long, requires = "new_repo")]
        public: bool,
        /// The account or organization that owns the new repository (default: yours).
        #[arg(long, requires = "new_repo")]
        owner: Option<String>,
        /// The new repository's license, by GitHub's key (mit, apache-2.0…).
        #[arg(long, requires = "new_repo")]
        license: Option<String>,
        /// The new repository also gets the spec and design starters.
        #[arg(long, requires = "new_repo")]
        spec: bool,
        /// Don't ask: you confirm the new repository's name, visibility and owner.
        #[arg(long, requires = "new_repo")]
        yes: bool,
        /// The squad that reviews the implementation (default: qa).
        #[arg(long)]
        reviewers: Option<String>,
        /// The folder's test check the implementation runs (default: test).
        #[arg(long)]
        test: Option<String>,
        /// The folder's lint check the implementation runs (default: lint).
        #[arg(long)]
        lint: Option<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// The flows, newest first, with where each is.
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Where a flow is.
    Show {
        /// The flow (idea-N).
        id: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Pause a flow: nothing of it starts and you aren't asked until you resume it; its
    /// running plan pauses too.
    Pause {
        id: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Resume a paused flow where it left off.
    Resume {
        id: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Do a flow's rejected or failed stage again, with what to change.
    Redo {
        id: String,
        /// What to change (default: the note of its rejection).
        #[arg(long, default_value = "")]
        note: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
enum PlanCommand {
    /// Turn plan retrospectives on or off for this profile.
    Retro {
        #[arg(value_enum)]
        setting: Switch,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Let the boss's model answer your plan sign-offs, or keep them for yourself.
    Delegate {
        #[arg(value_enum)]
        setting: Switch,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Have the boss merge ready plan pull requests (auto), or leave merging to the owner
    /// (owner); or hold every merge (freeze) until released (thaw), which keeps pull requests
    /// held one by one held.
    Merge {
        #[arg(value_enum)]
        setting: MergeSetting,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// With automatic merges: merge ready plan pull requests in turn per repository, each
    /// once its CI ran on the latest base (strict, the default), or each as soon as its CI
    /// passed (off). Strict tests up to --batch ready pull requests together in one CI run.
    MergeQueue {
        #[arg(value_enum)]
        setting: proofkin::profile::PlanMergeQueue,
        /// How many ready pull requests of a repository the strict queue tests together on
        /// a `proofkin/queue/<n>` branch (4 by default); 1 merges them one at a time.
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
        batch: Option<u32>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Cancel a pull request's queued and running CI while it conflicts with its base (on,
    /// the default): the conflict round's merge replaces that head. Off leaves it running,
    /// for a repository whose required checks come from elsewhere.
    CancelCiOnConflict {
        #[arg(value_enum)]
        setting: Switch,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Where the checks a folder's pull request CI also runs go (`share checks --ci`): on
    /// the worker (local), left to the pull request's CI (ci), or whichever typically
    /// finished faster (auto). A plan's `checks:` line overrides it.
    Checks {
        #[arg(value_enum)]
        setting: proofkin::profile::PlanChecks,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Ask older peers that allow upgrades to install this agent's release.
    UpgradePeers {
        #[arg(value_enum)]
        setting: Switch,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// After how many minutes a peer's upgrade request drains it (no new squad, `#any` or
    /// fallback steps go to it until it upgrades), or `off` (60 by default).
    UpgradeDrain {
        /// Minutes (1 or more), or `off`.
        setting: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Install new Proofkin releases when idle (off by default).
    InstallReleases {
        #[arg(value_enum)]
        setting: Switch,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Where this agent's upgrades, and the releases a boss asks it to install, come from: a
    /// mirror's GitHub repository (owner/name) or https:// address, or `default` for
    /// PROOFKIN_RELEASE_SOURCE, else the repository that built Proofkin. A mirror's archives
    /// must carry the attestations of that repository's release workflow.
    ReleaseSource {
        /// owner/name, an https:// address, or `default`.
        setting: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// The newest release a boss may ask this agent to install, or `off` (the default).
    UpgradePin {
        /// A version (X.Y.Z), or `off`.
        setting: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Turn automatic resumes of plans stopped by the machine on or off.
    AutoResume {
        #[arg(value_enum)]
        setting: Switch,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Keep the machine awake during plan runs and tasks for peers (default: plugged-in).
    KeepAwake {
        #[arg(value_enum)]
        setting: proofkin::profile::KeepAwake,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Have the profile's own model draft a plan: from a goal in your words, an issue of
    /// the tracker's repository, or a plan and a note that says what should change.
    #[command(after_help = "\
The model gets how plans are written and what this agent may use, as the plan check sees
it: the peers connected within --wait (their roles, providers, folders, access, checks and
MCP servers, by name), squads, skills, agents, knowledge topic names, whether Work IQ is
signed in and the tracker's repository. The newest planning lessons and, with --issue, the
issue's text are external content. Never file contents, other knowledge text, tokens or
Microsoft 365 content: it works read-only in an empty folder with no tools, and secrets in
the goal are redacted. The plan is checked as /plan and Run plan check it; while it has
errors the model is told them and writes it again, at most 3 tries in all. Drafting runs
nothing: the plan goes to stdout (or --out), then its problems (to stderr); it exits 1 when
errors remain. Review it, then run it with /plan <file>, or paste it in the web UI's Plan
mode. The audit (proofkin audit) records each draft with the goal's SHA-256, not its text.
examples:
  proofkin plan draft \"Add CSV export to the reports page, with tests\" --profile boss > csv.plan
  proofkin plan draft --issue 42 --using claude --profile boss --out issue-42.plan
  proofkin plan draft --from csv.plan --note \"add a review by #qa before the sign-off\" --profile boss --out csv.plan")]
    Draft(Box<PlanDraftArgs>),
    /// Pause a running plan (no step that hasn't started starts; steps already running
    /// finish; pull request steps make no round and don't merge), or with --step one of its
    /// steps (a waiting step is held, a running one stopped, a pull request step makes no
    /// round), in the profile's running web UI. Nothing but `plan resume` resumes it.
    Pause {
        /// The plan's number, as its card shows it.
        plan: u64,
        /// The step to pause, not the whole plan.
        #[arg(long)]
        step: Option<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Resume a plan paused with `plan pause` where it left off, or with --step a paused
    /// step (a stopped step starts again alone, reusing the plan's finished work).
    Resume {
        /// The plan's number, as its card shows it.
        plan: u64,
        /// The step to resume, not the whole plan.
        #[arg(long)]
        step: Option<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Move a step of a running plan to another peer or squad that can run it, in the
    /// profile's running web UI. A running step stops on its peer first; a pull request step
    /// moves once its pull request is open, and is taken over there. It keeps its folder; the
    /// pull request steps that open its branch go with it.
    #[command(after_help = "\
examples:
  proofkin plan move 12 build @belton-devbox-office2 --profile boss
  proofkin plan move 12 build #devboxes --profile boss")]
    Move {
        /// The plan's number, as its card shows it.
        plan: u64,
        /// The step to move.
        step: String,
        /// Where it goes: @peer or #squad.
        to: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(ClapArgs)]
struct PlanDraftArgs {
    /// What the plan should do, in your words (at most 4000 characters).
    goal: Option<String>,
    /// The issue the plan is for (#N in the tracker, or owner/repo#N).
    #[arg(long, value_name = "ISSUE")]
    issue: Option<String>,
    /// The provider whose model writes it (default: the first the profile is signed
    /// in to).
    #[arg(long, value_enum)]
    using: Option<Provider>,
    /// The model that writes it (default: the profile's default for the provider).
    #[arg(long, value_name = "NAME")]
    model: Option<String>,
    /// Its reasoning effort (default: the profile's default for the provider).
    #[arg(long, value_name = "LEVEL")]
    effort: Option<String>,
    /// A plan file to change, as --note says.
    #[arg(long, value_name = "FILE", requires = "note")]
    from: Option<PathBuf>,
    /// What should change in the plan --from gives.
    #[arg(long, requires = "from")]
    note: Option<String>,
    /// Write the plan to this file instead of stdout.
    #[arg(long, value_name = "FILE")]
    out: Option<PathBuf>,
    /// The project of several repositories it plans in (proofkin project create): its steps
    /// go to the folders linked to its repositories, and its pull requests merge in order.
    #[arg(long, value_name = "NAME")]
    project: Option<String>,
    /// Seconds to wait for the profile's peers to connect.
    #[arg(long, default_value_t = 10)]
    wait: u64,
    /// How to reach peers: over the internet or direct IPs only.
    #[arg(long, value_enum, default_value_t = Network::Internet)]
    network: Network,
    #[command(flatten)]
    profile: ProfileArg,
    #[command(flatten)]
    bridge: BridgeArg,
}

#[derive(Subcommand)]
enum PlaybookCommand {
    /// List the playbooks and what they need.
    List,
    /// Explain what a playbook does, step by step, and what you need to run it.
    #[command(after_help = "\
examples:
  proofkin playbook explain sdlc
  proofkin playbook explain sdlc --set reviewers=any   (reviews on #any: no squad to create)")]
    Explain {
        name: String,
        /// A value to explain it with, as show takes it: NAME=VALUE (repeatable).
        #[arg(long = "set", value_name = "NAME=VALUE")]
        set: Vec<String>,
    },
    /// Print a playbook as a plan, filled in with --set values.
    #[command(after_help = "\
examples:
  proofkin playbook show discover --set peer=alice --set folder=app --set project=Shop > discover.plan
  proofkin playbook show sdlc --set peer=alice --set change=\"Add CSV export\" --set change_id=csv
Then run it in an agent with /plan <file>, or pick the playbook in the web UI's Plan mode.")]
    Show {
        name: String,
        /// A value for a placeholder: NAME=VALUE (repeatable).
        #[arg(long = "set", value_name = "NAME=VALUE")]
        set: Vec<String>,
    },
}

#[derive(Subcommand)]
enum ScheduleCommand {
    /// Run a plan file or a playbook at set times (replaces a schedule of that name).
    #[command(after_help = "\
when (local time): 'every 30m', 'every 2h', 'daily 09:00', 'weekdays 08:30', 'mon,fri 17:00'
examples:
  proofkin schedule add nightly-learn --when \"daily 02:00\" --playbook learn --set peer=alice --set folder=app --profile boss
  proofkin schedule add smoke --when \"every 1h\" --plan smoke.plan --profile boss
Schedules run while the profile's agent runs (with or without --ui), never overlap
themselves, and each run is saved as an evidence run. A run missed while the agent
was off runs once when it starts again.")]
    Add {
        name: String,
        /// When to run, e.g. "weekdays 09:00" or "every 2h".
        #[arg(long)]
        when: String,
        /// A plan file to run.
        #[arg(long, conflicts_with = "playbook")]
        plan: Option<PathBuf>,
        /// A playbook to run, filled in with --set values.
        #[arg(long)]
        playbook: Option<String>,
        /// A value for a playbook placeholder: NAME=VALUE (repeatable).
        #[arg(long = "set", value_name = "NAME=VALUE", requires = "playbook")]
        set: Vec<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// List a profile's schedules, their next run and last verdict.
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Stop running a schedule until resumed.
    Pause {
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Run a paused schedule again (its next run counts from now).
    Resume {
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Delete a schedule.
    Remove {
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
enum MonitorCommand {
    /// Add or replace a monitor (runs in this profile's agent while it is running).
    #[command(after_help = "\
example:
  proofkin share add app D:\\src\\app --access full --check health=\"curl -fsS http://localhost:8080/health\" --check restart=\"pwsh -File restart.ps1\" --profile alice
  proofkin monitor add api --share app --check health --every 60 --slo 99.5 --profile alice")]
    Add {
        name: String,
        /// Shared folder whose check to run (fixes run there too).
        #[arg(long)]
        share: String,
        #[arg(long)]
        check: String,
        /// Seconds between runs (at least 10).
        #[arg(long, default_value_t = 60)]
        every: u64,
        /// Failures in a row that open an incident.
        #[arg(long, default_value_t = 3)]
        fail_after: u32,
        /// Availability objective, percent.
        #[arg(long, default_value_t = 99.0)]
        slo: f64,
        #[command(flatten)]
        profile: ProfileArg,
    },
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
    Remove {
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
enum OpsCommand {
    /// Health against SLOs, incidents, peer tasks and evidence runs (Markdown).
    Report {
        #[arg(long, default_value_t = 24)]
        hours: u64,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Incident events, oldest first.
    Incidents {
        #[arg(long, default_value_t = 24)]
        hours: u64,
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

#[derive(Subcommand)]
enum RunsCommand {
    /// List saved runs, newest first.
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Print a run's evidence report (Markdown).
    Show {
        id: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Re-check every signature in a run, from its run.json alone; exits 1 if any fails.
    #[command(after_help = "\
Works on a run from someone else too: a run folder they copied
  proofkin runs verify --dir <folder>
or a run downloaded from the web UI (its patches aren't checked then)
  proofkin runs verify --file <run-id>.json")]
    Verify {
        /// Run id (in the profile's runs folder).
        #[arg(required_unless_present_any = ["dir", "file"])]
        id: Option<String>,
        /// A run folder (with run.json) from anywhere.
        #[arg(long, conflicts_with_all = ["id", "file"])]
        dir: Option<PathBuf>,
        /// A run's run.json file from anywhere, under any name.
        #[arg(long, conflicts_with = "id")]
        file: Option<PathBuf>,
        /// Profile whose runs folder holds the run (with a run id).
        #[arg(long = "profile", required_unless_present_any = ["dir", "file"])]
        profile: Option<String>,
    },
    /// Resume a run that stopped (a step failed, was cancelled or didn't run): a new run of
    /// its plan that reuses the steps that finished, with their signed results and work, and
    /// runs the others; the steps after any step done again run again too.
    #[command(after_help = "\
Each failed step runs again where the plan put it, unless you say otherwise:
  proofkin runs resume <run-id> --profile alice
  proofkin runs resume <run-id> --on review=@fast:app --profile alice
Send a failed step's work back with what it found: the model steps whose work it built on
are done again first (each from its own work, told the failed step's result), then it runs
again:
  proofkin runs resume <run-id> --send-back review --note \"keep the API as it is\" --profile alice
The profile's agent must not be running (resume from its web UI then: Tasks › the run's
card › Resume…). Sign-offs for you (approve @me) are answered here: /approve N [note],
/reject N <why> or /changes N <what>.")]
    Resume {
        /// The run's id (see `proofkin runs list`).
        id: String,
        /// Send this failed step's work back with its result (repeatable).
        #[arg(long = "send-back", value_name = "STEP")]
        send_back: Vec<String>,
        /// Run this failed step again on another peer or folder (repeatable).
        #[arg(long = "on", value_name = "STEP=@peer:folder")]
        on: Vec<String>,
        /// What you add for the steps whose work is sent back.
        #[arg(long)]
        note: Option<String>,
        /// Seconds to wait for the profile's peers to connect.
        #[arg(long, default_value_t = 10)]
        wait: u64,
        /// How to reach peers: over the internet or direct IPs only.
        #[arg(long, value_enum, default_value_t = Network::Internet)]
        network: Network,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
enum PrCommand {
    /// Try a pull request's conflict update again, resuming its run if it stopped.
    Retry {
        /// A pull request number or its GitHub URL (use the URL if the number is ambiguous).
        pr: String,
        /// Seconds to wait for peers if the run has to resume.
        #[arg(long, default_value_t = 10)]
        wait: u64,
        /// How to reach peers if the run has to resume.
        #[arg(long, value_enum, default_value_t = Network::Internet)]
        network: Network,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Hold a running pull request step's merge: the step keeps it ready, and the boss
    /// doesn't merge it until you release it (needs the profile's web UI running).
    Hold {
        /// A pull request number or its GitHub URL (use the URL if the number is ambiguous).
        pr: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Release a pull request's merge hold: the boss merges it once ready, through the
    /// merge queue.
    Release {
        /// A pull request number or its GitHub URL (use the URL if the number is ambiguous).
        pr: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Ask the boss to try again a merge it left to you: it checks the pull request and
    /// merges it as it would have done itself (needs the profile's web UI running).
    Merge {
        /// A pull request number or its GitHub URL (use the URL if the number is ambiguous).
        pr: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Show what a running pull request step's pull request still needs approved, and by
    /// whom, as its card does (needs the profile's web UI running).
    Approvals {
        /// A pull request number or its GitHub URL (use the URL if the number is ambiguous).
        pr: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

/// `proofkin plans merge`: who merges plan pull requests, or holding every merge.
#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum MergeSetting {
    /// The boss merges ready plan pull requests.
    Auto,
    /// The owner merges them.
    Owner,
    /// Hold every merge until thawed.
    Freeze,
    /// Release every merge; pull requests held one by one stay held.
    Thaw,
}

#[derive(Subcommand)]
enum ShareCommand {
    /// Share a folder with peers (grant it per peer with `peers allow --share`).
    #[command(after_help = "\
examples:
  proofkin share add myrepo D:\\src\\myrepo --access workspace-write --profile alice
  proofkin share add app D:\\src\\app --access full --worktrees --check test=\"cargo test\" --check lint=\"cargo clippy -- -D warnings\"
  proofkin peers allow <bob-ticket> --profile alice --delegate --access workspace-write --share data,myrepo
Every profile also shares its own data folder (.proofkin-data) as 'data' (read-only); peers'
tasks run there unless they name another folder shared with them.
Checks are commands you define; a peer's task can ask your agent to run them after the
model (verify=test in a plan) as signed evidence. They run your folder's code with your
rights, so only peers with full access may request them.")]
    Add {
        /// Name peers use for the folder (e.g. `/delegate copilot@alice:myrepo ...`).
        name: String,
        /// Existing folder to share.
        path: PathBuf,
        /// Most any peer's task may do in this folder.
        #[arg(long, value_enum, default_value_t = Access::ReadOnly)]
        access: Access,
        /// A check peers' tasks may ask for: NAME=COMMAND (repeatable).
        #[arg(long = "check", value_name = "NAME=COMMAND")]
        checks: Vec<String>,
        /// Run each editing task in its own git worktree and branch, and commit its work
        /// (the folder must be a git repository).
        #[arg(long)]
        worktrees: bool,
        /// Editing tasks allowed at once (1 or more, or `any`; default for new folders: any).
        #[arg(long, value_name = "N|any")]
        tasks: Option<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// List the folders a profile shares.
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Set how many editing tasks can run at once in a shared folder.
    Tasks {
        /// The shared folder.
        name: String,
        /// A whole number of 1 or more, or `any` for no folder limit.
        #[arg(value_name = "N|any")]
        tasks: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Set (or clear) a folder's team plan: what this agent's team does with team steps
    /// peers hand the folder (`name team @you:folder ...` in their plans), or have this
    /// agent's model write the team plan for each one.
    #[command(after_help = "\
A team plan is plan text where {task} is the task handed down, e.g. team.plan:
  claim: T-1 {task} works
  dev #devs:app verify=test attempts=3 claims=T-1 {task}
  review after dev #qa:app apply=dev verify=test claims=T-1 Review this change: {task}
It runs on this agent's own peers, digital workers and squads, under its allowlist;
each of its steps is reported to whoever handed the work down, and the result carries
every step's signed evidence. At most 20 steps.
With --model, this agent's model writes the team plan for each team step instead, from
the task and the peers, squads and skills it may use, reading the folder but changing
nothing; it runs only if it checks out. With --approve too, you approve each plan before
it runs (web UI: Approvals).
examples:
  proofkin share team app team.plan --profile alice
  proofkin share team app --model --approve --profile alice")]
    Team {
        /// The shared folder.
        name: String,
        /// The team plan file (plan text with {task}).
        file: Option<PathBuf>,
        /// This agent's model writes the team plan for each team step.
        #[arg(long, conflicts_with_all = ["file", "clear"])]
        model: bool,
        /// You approve each team plan its model writes before it runs.
        #[arg(long, requires = "model")]
        approve: bool,
        /// Remove the folder's team plan, or stop its model writing them.
        #[arg(long, conflicts_with = "file")]
        clear: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Let peers with edit access end their plans with a pull request step in a linked
    /// repository's folder (`ship after work pr @you:folder Title`), or stop letting them.
    #[command(after_help = "\
Your agent then pushes the branch their earlier steps committed to and opens the pull
request with your GitHub account, closing the issues the work is for and carrying its
signed proof, and follows it until it is merged or closed. It opens only work it did for
the peer that asks, as it was done. Branch protection still decides what merging needs.
With --approve, it opens each one only once you approve it (web UI: Approvals).
Each round it runs on an open pull request (review comments, conflicts, a failed CI check)
runs the checks the signed work ran. --checks names more of the folder's checks every such
round runs too, as the repository's CI does (--checks \"\" clears them); without them, a CI
fix also runs the folder's check named like the failed CI check, if there is one.
Review rounds act on comments from GitHub's Copilot code review, your account, the account
of the person whose plan asked, and the reviewers the step asked. --review-from names more
GitHub accounts whose comments they act on (--review-from \"\" clears them); threads with
anyone else's comments wait on the step's card for a person.
The boss merges a pull request once CI ran on its head. In a repository without a CI
workflow, a step waits for you after 30 minutes; `proofkin repo add-ci <folder>` opens a
pull request that adds one. With --merge-without-ci, your agent instead runs the folder's
pull request checks on the head merged with its base, attaches their signed record to the
pull request, and the boss merges on them once they pass (left out, it is off).
examples:
  proofkin share pull-requests app --profile alice
  proofkin share pull-requests app --approve --profile alice
  proofkin share pull-requests app --checks fmt,clippy,claims --profile alice
  proofkin share pull-requests app --review-from carol,dave --profile alice
  proofkin share pull-requests app --merge-without-ci --profile alice")]
    PullRequests {
        /// The shared folder (a repository linked with `repo link`).
        name: String,
        /// Stop taking pull request steps.
        #[arg(long)]
        off: bool,
        /// You approve each pull request before it is opened.
        #[arg(long, conflicts_with = "off")]
        approve: bool,
        /// The folder's checks every pull request round runs, comma-separated ("" clears
        /// them; left out, they stay as they are).
        #[arg(long, value_name = "NAMES", conflicts_with = "off")]
        checks: Option<String>,
        /// More GitHub accounts whose review comments its rounds act on, comma-separated
        /// ("" clears them; left out, they stay as they are).
        #[arg(long, value_name = "LOGINS", conflicts_with = "off")]
        review_from: Option<String>,
        /// In a repository without a CI workflow, the boss merges on the folder's pull
        /// request checks your agent ran on the head merged with its base, once they pass.
        #[arg(long, conflicts_with = "off")]
        merge_without_ci: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Name the folder's checks its pull requests' CI also runs, so the boss may leave them
    /// to that CI (see `proofkin plan checks`); add the checks its files propose; or try its
    /// checks once.
    #[command(after_help = "\
--ci: a step whose work goes to a pull request of this folder then runs those checks on the
worker, or leaves them to the pull request's CI, as the boss's plan says (`checks:
local|ci|auto`, or `proofkin plan checks`). A check left to CI shows in the step's
evidence as left to the pull request's CI, not as passed: the pull request's CI is its
gate. A CI fix round runs the folder's other checks, and just the tests CI's log names
as failing, not those checks whole. Peers see the setting with the folder's checks.
--ci \"\" clears it. The folder must take pull request steps (share pull-requests).
--detect proposes checks from the folder's files, as `repo link --detect-checks` does: it
prints each with where it came from and asks whether to keep it, edit it or drop it
(without a terminal, and without --yes, it only prints them). With --detect, --try runs
the ones you keep once on the default branch, in a clean checkout, and leaves out each
that fails unless you keep it anyway. Without --detect, --try runs the folder's checks
once that way and changes nothing.
examples:
  proofkin share checks app --ci claims,test --profile alice
  proofkin share checks app --ci \"\" --profile alice
  proofkin share checks app --detect --try --profile alice
  proofkin share checks app --try --profile alice")]
    Checks {
        /// The shared folder.
        name: String,
        /// The folder's checks its pull requests' CI also runs, comma-separated ("" clears
        /// them).
        #[arg(long, value_name = "NAMES", required_unless_present_any = ["detect", "try_checks"])]
        ci: Option<String>,
        /// Propose checks from the folder's files and ask which to keep.
        #[arg(long)]
        detect: bool,
        /// Run checks once on the default branch: those you keep with --detect before adding
        /// them, else the folder's checks.
        #[arg(long = "try")]
        try_checks: bool,
        /// Keep every proposed check without asking (with --try, but for those that fail).
        #[arg(long, requires = "detect")]
        yes: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Review a repository's pull requests for peers that ask (their plans' pull request
    /// steps), with your GitHub account, and approve them if you allow it; or stop. Off
    /// until you turn it on.
    #[command(after_help = "\
REPO is a shared folder linked to the repository (repo link): its reviews look at the
pull request's head in a worktree of the folder and may run the folder's checks there.
Or it is owner/repo: its reviews read the diff through your GitHub account.
Only the peers --for names are told you review it, with your GitHub login (never a token).
A review is posted from your account: a comment per finding on its line, as a review that
comments or requests changes. It approves only with --approve:
  off   never approves (the default)
  ask   each approval request waits in your Approvals until you approve or decline it
  auto  approves only when every condition holds on the exact head asked about: the
        requester is allowed and GitHub reports that head; the required checks passed,
        with at least one check run; no review thread that counts is unresolved; its own
        review of that head found nothing blocking; no never-approve path is touched and
        the change is within --max-lines (default 1000); --per-hour isn't reached
        (default 10); and the Proofkin evidence the request carries verifies. Its review
        starts \"Automated approval by Proofkin for <your login>: its conditions held\",
        names the conditions and links the evidence. With --comment-only it posts that as
        a comment, never an approval, so it counts toward no required review.
Never-approve paths are always .github/**, CODEOWNERS, **/CODEOWNERS and Proofkin's policy
files; --never-approve adds more (comma-separated globs). Some organizations forbid
automated approvals: check yours before you turn on auto. `proofkin share approve-auto
forbidden` refuses auto for this profile, as an enterprise can for every profile.
A peer whose GitHub login you set (peers github) is that person's agent: turning auto on
for it needs --confirm-person <login>, since approvals of that person's changes with your
account can meet a two-person review rule though no person read the change.
--engine says what reviews:
  skill:code-review   this agent's model with the code-review skill (the default)
  skill:<name>        this agent's model with another of its skills
  agent:<role>        this agent's model working as one of its agent roles
  copilot-review      GitHub's Copilot code review, requested with your account
--model names the model (default: the profile's). off stops reviewing for the peers named.
examples:
  proofkin share reviews app on --for boss --profile alice
  proofkin share reviews acme/app on --for boss,carol --engine agent:security --model claude-opus-5.5 --profile alice
  proofkin share reviews app on --for boss --approve auto --never-approve 'migrations/**' --max-lines 400 --profile alice
  proofkin share reviews app on --for carol --approve auto --comment-only --confirm-person octocat --profile alice
  proofkin share reviews app off --for carol --profile alice")]
    Reviews {
        /// A shared folder linked to the repository, or owner/repo.
        repo: String,
        /// on or off.
        #[arg(value_parser = ["on", "off"])]
        state: String,
        /// The peers it reviews for, comma-separated.
        #[arg(
            long = "for",
            value_name = "PEERS",
            value_delimiter = ',',
            required = true
        )]
        requesters: Vec<String>,
        /// What reviews: skill:code-review, skill:<name>, agent:<role> or copilot-review.
        #[arg(long, value_name = "ENGINE")]
        engine: Option<String>,
        /// The model that reviews (default: the profile's).
        #[arg(long, value_name = "MODEL")]
        model: Option<String>,
        /// Whether it approves their pull requests: off, ask or auto (default: as it was,
        /// off at first).
        #[arg(long, value_parser = ["off", "ask", "auto"])]
        approve: Option<String>,
        /// Paths it never approves automatically, comma-separated globs, added to the
        /// defaults.
        #[arg(long, value_name = "GLOBS", value_delimiter = ',')]
        never_approve: Vec<String>,
        /// The most changed lines it approves automatically (default 1000).
        #[arg(long, value_name = "N")]
        max_lines: Option<u32>,
        /// The most pull requests it approves automatically per hour (default 10).
        #[arg(long, value_name = "N")]
        per_hour: Option<u32>,
        /// With --approve auto: post its automatic decisions as a comment review, never an
        /// approval, so that they count toward no required review.
        #[arg(long)]
        comment_only: bool,
        /// Confirms approving automatically for another person's agent: that person's
        /// GitHub login (comma-separated for several).
        #[arg(long, value_name = "LOGINS", value_delimiter = ',')]
        confirm_person: Vec<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Allow or forbid this profile's automatic approvals (share reviews --approve auto), or
    /// show whether they are allowed.
    #[command(after_help = "\
forbidden refuses --approve auto, here and in the web UI and its API, and turns every
`auto` into `ask`: each request then waits in your Approvals. A running agent does that
with a notice in its feed; otherwise this command does and prints it. allowed (the
default) lets you choose auto again, and changes no setting back.
An enterprise forbids them for every profile on a machine with the environment variable
PROOFKIN_APPROVE_AUTO=forbidden, or a managed settings file holding
{\"approve_auto\": \"forbidden\"}: the one PROOFKIN_MANAGED_SETTINGS names, or
%ProgramData%\\Proofkin\\managed-settings.json on Windows,
/Library/Application Support/Proofkin/managed-settings.json on macOS and
/etc/proofkin/managed-settings.json elsewhere. A digital worker follows its owner's
profile too. Any of them that forbids it wins, and one that can't be read forbids it.
examples:
  proofkin share approve-auto --profile alice
  proofkin share approve-auto forbidden --profile alice")]
    ApproveAuto {
        /// allowed or forbidden (leave it out to show the setting).
        #[arg(value_parser = ["allowed", "forbidden"])]
        state: Option<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Stop sharing a folder.
    Remove {
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
enum McpCommand {
    /// Offer an MCP server to peers' tasks in a shared folder (they ask for it with
    /// mcp=NAME in a plan step).
    #[command(after_help = "\
examples:
  proofkin mcp add app browser --access read-only --tool browser_navigate --tool browser_snapshot -- npx @playwright/mcp@latest --headless
  proofkin mcp add app docs --url https://docs.example.com/mcp --header \"Authorization=Bearer <token>\"
  proofkin mcp add app tickets --plugin team-tools --set TICKETS_TOKEN=<token> --description \"Our ticket system\"
  proofkin mcp add app workiq --workiq --profile my-worker
  proofkin mcp add app workiq --workiq --changes --profile my-worker
  proofkin mcp add app adx --azure-data-explorer --cluster-uri https://mycluster.westeurope.kusto.windows.net --profile alice
  proofkin mcp add app devbox --tool devbox_resource --allow-arg devbox_resource:operation=read -- npx @microsoft/devbox-mcp
  proofkin mcp add app kusto --tool kusto_query --deny-arg-prefix kusto_query:query=.drop --deny-arg-prefix kusto_query:query=.set -- node kusto-server.js
  proofkin mcp add app kusto --tool kusto_query --allow-arg kusto_query:cluster-uri=https://mycluster.kusto.windows.net --deny-arg kusto_query:cluster -- node kusto-server.js
  plan step:  check @alice:app mcp=browser Open http://localhost:3000 and report what the home page shows
The server runs on this machine with your rights; commands, variables, headers and
URLs stay here (peers learn only the names they may use, and descriptions you give).
Tasks call only the tools you list (default: all), and tool results reach the model
marked as untrusted content. --allow-arg, --deny-arg-prefix and --deny-arg check a call's
arguments before it reaches the server: a call that breaks a rule is refused, naming the rule.
Copilot and Claude tasks enforce them; a task that can't (Codex, or an outdated bridge:
run `proofkin setup`) doesn't get the server. A plugin server's values not given with --set are
taken from environment variables of the same name. A `workiq` server (--workiq) is
Work IQ through this agent, for its owner's tasks and peers granted --m365-tools: each
task gets an address of its own on this machine, never the account's token, and only
tools that read. With --changes, and `proofkin workiq changes on` for the profile whose
account it uses, a digital worker's task for its owner also gets the change tools: each
change waits for the owner's sign-off of exactly that change, and is made once. Plan
steps' tasks and peers' tasks still get only tools that read. An `--azure-data-explorer`
server runs `npx -y @azure/mcp@<V> server start --namespace kusto --mode all --read-only`
with your Azure sign-in here (Azure CLI, VS Code, Azure PowerShell or Windows SSO), so
calls get your access to the clusters; it needs Node.js 18+, and `proofkin doctor` checks
both.")]
    Add(Box<McpAddArgs>),
    /// Offer the servers of an MCP configuration file (mcp.json, .mcp.json,
    /// .vscode/mcp.json) in a shared folder.
    #[command(after_help = "\
examples:
  proofkin mcp import .vscode/mcp.json --share app --server playwright --access read-only
  proofkin mcp import mcp.json --share app --set API_KEY=<key>
${workspaceFolder} becomes the shared folder. Values the servers need (${input:x},
${env:X}) come from --set, else environment variables of the same name. Disabled
servers and WebSocket servers are left out.")]
    Import {
        file: PathBuf,
        /// The shared folder whose tasks may use the servers.
        #[arg(long)]
        share: String,
        /// Only this server (repeatable; default: all of them).
        #[arg(long = "server", value_name = "NAME")]
        servers: Vec<String>,
        /// A value the servers need: NAME=VALUE (repeatable).
        #[arg(long = "set", value_name = "NAME=VALUE")]
        set: Vec<String>,
        /// The least access a peer's task needs to use them.
        #[arg(long, value_enum, default_value_t = Access::Full)]
        access: Access,
        /// Replace servers the folder offers under the same names.
        #[arg(long)]
        replace: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// List the MCP servers a profile's shared folders offer (secrets hidden).
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Stop offering an MCP server for now; it keeps its settings.
    Pause {
        share: String,
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Offer a paused MCP server again.
    Resume {
        share: String,
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Name the other people's peers (or #squads) that may use an MCP server, which runs as
    /// you; your own peers always may. Without names, lists them.
    #[command(after_help = "\
examples:
  proofkin mcp peers app tickets pal,#reviewers --yes
  proofkin mcp peers app tickets pal --add --yes
  proofkin mcp peers app tickets --none
A peer is another person's unless its allowlist entry is marked as your own or names
your GitHub account (peers allow --own/--github). Each task such a peer runs with the
server is audited with that account when one is known.")]
    Peers {
        share: String,
        name: String,
        /// Allowlist names or #squads (repeatable or comma-separated), in place of those
        /// the server names.
        #[arg(value_name = "PEER|#SQUAD", value_delimiter = ',')]
        peers: Vec<String>,
        /// Add the names to those the server names.
        #[arg(long, requires = "peers")]
        add: bool,
        /// Name none: only your own peers may use it.
        #[arg(long, conflicts_with_all = ["peers", "add"])]
        none: bool,
        /// Confirm that the named peers use the server as you (without it, says what they
        /// would get and changes nothing).
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Stop offering an MCP server.
    Remove {
        share: String,
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(ClapArgs)]
struct McpAddArgs {
    /// The shared folder whose tasks may use the server.
    share: String,
    /// Name tasks use for the server.
    name: String,
    /// A remote server's URL (https://, or http:// on this machine).
    #[arg(long)]
    url: Option<String>,
    /// A header for the remote server: NAME=VALUE (repeatable).
    #[arg(long = "header", value_name = "NAME=VALUE", requires = "url")]
    headers: Vec<String>,
    /// The remote server uses Server-Sent Events.
    #[arg(long, requires = "url")]
    sse: bool,
    /// An environment variable for a local server: NAME=VALUE (repeatable).
    #[arg(long = "env", value_name = "NAME=VALUE")]
    env: Vec<String>,
    /// Make the server from an imported plugin (see `plugin show`).
    #[arg(long, conflicts_with_all = ["url", "command", "env"])]
    plugin: Option<String>,
    /// The plugin's server (default: the one called NAME, or its only one).
    #[arg(long, requires = "plugin")]
    server: Option<String>,
    /// A value the plugin's server needs: NAME=VALUE (repeatable).
    #[arg(long = "set", value_name = "NAME=VALUE", requires = "plugin")]
    set: Vec<String>,
    /// Work IQ through this agent's gateway (the server must be called `workiq`).
    #[arg(long, conflicts_with_all = ["url", "command", "env", "plugin"])]
    workiq: bool,
    /// With --workiq: a digital worker's tasks for its owner may also change Microsoft 365
    /// (create_entity, update_entity, delete_entity, do_action), each change waiting for
    /// the owner's sign-off. Needs `proofkin workiq changes on` too.
    #[arg(long, requires = "workiq")]
    changes: bool,
    /// The built-in Azure Data Explorer server: Microsoft's Azure MCP server (@azure/mcp)
    /// with only its Kusto tools, read-only, started with npx under your Azure sign-in on
    /// this machine. kusto_query refuses KQL management commands (a query starting with .).
    #[arg(long, conflicts_with_all = ["url", "command", "env", "plugin", "workiq"])]
    azure_data_explorer: bool,
    /// With --azure-data-explorer: the only cluster tasks may use (every tool that takes
    /// cluster-uri must be given this URI, and no cluster or subscription).
    #[arg(long, value_name = "URI", requires = "azure_data_explorer")]
    cluster_uri: Option<String>,
    /// With --azure-data-explorer: the @azure/mcp version to run (default: 4.0.0-beta.11,
    /// the tested one).
    #[arg(long = "version", value_name = "V", requires = "azure_data_explorer")]
    preset_version: Option<String>,
    /// A tool tasks may call (repeatable; default: all of the server's tools; with
    /// --changes it may name the change tools).
    #[arg(long = "tool", value_name = "TOOL")]
    tools: Vec<String>,
    /// Allow a call of TOOL only when its argument ARG is one of the values (compared
    /// after trimming; repeatable: all of a tool's rules must hold).
    #[arg(long = "allow-arg", value_name = "TOOL:ARG=VALUE[,VALUE…]")]
    allow_args: Vec<String>,
    /// Refuse a call of TOOL when its argument ARG starts with PREFIX (regardless of
    /// case), after blanks and lines that start with // (repeatable).
    #[arg(long = "deny-arg-prefix", value_name = "TOOL:ARG=PREFIX")]
    deny_arg_prefixes: Vec<String>,
    /// Refuse a call of TOOL that has the argument ARG (its name in any case), whatever
    /// its value (repeatable).
    #[arg(long = "deny-arg", value_name = "TOOL:ARG")]
    deny_args: Vec<String>,
    /// The least access a peer's task needs to use the server (default: full, or
    /// read-only for --workiq, which runs nothing here).
    #[arg(long, value_enum)]
    access: Option<Access>,
    /// What the server is for, in a line (peers see it next to its name).
    #[arg(long)]
    description: Option<String>,
    /// Another person's peer (its allowlist name) or #squad that may use the server too
    /// (repeatable or comma-separated). It runs as you: peers marked as your own, or on your
    /// GitHub account, may use it; other people's peers only when named here.
    #[arg(long = "for", value_name = "PEER|#SQUAD", value_delimiter = ',')]
    peers: Vec<String>,
    /// Confirm that the peers named with --for use the server as you (without it, says
    /// what they would get and changes nothing).
    #[arg(long)]
    yes: bool,
    #[command(flatten)]
    profile: ProfileArg,
    /// A local server: its command and arguments, after `--`.
    #[arg(last = true, value_name = "COMMAND")]
    command: Vec<String>,
}

#[derive(Subcommand)]
enum PluginCommand {
    /// Import a plugin from a folder, git repository or HTTPS ZIP archive. Nothing in
    /// it runs: its skills become usable in plan steps, its MCP servers become
    /// templates you can offer in a folder (mcp add --plugin).
    #[command(after_help = "\
examples:
  proofkin plugin add ./team-tools
  proofkin plugin add octo-org/agent-plugins:plugins/reviewer
  proofkin plugin add octo-org/marketplace --plugin reviewer
  proofkin plugin add https://git.example.com/tools.git#plugins/qa --as qa-tools
  proofkin plugin add https://example.com/reviewer.zip --sha256 <hex>
Private GitHub repositories use the profile's GitHub sign-in (proofkin github login).")]
    Add {
        /// A folder, owner/repo[:path], a git URL (#path), or an HTTPS .zip URL (use zip: if needed).
        source: String,
        /// The plugin to import, when the source is a marketplace.
        #[arg(long)]
        plugin: Option<String>,
        /// Pin the ZIP archive by its SHA-256 (64 hexadecimal digits), like #sha256= in the URL.
        #[arg(long, value_name = "HEX")]
        sha256: Option<String>,
        /// Import it under another name.
        #[arg(long = "as", value_name = "NAME")]
        rename: Option<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Find your organization's plugins and skills through Work IQ.
    Discover {
        /// What you want to find in the catalog.
        intent: String,
        /// Limit results to these kinds of entries. Give --type once per kind.
        #[arg(long = "type", value_enum)]
        types: Vec<CatalogType>,
        /// The most entries to ask for (1 to 20).
        #[arg(long, default_value_t = 10, value_parser = clap::value_parser!(u32).range(1..=20))]
        top: u32,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// List imported plugins.
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Show what a plugin contains and where its MCP servers are offered.
    Show {
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Fetch a plugin again from where it came from. MCP servers that now start
    /// differently are paused until you review and resume them.
    Update {
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Turn a plugin on: its skills and offered MCP servers apply again.
    Enable {
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Turn a plugin off: its skills and MCP servers stop applying (settings kept).
    Disable {
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Remove a plugin, its files and the MCP servers it offered.
    Remove {
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
enum PeersCommand {
    /// Print this profile's endpoint id and a ticket to give to peers.
    Id {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Allowlist a peer by its ticket or endpoint id.
    #[command(after_help = "\
examples:
  proofkin peers allow p2pa1eyJuYW1lIjoi... --profile alice --delegate
  proofkin peers allow p2pa1eyJuYW1lIjoi... --profile alice --delegate --access workspace-write
  proofkin peers allow 5f2c...e9 --profile alice --name bob --tasks-per-hour 5
  proofkin peers allow p2pa1eyJuYW1lIjoi... --profile alice --delegate --other-person
Both sides must allowlist each other. Only peers allowed with --delegate can make this
agent run LLM tasks (on this profile's accounts), with at most their --access and the
agent's own --access. Another person's peer (--other-person) gets least privilege by
default: workspace-write access, 5 tasks an hour, no upgrades and no control; full access
for it needs --allow-shell, since it runs shell commands.")]
    Allow {
        /// Peer's ticket (`p2pa1...`, from `peers id` or `/ticket`) or endpoint id.
        target: String,
        #[command(flatten)]
        profile: ProfileArg,
        /// Local name for the peer (default: the name in the ticket).
        #[arg(long)]
        name: Option<String>,
        /// Allow this peer to delegate LLM tasks to this profile's agents.
        #[arg(long)]
        delegate: bool,
        /// Maximum tasks this peer may delegate per hour (default: 20, or 5 for another
        /// person's peer).
        #[arg(long)]
        tasks_per_hour: Option<u32>,
        /// What this peer's tasks may do: read-only, workspace-write (edit files) or
        /// full (also shell commands). Capped by each shared folder's maximum. Default:
        /// read-only, or workspace-write for another person's peer.
        #[arg(long, value_enum, requires = "delegate")]
        access: Option<Access>,
        /// The peer is another person's machine, not one of yours: it gets least privilege
        /// by default. Without it or --no-other-person, what was saved is kept.
        #[arg(long, conflicts_with = "no_other_person")]
        other_person: bool,
        /// The peer is one of your own machines.
        #[arg(long)]
        no_other_person: bool,
        /// Let another person's peer run shell commands here: its --access full needs it.
        #[arg(long, requires = "access")]
        allow_shell: bool,
        /// Shared folders this peer's tasks may use (see `proofkin share`).
        #[arg(
            long,
            value_delimiter = ',',
            default_value = "data",
            requires = "delegate"
        )]
        share: Vec<String>,
        /// Microsoft 365 content this peer may receive: sensitivity label names, e.g.
        /// General,Public,unlabeled (`unlabeled` allows content without a label), or `off`
        /// to remove the grant. Without it, a grant already set is kept.
        #[arg(long)]
        m365: Option<String>,
        /// Also let this peer's tasks use this agent's Work IQ (read only).
        #[arg(long, requires = "m365")]
        m365_tools: bool,
        /// The GitHub login its owner says it has. It is only shown: pull request steps ask
        /// the account the peer proves (see `peers verify`), a typed one that disagrees is
        /// flagged, and it never makes the peer your own. Without it, an account already set
        /// is kept.
        #[arg(long, value_name = "LOGIN", conflicts_with = "no_github")]
        github: Option<String>,
        /// Forget the peer's GitHub account.
        #[arg(long)]
        no_github: bool,
        /// Mark this as one of your own peers. Otherwise a peer is another person's unless it
        /// is one of your digital workers or proved one of your GitHub accounts (`peers
        /// mine`), and receives account-backed access only when explicitly named.
        #[arg(long, conflicts_with = "not_own")]
        own: bool,
        /// Clear an existing mark that this is one of your own peers.
        #[arg(long, conflicts_with = "own")]
        not_own: bool,
        /// Factory agents this peer may see in its catalog and import, as you publish them
        /// (comma-separated; `proofkin factory publish NAME --to PEER` grants them too).
        /// Without it, grants already set are kept.
        #[arg(
            long,
            value_delimiter = ',',
            value_name = "AGENTS",
            conflicts_with = "no_agents"
        )]
        agents: Option<Vec<String>>,
        /// Take back every factory agent granted to the peer.
        #[arg(long)]
        no_agents: bool,
        /// Confirm a Microsoft 365 grant to another person's peer (it isn't marked as yours
        /// and its --github account isn't yours, or none is known): without it, says what it
        /// would receive as you and changes nothing.
        #[arg(long)]
        yes: bool,
    },
    /// Refuse connections from a peer without a notice.
    Ignore {
        /// Peer's full endpoint id.
        id: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// List allowlisted and ignored peers.
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Pause a peer that grants control; otherwise only stop sending it new work.
    Pause(PeerStateArgs),
    /// Bring an allowed peer out of standby, resume it, or start a digital worker.
    Online(PeerStateArgs),
    /// Take an allowed peer or digital worker offline after accepted work finishes.
    Offline(PeerStateArgs),
    /// Let this peer take new work from this agent again.
    Resume {
        peer: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Allow or refuse control requests from an allowlisted peer (default: off). With
    /// --availability or --limits, it covers only that; neither or both: everything.
    #[command(after_help = "\
examples:
  proofkin peers control boss on --profile worker
  proofkin peers control boss on --availability --profile worker
  proofkin peers control boss on --limits --profile worker")]
    Control {
        peer: String,
        #[arg(value_enum)]
        setting: Switch,
        /// Let it set this agent's availability: online, paused or offline.
        #[arg(long)]
        availability: bool,
        /// Let it change this agent's limits, within your ranges (`proofkin agent limits
        /// --tasks-max`).
        #[arg(long)]
        limits: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Allow or refuse upgrade requests from an allowlisted peer (default: off).
    Upgrades {
        peer: String,
        #[arg(value_enum)]
        setting: Switch,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Mark an allowlisted peer as one of your own machines or agents, or not. Your own peers
    /// get your linked repositories' folders without a GitHub check, your MCP servers and
    /// Microsoft 365 grants without being named or confirmed, and automatic approvals
    /// without naming their person: marking one gives it back a folder a check suspended,
    /// and takes back a mark that it is another person's. A peer that proved one of your
    /// GitHub accounts (`peers mine`) is your own without the mark; a typed login never
    /// makes one yours.
    #[command(after_help = "\
examples:
  proofkin peers own boss on --profile worker
  proofkin peers own boss off --profile worker
A running agent checks the peer's next task with it at once; the peer sees a folder it gets
back once it reconnects or the agent restarts (the web UI's Change… does both at once).")]
    Own {
        /// Peer name or endpoint id.
        peer: String,
        #[arg(value_enum)]
        setting: Switch,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Share this machine's readings with another person's peer, or stop (default: off).
    /// Your own peers always get them: processor, memory and disk readings and their last
    /// hour, which can show when someone is at this machine. Another person's peer gets only
    /// this agent's free task slots and whether it has room, unless this is on.
    #[command(after_help = "\
examples:
  proofkin peers machine-readings carol on --profile worker
  proofkin peers machine-readings carol off --profile worker")]
    MachineReadings {
        /// Peer name or endpoint id.
        peer: String,
        #[arg(value_enum)]
        setting: Switch,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Ask a connected older peer to upgrade to this agent's release.
    Upgrade {
        peer: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Show or set the limits of a connected peer that grants this agent control (see
    /// `proofkin agent limits`). The peer keeps them in its own profile and may refuse.
    Limits {
        /// Peer name or endpoint id.
        peer: String,
        #[command(flatten)]
        limits: LimitsArgs,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Set (or forget, with --off) the GitHub login an allowlisted peer's owner says it has.
    /// It is only shown: pull request steps ask the account the peer proves, a typed one that
    /// disagrees with it is flagged, and it never makes the peer your own.
    #[command(after_help = "\
examples:
  proofkin peers github carol octocat --profile boss
  proofkin peers github carol --off --profile boss")]
    Github {
        /// Peer name or endpoint id.
        peer: String,
        /// The peer's GitHub login.
        #[arg(required_unless_present = "off", conflicts_with = "off")]
        login: Option<String>,
        /// Forget the peer's GitHub account.
        #[arg(long)]
        off: bool,
        /// Confirm that the account, when it isn't yours, keeps the peer's Microsoft 365
        /// grant as you (without it, says what it would receive and changes nothing).
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Show what each peer's tasks used of this profile's model accounts: today, this month
    /// and the last 7 days, with the caps you set.
    Usage {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Show or set the caps on what a peer's tasks may use of this profile's model accounts,
    /// per day and per month (this machine's calendar). Past a cap, its new tasks are refused
    /// and you are told.
    #[command(after_help = "\
examples:
  proofkin peers caps bob --profile alice
  proofkin peers caps bob --tasks-per-day 20 --tokens-per-month 5000000 --profile alice
  proofkin peers caps bob --off --profile alice
The caps you give replace the peer's caps; 0 refuses all its tasks. Tokens are those its
models read and wrote; premium requests are GitHub Copilot's. A running agent applies them
to the peer's next task.")]
    Caps {
        /// Peer name or endpoint id.
        peer: String,
        /// Tasks a day.
        #[arg(long, value_name = "N", conflicts_with = "off")]
        tasks_per_day: Option<u64>,
        /// Tasks a month.
        #[arg(long, value_name = "N", conflicts_with = "off")]
        tasks_per_month: Option<u64>,
        /// Tokens a day.
        #[arg(long, value_name = "N", conflicts_with = "off")]
        tokens_per_day: Option<u64>,
        /// Tokens a month.
        #[arg(long, value_name = "N", conflicts_with = "off")]
        tokens_per_month: Option<u64>,
        /// Premium requests a day.
        #[arg(long, value_name = "N", conflicts_with = "off")]
        requests_per_day: Option<u64>,
        /// Premium requests a month.
        #[arg(long, value_name = "N", conflicts_with = "off")]
        requests_per_month: Option<u64>,
        /// Remove the peer's caps.
        #[arg(long)]
        off: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Remove a peer from the allowlist.
    Remove {
        /// Peer name or endpoint id.
        peer: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Check a peer's GitHub account now: a connected peer proves it again; for one that
    /// isn't connected, GitHub is asked whether it still finds the account it proved. Peers
    /// prove theirs when they connect and every day anyway.
    Verify {
        /// Peer name or endpoint id.
        peer: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Drop an allowlisted peer at once and tell it: its key is ignored from now on, its
    /// connections close, and its owner sees that you dropped it.
    Revoke {
        /// Peer name or endpoint id.
        peer: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Show or change the GitHub accounts that are yours (one person may have a personal and
    /// an enterprise account): a peer that proves one of them is your own machine.
    #[command(after_help = "\
examples:
  proofkin peers mine --profile boss
  proofkin peers mine --add octocat --add mycorp.ghe.com/octocat_corp --profile boss
  proofkin peers mine --remove octocat --profile boss
An account is a login on github.com, or HOST/LOGIN.")]
    Mine {
        /// Add an account: LOGIN (on github.com) or HOST/LOGIN.
        #[arg(long, value_name = "ACCOUNT")]
        add: Vec<String>,
        /// Remove an account.
        #[arg(long, value_name = "ACCOUNT")]
        remove: Vec<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Replace this profile's identity key with a new one. Each allowlisted peer gets a
    /// successor statement the old key signs, and moves its trust, with its grants, to the
    /// new key; the old key works there until the grace period ends.
    #[command(after_help = "\
examples:
  proofkin peers rotate-key --profile boss
  proofkin peers rotate-key --profile boss --grace 7d
Restart the profile's agent to connect with the new key. Peers that can't be reached now
get the statement when the agent next dials them. The old key works as the new one on each
peer that moved its trust until the grace period ends, and is refused there from then on.")]
    RotateKey {
        /// How long the old key keeps working on the peers that moved their trust (e.g.
        /// 30m, 24h, 7d; at most 30d).
        #[arg(long, value_parser = proofkin::keys::parse_grace, default_value = "24h")]
        grace: Duration,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Make this profile's recovery key, once: with it, you can revoke this profile's key
    /// on your peers (proofkin peers revoke-key), for example after losing this machine.
    /// Keep the file offline; peers learn only its public half, from the agent.
    #[command(after_help = "\
examples:
  proofkin peers recovery-key --profile boss --out boss-recovery.key
Make it when you set up the profile and move the file to offline storage: peers learn the
recovery key from the profile's agent once that (re)starts.")]
    RecoveryKey {
        /// Where to write the recovery key (a new file, readable only by you; move it to
        /// offline storage).
        #[arg(long, value_name = "FILE")]
        out: PathBuf,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Revoke a profile's key with its recovery key: each peer you name drops every key
    /// that recovery key recovers, at once. Run it on any machine that has the file.
    #[command(after_help = "\
examples:
  proofkin peers revoke-key --recovery-key boss-recovery.key p2pa1eyJuYW1lIjoi... 5f2c...e9
  proofkin peers revoke-key --recovery-key boss-recovery.key --profile laptop 5f2c...e9
Name each peer by its ticket or endpoint id (proofkin peers id on that peer shows both).")]
    RevokeKey {
        /// The recovery key file proofkin peers recovery-key wrote.
        #[arg(long, value_name = "FILE")]
        recovery_key: PathBuf,
        /// The peers to tell: tickets or endpoint ids.
        #[arg(required = true)]
        peers: Vec<String>,
        /// Reach the peers through this profile's own relays and lookup (proofkin network
        /// set); without it, n0's public ones. Its key isn't the one revoked.
        #[arg(long)]
        profile: Option<String>,
    },
}

#[derive(Subcommand)]
enum AuthCommand {
    /// Sign a profile in to a provider.
    #[command(after_help = "\
examples:
  proofkin auth login copilot --profile worker1 --gh-user alice
  proofkin auth login copilot --profile worker2 --gh-user bob --host mycorp.ghe.com
  proofkin auth login copilot --profile worker3 --token        (prompts for a GitHub token)
  proofkin auth login claude  --profile worker1                 (browser sign-in)
  proofkin auth login claude  --profile worker2 --api-key
  proofkin auth login codex   --profile worker1                 (browser sign-in)
  proofkin auth login codex   --profile worker2 --api-key
  proofkin auth login workiq  --profile worker1 --tenant contoso.com --client-id <app-id> [--device-code]
  proofkin auth login workiq  --profile worker1 --cli [--account <email>] [--cli-path <path>]   (Microsoft's Work IQ CLI)
Secrets are read from a hidden prompt, or from stdin when piped.")]
    Login {
        #[arg(value_enum)]
        target: AuthTarget,
        #[command(flatten)]
        profile: ProfileArg,
        /// Work IQ: the Entra tenant (id or domain).
        #[arg(long)]
        tenant: Option<String>,
        /// Work IQ: the application (client) id registered for Proofkin.
        #[arg(long)]
        client_id: Option<String>,
        /// Work IQ: sign in with a device code instead of the browser.
        #[arg(long)]
        device_code: bool,
        /// Work IQ: use Microsoft's Work IQ CLI, which signs in by itself (and picks the
        /// tenant from its account).
        #[arg(long, conflicts_with_all = ["client_id", "device_code", "tenant"])]
        cli: bool,
        /// Work IQ CLI: the account it signs in with (the email of an account the CLI has
        /// signed in; default: the CLI's own default account).
        #[arg(long, requires = "cli")]
        account: Option<String>,
        /// Work IQ CLI: where it is, when it isn't on the PATH or in npm's global folder.
        #[arg(long, requires = "cli")]
        cli_path: Option<PathBuf>,
        /// Copilot: use this GitHub CLI account's token (add accounts with `gh auth login`).
        #[arg(long, conflicts_with_all = ["token", "api_key"])]
        gh_user: Option<String>,
        /// Copilot: GitHub host of the account.
        #[arg(long, default_value = DEFAULT_GITHUB_HOST)]
        host: String,
        /// Copilot: a GitHub token. Claude: an OAuth token from `claude setup-token`.
        #[arg(long, conflicts_with = "api_key")]
        token: bool,
        /// Claude: Anthropic API key. Codex: OpenAI API key.
        #[arg(long)]
        api_key: bool,
        #[command(flatten)]
        bridge: BridgeArg,
    },
    /// Show which account each provider uses, for one profile or all profiles.
    Status {
        /// Profile to show (default: all profiles).
        #[arg(long)]
        profile: Option<String>,
        #[command(flatten)]
        bridge: BridgeArg,
    },
    /// Sign a profile out of a provider (or Work IQ) and delete its stored credentials.
    Logout {
        #[arg(value_enum)]
        target: AuthTarget,
        #[command(flatten)]
        profile: ProfileArg,
        #[command(flatten)]
        bridge: BridgeArg,
    },
}

/// What `proofkin auth logout` signs out of: a provider, or the Work IQ account (which is
/// not an LLM provider).
#[derive(Clone, Copy, ValueEnum)]
enum AuthTarget {
    Copilot,
    Claude,
    Codex,
    Workiq,
}

impl AuthTarget {
    fn provider(self) -> Option<Provider> {
        match self {
            AuthTarget::Copilot => Some(Provider::Copilot),
            AuthTarget::Claude => Some(Provider::Claude),
            AuthTarget::Codex => Some(Provider::Codex),
            AuthTarget::Workiq => None,
        }
    }
}

#[derive(ClapArgs)]
struct ProfileArg {
    /// Agent profile (identity) to sign in.
    #[arg(long = "profile", id = "profile")]
    name: String,
}

#[derive(Subcommand)]
enum ServiceCommand {
    /// Set up an existing profile to start at sign-in. Pass its usual start options after --.
    Install {
        #[command(flatten)]
        profile: ProfileArg,
        #[arg(last = true, value_name = "ARGS")]
        args: Vec<String>,
    },
    /// Show the sign-in entry, saved start options and whether the agent is running.
    Status {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Stop the sign-in service and remove the entry and its saved start options.
    Uninstall {
        #[command(flatten)]
        profile: ProfileArg,
    },
    #[command(hide = true)]
    Run {
        #[command(flatten)]
        profile: ProfileArg,
    },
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

/// Opens `url` in the default browser.
fn open_browser(url: &str) -> std::io::Result<()> {
    let (program, args): (&str, &[&str]) = if cfg!(windows) {
        // `start` treats the first quoted argument as a window title.
        ("cmd", &["/C", "start", ""])
    } else if cfg!(target_os = "macos") {
        ("open", &[])
    } else {
        ("xdg-open", &[])
    };
    // Some browser launchers echo their arguments on failure.
    std::process::Command::new(program)
        .args(args)
        .arg(url)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}

/// The web UI port the profile used last, kept so its tabs come back at the same origin.
/// 0 (a free port) when there is none, it can't be read, or another program has it now:
/// the agent still starts, and open tabs need the new link once.
fn saved_ui_port(path: &std::path::Path) -> u16 {
    let saved = match std::fs::read_to_string(path) {
        Ok(saved) => saved,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return 0,
        Err(e) => {
            eprintln!(
                "could not read the web UI port in {} ({e}); using a free port",
                path.display()
            );
            return 0;
        }
    };
    let Ok(port) = saved.trim().parse::<u16>() else {
        eprintln!(
            "{} doesn't hold a port; the web UI uses a free port",
            path.display()
        );
        return 0;
    };
    if port != 0 && std::net::TcpListener::bind(("127.0.0.1", port)).is_err() {
        eprintln!(
            "the web UI's port {port} is taken; using a free port (open tabs need the new link once)"
        );
        return 0;
    }
    port
}

async fn run_open(name: &str, print: bool, sign_out: bool, host: Option<String>) -> Result<()> {
    let profile = Profile::open(name)?;
    if sign_out {
        let count = proofkin::ui::sign_out_sessions(&profile)?;
        let tabs = if count == 1 { "tab" } else { "tabs" };
        println!("profile '{name}': signed out {count} {tabs}.");
        return Ok(());
    }
    let host = match host {
        Some(host) => {
            let host = proofkin::ui::hosts::parse(&host)?;
            if !proofkin::ui::hosts::allowed(&profile.config).contains(&host) {
                bail!(
                    "the web UI of profile '{name}' doesn't answer at {host}; allow it first with: proofkin ui hosts add {host} --profile {name}"
                );
            }
            Some(host)
        }
        None => None,
    };
    let Some(mut link) = proofkin::ui::running_link(&profile).await? else {
        let start = format!("proofkin --name {name} --ui");
        bail!("no agent for profile '{name}' is running with --ui; start one with: {start}");
    };
    if let Some(host) = &host {
        link = if proofkin::ui::hosts::link_only(&profile.config, host) {
            proofkin::ui::hosts::link_through(&link, host).context("invalid web UI link")?
        } else {
            // A tab there signs in with GitHub: the link would open nothing.
            format!("https://{host}/")
        };
    }
    if print {
        println!("{link}");
    } else {
        open_browser(&link).with_context(|| {
            format!("could not open a browser; run: proofkin open --profile {name} --print")
        })?;
    }
    Ok(())
}

#[derive(ClapArgs)]
struct PeerStateArgs {
    /// The peer's name or endpoint id.
    peer: String,
    /// When taking it offline, stop running work immediately.
    #[arg(long)]
    now: bool,
    #[command(flatten)]
    profile: ProfileArg,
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

#[tokio::main]
async fn main() -> Result<ExitCode> {
    let cli = Cli::parse();
    proofkin::resources::hold_work_for_resources();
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
        Some(Command::Machine(MachineCommand::Work { setting, profile })) => {
            let off = setting == Switch::Off;
            Profile::open(&profile.name)?.set_work_off(off)?;
            if off {
                println!(
                    "{}'s plans keep work off this machine: squad, #any and fallback steps \
                     never go to an agent here",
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
        Some(Command::Mcp(command)) => run_mcp(command),
        Some(Command::Plugin(command)) => run_plugin(command).await,
        Some(Command::Worker(command)) => run_worker(command),
        Some(Command::Workiq(command)) => run_workiq(command).await,
        Some(Command::Standin(command)) => run_standin(command).await,
        Some(Command::Squad(command)) => run_squad(command),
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
        Some(Command::Agent(command)) => run_agent_command(command),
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
        Some(Command::Schedule(command)) => run_schedule(command),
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
                remove_worker(&name)?;
                return Ok(ExitCode::SUCCESS);
            }
            profile.delete()?;
            println!("profile '{name}' deleted");
            Ok(())
        }
        Some(Command::Setup { registry }) => {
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
            let args = proofkin::start::StartArgs { repo, name, checks };
            proofkin::start::run(&profile.name, args).await
        }
        Some(Command::Audit {
            profile,
            limit,
            json,
            export,
            header,
        }) => run_audit(
            &profile.name,
            limit,
            json,
            export.as_deref(),
            header.as_deref(),
        ),
        Some(Command::Worktrees { profile }) => run_worktrees(&profile.name),
        Some(Command::TaskChecks { dir, checks, deps }) => {
            proofkin::checks_mcp::serve(dir, proofkin::shares::parse_checks(&checks)?, deps).await
        }
        None => return run_agent(cli.run).await,
    }?;
    Ok(ExitCode::SUCCESS)
}

fn service_agent_args(profile: &str, args: &[String]) -> Result<RunArgs> {
    let start = ["proofkin".into()]
        .into_iter()
        .chain(proofkin::service::profile_args(profile))
        .chain(args.iter().cloned());
    let parsed = Cli::try_parse_from(start)
        .map_err(|error| anyhow!("invalid agent start arguments: {error}"))?;
    anyhow::ensure!(
        parsed.command.is_none() && parsed.upgrade.is_none(),
        "give agent start options after --, not a Proofkin command"
    );
    Ok(parsed.run)
}

async fn run_service(command: ServiceCommand) -> Result<()> {
    use proofkin::service;

    match command {
        ServiceCommand::Install { profile, args } => {
            let profile = Profile::open(&profile.name)?;
            service_agent_args(&profile.name, &args)?;
            service::install(&profile, args)?;
            println!(
                "profile '{}': service installed; it starts at sign-in",
                profile.name
            );
            if cfg!(target_os = "linux") {
                println!("To start before you sign in on Linux, run: loginctl enable-linger");
            }
        }
        ServiceCommand::Status { profile } => {
            let profile = Profile::open(&profile.name)?;
            let status = service::status(&profile)?;
            let installed = if status.installed {
                "installed"
            } else {
                "not installed"
            };
            let running = if status.running {
                "running"
            } else {
                "not running"
            };
            println!(
                "profile '{}': service {installed}; agent {running}",
                profile.name
            );
            if let Some(args) = &status.args {
                let mut start = service::profile_args(&profile.name);
                start.extend_from_slice(args);
                println!("Saved arguments: {}", serde_json::to_string(&start)?);
            } else {
                println!("No saved start arguments.");
            }
            if status.opens_window {
                let command = service::reinstall_command(
                    &profile.name,
                    status.args.as_deref().unwrap_or_default(),
                );
                println!("This entry opens a window when it starts: run {command} to replace it.");
            }
        }
        ServiceCommand::Uninstall { profile } => {
            let profile = Profile::open(&profile.name)?;
            service::uninstall(&profile)?;
            println!("profile '{}': service uninstalled", profile.name);
        }
        ServiceCommand::Run { profile } => service::run(&profile.name).await?,
    }
    Ok(())
}

fn release_api_base() -> Result<reqwest::Url> {
    let api_base = reqwest::Url::parse("https://api.github.com/")?;
    Ok(api_base)
}

async fn run_upgrade(version: Option<Version>, allow_unattested: bool) -> Result<()> {
    if let Some(refusal) = proofkin::upgrade::image_refusal() {
        bail!("{refusal}");
    }
    let Some(repo) = option_env!("PROOFKIN_RELEASE_REPO") else {
        bail!(
            "this proofkin was built from source, so --upgrade doesn't replace it: update it the way you built it, or install a release with the installer (README, Install)"
        );
    };
    let api_base = release_api_base()?;
    let profiles_root = proofkin::profile::profiles_root().ok();
    let (token, token_env) = release_token_from_env();
    let source = proofkin::upgrade::ReleaseSource::configured(None)?;
    let trust = proofkin::upgrade::attestation::TrustRoot::sigstore();
    let upgrade = Upgrade {
        repo,
        target: env!("PROOFKIN_TARGET"),
        current_version: env!("CARGO_PKG_VERSION"),
        exe: &std::env::current_exe().context("could not find the running executable")?,
        api_base: &api_base,
        token: token.as_deref(),
        token_env,
        github_cli: &GhOnPath,
        profiles_root: profiles_root.as_deref(),
        source: source.as_ref(),
        trust: &trust,
        allow_unattested,
    };
    println!("{}", upgrade.run(version, try_binary).await?);
    Ok(())
}

fn run_audit(
    profile: &str,
    limit: usize,
    json: bool,
    export: Option<&str>,
    header: Option<&str>,
) -> Result<()> {
    let profile = Profile::open(profile)?;
    if let Some(sink) = export {
        println!(
            "{}",
            proofkin::audit_export::configure(&profile, sink, header)?
        );
        return Ok(());
    }
    let export_status = || {
        if let Some(status) = proofkin::audit_export::status(&profile) {
            println!("{status}");
        }
    };
    let entries = AuditLog::read_records(&profile.audit_path(), limit)?;
    if json {
        for entry in &entries {
            println!("{}", serde_json::to_string(entry)?);
        }
        return Ok(());
    }
    if entries.is_empty() {
        println!("profile '{}': no peer tasks recorded yet", profile.name);
        export_status();
        return Ok(());
    }
    println!(
        "{:<20} {:<14} {:>5} {:<8} {:<16} {:<8} {:>8}  prompt",
        "time (UTC)", "peer", "task", "provider", "access", "outcome", "seconds"
    );
    let timestamp = |ms| {
        let secs = ms / 1000;
        let (days, rem) = (secs / 86_400, secs % 86_400);
        format!(
            "{} {:02}:{:02}:{:02}",
            civil_date(days),
            rem / 3600,
            rem % 3600 / 60,
            rem % 60
        )
    };
    let mut tasks = Vec::new();
    for record in entries {
        let e = match record {
            AuditRecord::Task(task) => *task,
            AuditRecord::Pause(record) => {
                let text = match record.event {
                    PauseEvent::Pause => "Paused by its owner",
                    PauseEvent::Resume => "Resumed by its owner",
                };
                println!("{:<20} {text}", timestamp(record.ts_ms));
                continue;
            }
            AuditRecord::Control(record) => {
                let text = proofkin::agent::describe_control_status(
                    "This agent",
                    record.state,
                    &record.status,
                );
                let origin = record
                    .origin
                    .map_or_else(String::new, |origin| format!(" ({origin})"));
                println!(
                    "{:<20} {} asked: {text}{origin}",
                    timestamp(record.ts_ms),
                    record.requested_by
                );
                continue;
            }
            AuditRecord::StandIn(record) => {
                // Only the kind: the question itself stays in the stand-in's log.
                println!(
                    "{:<20} The stand-in decided a question: {}",
                    timestamp(record.ts_ms),
                    record.standin.name()
                );
                continue;
            }
            AuditRecord::MergeHold(record) => {
                println!("{:<20} {}", timestamp(record.ts_ms), record.text());
                continue;
            }
            AuditRecord::Limits(record) => {
                println!("{:<20} {}", timestamp(record.ts_ms), record.describe());
                continue;
            }
            AuditRecord::PeerReview(record) => {
                println!("{:<20} {}", timestamp(record.ts_ms), record.describe());
                continue;
            }
            AuditRecord::PeerApproval(record) => {
                println!("{:<20} {}", timestamp(record.ts_ms), record.describe());
                continue;
            }
            AuditRecord::PeerAccount(record) => {
                println!("{:<20} {}", timestamp(record.ts_ms), record.describe());
                continue;
            }
        };
        if e.is_automatic_merge() {
            // Not a task: the boss merged a plan's pull request.
            println!(
                "{:<20} {}",
                timestamp(e.ts_ms),
                e.origin
                    .as_deref()
                    .unwrap_or("The boss merged a pull request.")
            );
            continue;
        }
        let access = e.access.map_or("-".to_owned(), |a| a.to_string());
        let outcome = serde_json::to_value(e.outcome)?;
        println!(
            "{:<20} {:<14} {:>5} {:<8} {:<16} {:<8} {:>8.1}  {} chars, sha256 {}{}{}{}",
            timestamp(e.ts_ms),
            e.peer,
            e.task_id,
            if e.team {
                "team".to_owned()
            } else {
                e.provider.to_string()
            },
            access,
            outcome.as_str().unwrap_or("?"),
            e.duration_ms as f64 / 1000.0,
            e.prompt_chars,
            &e.prompt_sha256[..12],
            e.origin
                .as_deref()
                .map(|of| format!("\n{:>22}{of}", "part of: "))
                .unwrap_or_default(),
            e.error
                .as_deref()
                .map(|err| format!("\n{:>22}{err}", "error: "))
                .unwrap_or_default(),
            e.usage
                .as_ref()
                .map(|u| format!("\n{:>22}{}", "used: ", u.describe()))
                .unwrap_or_default(),
        );
        if let Some(note) = &e.approval_note {
            println!(
                "{:>22}{}: {note}",
                "delegate: ",
                e.model.as_deref().unwrap_or("default model")
            );
        }
        tasks.push(e);
    }
    let totals = proofkin::audit::usage_totals(&tasks);
    if !totals.is_empty() {
        println!("usage by peer and provider, as providers reported it:");
        for t in &totals {
            println!(
                "  {:<14} {:<8} {:>5} task{}  {}",
                t.peer,
                t.provider,
                t.tasks,
                if t.tasks == 1 { " " } else { "s" },
                t.usage.describe()
            );
        }
    }
    println!("log: {}", profile.audit_path().display());
    export_status();
    Ok(())
}

/// `YYYY-MM-DD` for days since 1970-01-01 (proleptic Gregorian calendar).
fn civil_date(days: u64) -> String {
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

async fn run_workiq(command: WorkiqCommand) -> Result<()> {
    use proofkin::workiq::audit::{Audit, set_budget};
    match command {
        WorkiqCommand::Usage { profile } => {
            let profile = Profile::open(&profile.name)?;
            let report = Audit::for_profile(&profile).report()?;
            print!("{}", report.describe(&profile.name));
        }
        WorkiqCommand::Agents { profile } => {
            let profile = Profile::open(&profile.name)?;
            let client = proofkin::workiq::context::client_for_profile(&profile)?;
            print!(
                "{}",
                proofkin::workiq::context::agents_listing(&client).await?
            );
        }
        WorkiqCommand::Doctor { json, profile } => {
            let profile = Profile::open(&profile.name)?;
            let report = proofkin::workiq::doctor::Doctor::new(&profile).run().await;
            if json {
                println!("{}", serde_json::to_string_pretty(&report.to_json())?);
            } else {
                print!("{}", report.describe());
            }
            if !report.passed() {
                std::process::exit(1);
            }
        }
        WorkiqCommand::Budget {
            per_day,
            per_run,
            profile,
        } => {
            let mut profile = Profile::open(&profile.name)?;
            let budget = set_budget(&mut profile, per_day, per_run)?;
            println!(
                "profile '{}': Work IQ budget is {} calls a day and {} calls per run",
                profile.name,
                budget.per_day(),
                budget.per_run()
            );
        }
        WorkiqCommand::Changes {
            state,
            wait,
            profile,
        } => {
            let mut profile = Profile::open(&profile.name)?;
            let on = state == Switch::On;
            if !on && wait.is_some() {
                bail!("--wait is for `proofkin workiq changes on`");
            }
            // Turned on again without --wait, it keeps the wait set before.
            let kept = profile
                .config
                .workiq_changes
                .as_ref()
                .and_then(|c| c.wait_minutes);
            profile.config.workiq_changes = on.then(|| WorkIqChanges {
                wait_minutes: wait.or(kept),
            });
            profile.save()?;
            if let Some(changes) = &profile.config.workiq_changes {
                println!(
                    "profile '{}': Microsoft 365 changes are on: a plan's @workiq apply=STEP step makes the changes step STEP proposed, once you sign them off, and a digital worker's task for you, in a folder whose workiq server has --changes, makes each change it asks for once you sign it off, waiting up to {} minute{} for you",
                    profile.name,
                    changes.wait_minutes(),
                    if changes.wait_minutes() == 1 { "" } else { "s" }
                );
            } else {
                println!(
                    "profile '{}': Microsoft 365 changes are off: plans and digital workers' tasks make none",
                    profile.name
                );
            }
        }
        WorkiqCommand::Notices {
            to,
            chat,
            list,
            profile,
        } => {
            use proofkin::profile::WorkIqNotices;
            use proofkin::workiq::notice;
            let mut profile = Profile::open(&profile.name)?;
            let holder = profile.workiq_profile()?;
            if holder.name != profile.name {
                bail!(
                    "'{}' uses '{}''s Work IQ account, so its sign-off notices go where '{}''s go; set them with: proofkin workiq notices off|mail|teams --profile {}",
                    profile.name,
                    holder.name,
                    holder.name,
                    holder.name
                );
            }
            if to != NoticeTarget::Teams && (chat.is_some() || list) {
                bail!("--chat and --list are for `proofkin workiq notices teams`");
            }
            let setting = match (to, chat) {
                (NoticeTarget::Off, _) => None,
                (NoticeTarget::Mail, _) => {
                    let (_, account) = profile.workiq_account()?;
                    if !account.upn.contains('@') {
                        bail!(
                            "notices by mail go to the Work IQ account's own address, and Proofkin doesn't know it for this sign-in ({}); sign in with your account (for Microsoft's CLI: proofkin auth login workiq --cli --account you@example.com --profile {}), or send notices to Teams: proofkin workiq notices teams --chat <id> --profile {}",
                            account.upn,
                            profile.name,
                            profile.name
                        );
                    }
                    Some(WorkIqNotices::Mail)
                }
                (NoticeTarget::Teams, Some(_)) if list => {
                    bail!("give --chat <id> or --list, not both");
                }
                (NoticeTarget::Teams, None) if list => {
                    let client = proofkin::workiq::context::client_for_profile(&profile)?;
                    let chats = notice::list_chats(&client).await?;
                    if chats.is_empty() {
                        println!(
                            "Microsoft Graph lists no Teams chats of yours that notices can go to"
                        );
                    } else {
                        println!(
                            "your recent Teams chats (id, type, topic); choose one with: proofkin workiq notices teams --chat <id> --profile {}",
                            profile.name
                        );
                        for chat in chats {
                            println!("  {}", chat.describe());
                        }
                    }
                    return Ok(());
                }
                (NoticeTarget::Teams, None) => {
                    bail!(
                        "give the Teams chat notices go to with --chat <id>; list yours with: proofkin workiq notices teams --list --profile {}",
                        profile.name
                    );
                }
                (NoticeTarget::Teams, Some(id)) => {
                    notice::check_chat_id(&id).map_err(|e| anyhow!(e))?;
                    let client = proofkin::workiq::context::client_for_profile(&profile)?;
                    notice::check_chat(&client, &id).await?;
                    Some(WorkIqNotices::Teams { chat: id })
                }
            };
            profile.config.workiq_notices = setting;
            profile.save()?;
            match &profile.config.workiq_notices {
                Some(setting) => {
                    let (_, account) = profile.workiq_account()?;
                    println!(
                        "profile '{}': sign-off notices go {}: each sign-off that waits for you is also told there, once (which one and how to answer it, never what you sign off); you still answer it in Proofkin",
                        profile.name,
                        setting.describe(&account.upn)
                    );
                }
                None => println!(
                    "profile '{}': sign-off notices are off: a sign-off that waits for you shows only in Proofkin",
                    profile.name
                ),
            }
        }
        WorkiqCommand::CheckWrites {
            account,
            mail,
            chat,
            status,
            json,
            profile,
        } => {
            use proofkin::workiq::write_check::WriteCheck;
            let profile = Profile::open(&profile.name)?;
            let (holder, signed_in) = profile.workiq_account()?;
            if holder.name != profile.name {
                bail!(
                    "'{}' uses '{}''s Work IQ account; check its writes with --profile {}",
                    profile.name,
                    holder.name,
                    holder.name
                );
            }
            if !signed_in.upn.eq_ignore_ascii_case(account.trim()) {
                bail!(
                    "profile '{}' is signed in to Work IQ as {}, not {}; the check writes only with the account you name",
                    profile.name,
                    signed_in.upn,
                    account.trim()
                );
            }
            let check = WriteCheck {
                mail,
                chat,
                status,
                ..WriteCheck::default()
            };
            let client = proofkin::workiq::context::client_for_profile(&profile)?;
            let report = check.run(Arc::new(client), &signed_in.upn).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print!("{}", report.describe());
            }
            if !report.passed() {
                std::process::exit(1);
            }
        }
    }
    Ok(())
}

/// Changes the stand-in configuration of the profile `profile` names with `change`.
fn change_standin(
    profile: &ProfileArg,
    change: impl FnOnce(&mut proofkin::standin::StandIn) -> Result<()>,
) -> Result<(Profile, proofkin::standin::StandIn)> {
    let profile = Profile::open(&profile.name)?;
    let standin = proofkin::standin::StandIn::update(&profile.standin_path(), change)?;
    Ok((profile, standin))
}

async fn run_standin(command: StandinCommand) -> Result<()> {
    match command {
        StandinCommand::Show { profile } => {
            let profile = Profile::open(&profile.name)?;
            let standin = proofkin::standin::StandIn::load(&profile.standin_path())?;
            print!("{}", standin.describe(&profile));
        }
        StandinCommand::On { profile } => {
            let (profile, standin) = change_standin(&profile, |standin| {
                standin.enabled = true;
                Ok(())
            })?;
            println!("profile '{}': the stand-in is on", profile.name);
            println!("the stand-in {}", standin.activity_in(&profile));
        }
        StandinCommand::Off { profile } => {
            let (profile, _) = change_standin(&profile, |standin| {
                standin.enabled = false;
                Ok(())
            })?;
            println!(
                "profile '{}': the stand-in is off: it answers no one",
                profile.name
            );
        }
        StandinCommand::Away { state, profile } => {
            let (profile, standin) = change_standin(&profile, |standin| {
                standin.away = state;
                Ok(())
            })?;
            println!("profile '{}': away is {}", profile.name, state.describe());
            println!("the stand-in {}", standin.activity_in(&profile));
        }
        StandinCommand::StatusMessage { state, profile } => {
            let (profile, standin) = change_standin(&profile, |standin| {
                standin.status_message = state == Switch::On;
                Ok(())
            })?;
            println!(
                "profile '{}': status-message is {}",
                profile.name,
                standin.describe_status_message(&profile)
            );
            if state == Switch::Off {
                println!(
                    "while it runs, the agent clears the status message it set within a minute, \
                     if it is still its own"
                );
            }
        }
        StandinCommand::Teams(command) => run_standin_teams(command)?,
        StandinCommand::Label { text, profile } => {
            let (profile, standin) = change_standin(&profile, |standin| standin.set_label(&text))?;
            println!(
                "profile '{}': the stand-in's label is {}",
                profile.name,
                standin.label(&profile).describe()
            );
        }
        StandinCommand::Audience {
            everyone,
            allow,
            deny,
            profile,
        } => {
            let (profile, standin) = change_standin(&profile, |standin| {
                let audience = &mut standin.audience;
                match (everyone, allow, deny) {
                    (_, Some(allow), _) => audience.set_allow(&allow),
                    (_, _, Some(deny)) => audience.set_deny(&deny),
                    (Some(AudienceAll::Everyone), None, None) => {
                        audience.set_everyone();
                        Ok(())
                    }
                    (None, None, None) => bail!("give everyone, --allow PEOPLE or --deny PEOPLE"),
                }
            })?;
            println!(
                "profile '{}': the stand-in answers {}",
                profile.name,
                standin.audience.describe()
            );
        }
        StandinCommand::Escalation {
            name,
            teams_user,
            clear,
            profile,
        } => {
            let (profile, standin) = change_standin(&profile, |standin| {
                if clear {
                    standin.escalation = None;
                    return Ok(());
                }
                let name = name.as_deref().unwrap_or_default();
                standin.set_escalation(name, teams_user.as_deref())
            })?;
            match &standin.escalation {
                Some(contact) => println!(
                    "profile '{}': the stand-in's escalation contact is {}",
                    profile.name,
                    contact.describe()
                ),
                None => println!(
                    "profile '{}': the stand-in has no escalation contact",
                    profile.name
                ),
            }
        }
        StandinCommand::Limits {
            per_asker_per_day,
            chat_cooldown,
            profile,
        } => {
            if per_asker_per_day.is_none() && chat_cooldown.is_none() {
                bail!("give --per-asker-per-day N, --chat-cooldown DURATION or both");
            }
            let (profile, standin) = change_standin(&profile, |standin| {
                standin.limits.set(per_asker_per_day, chat_cooldown)
            })?;
            println!(
                "profile '{}': the stand-in's limits are {}",
                profile.name,
                standin.limits.describe()
            );
        }
        StandinCommand::Labels { labels, profile } => {
            let (profile, standin) =
                change_standin(&profile, |standin| standin.set_labels(&labels))?;
            println!(
                "profile '{}': the stand-in's labels are {}",
                profile.name,
                standin.describe_labels()
            );
            for (topic, why) in standin.topics_not_allowed(&profile.knowledge()) {
                println!(
                    "the topic '{}' only takes messages: {}",
                    topic.name,
                    why.describe()
                );
            }
        }
        StandinCommand::Model { model, profile } => {
            let (profile, standin) = change_standin(&profile, |standin| standin.set_model(&model))?;
            println!(
                "profile '{}': the stand-in routes questions and answers them with {}",
                profile.name,
                standin.describe_model()
            );
            if let Err(e) = standin.model_for(&profile) {
                eprintln!(
                    "warning: no model can answer yet, so the stand-in takes a message: {e:#}"
                );
            }
            if let Some(agent) = &standin.agent {
                println!(
                    "while the stand-in agent {agent} is set, the stand-in answers on its \
                     release's model (proofkin standin agent default goes back to this one)"
                );
            }
        }
        StandinCommand::Agent { name, profile } => {
            let profile = Profile::open(&profile.name)?;
            let mut release = None;
            let standin = proofkin::standin::StandIn::update(&profile.standin_path(), |standin| {
                release = standin.set_agent(&profile, &name)?;
                Ok(())
            })?;
            match release {
                Some(release) => println!(
                    "profile '{}': the stand-in answers by {}, the active release of the \
                     stand-in agent {}: its instructions, on {}",
                    profile.name,
                    release.describe(),
                    release.name,
                    release.route
                ),
                None => println!(
                    "profile '{}': the stand-in answers by the built-in instructions, the \
                     stand-in template's, with {}",
                    profile.name,
                    standin.describe_model()
                ),
            }
            if let Err(e) = standin.answerer(&profile) {
                eprintln!(
                    "warning: no model can answer yet, so the stand-in takes a message: {e:#}"
                );
            }
        }
        StandinCommand::Ask {
            asker,
            question,
            json,
            bridge,
            profile,
        } => {
            if question.trim().is_empty() {
                bail!("give the question to ask, like \"When does the payments release ship?\"");
            }
            let profile = Profile::open(&profile.name)?;
            let standin = proofkin::standin::StandIn::load(&profile.standin_path())?;
            let trial = standin
                .ask_with_model(&profile, asker, &question, bridge.path())
                .await;
            if json {
                println!("{}", serde_json::to_string_pretty(&trial)?);
            } else {
                print!("{}", trial.describe());
            }
        }
        StandinCommand::Queue {
            action,
            id,
            text,
            send,
            save_to,
            json,
            profile,
        } => {
            let answer = text.map(|text| proofkin::standin::answers::Answer {
                text,
                send,
                save_to,
            });
            run_standin_queue(action, id, answer, json, &profile).await?;
        }
        StandinCommand::Log {
            since,
            json,
            profile,
        } => run_standin_log(since, json, &profile)?,
        StandinCommand::Digest {
            daily,
            state,
            since,
            profile,
        } => run_standin_digest(daily.and(state), since, &profile)?,
        StandinCommand::Retention { days, profile } => {
            let (profile, standin) =
                change_standin(&profile, |standin| standin.set_retention(days))?;
            println!(
                "profile '{}': the stand-in's log keeps a question {}",
                profile.name,
                standin.describe_retention()
            );
            println!("the agent removes older questions when it starts and once a day");
        }
        StandinCommand::Topic(command) => run_standin_topic(command)?,
        StandinCommand::Never(command) => run_standin_never(command)?,
        StandinCommand::Channel(command) => run_standin_channel(command).await?,
    }
    Ok(())
}

/// Watches a Teams channel, looked up through Work IQ, stops watching one, or lists them.
async fn run_standin_channel(command: StandinChannelCommand) -> Result<()> {
    use proofkin::standin::{StandIn, channels};
    match command {
        StandinChannelCommand::Add {
            team,
            channel,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let client = channels::connect(&profile)?;
            let found = channels::resolve(&client, &team, &channel).await?;
            let shown = found.describe(&profile.name);
            let replaced = StandIn::update_channels(&profile.standin_path(), |standin| {
                Ok(standin.add_channel(found))
            })?;
            let done = if replaced {
                "still watches"
            } else {
                "now watches"
            };
            println!(
                "profile '{}': the stand-in {done} this Teams channel for @mentions of you; the \
                 agent reads it while you are away",
                profile.name
            );
            println!("  {shown}");
        }
        StandinChannelCommand::Remove {
            team,
            channel,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let removed = StandIn::update_channels(&profile.standin_path(), |standin| {
                standin.remove_channel(&team, &channel)
            })?;
            println!(
                "profile '{}': the stand-in no longer watches {}",
                profile.name,
                removed.name()
            );
        }
        StandinChannelCommand::List { profile } => {
            let profile = Profile::open(&profile.name)?;
            let standin = StandIn::load(&profile.standin_path())?;
            print!("{}", standin.describe_channel_list(&profile));
        }
    }
    Ok(())
}

/// Turns posting the stand-in's replies in Teams on, after showing the rules that can't be
/// turned off and asking for confirmation, or off.
fn run_standin_teams(command: StandinTeamsCommand) -> Result<()> {
    let StandinTeamsCommand::Replies {
        state,
        yes,
        profile,
    } = command;
    let profile = Profile::open(&profile.name)?;
    let path = profile.standin_path();
    let on = state == Switch::On;
    if on {
        proofkin::standin::StandIn::load(&path)?.teams_release(&profile)?;
        let stdin = std::io::stdin();
        let interactive = stdin.is_terminal();
        proofkin::standin::confirm_teams_replies(
            &profile.name,
            yes,
            interactive,
            &mut stdin.lock(),
            &mut std::io::stdout(),
        )?;
    }
    let standin = proofkin::standin::StandIn::update(&path, |standin| {
        standin.set_teams_replies(&profile, on)
    })?;
    println!(
        "profile '{}': teams replies are {}",
        profile.name,
        standin.describe_teams_replies(&profile)
    );
    if on {
        println!("the stand-in {}", standin.activity_in(&profile));
    }
    Ok(())
}

/// Lists the questions waiting in the queue of the profile `profile` names; with `done` and
/// `id`, marks that one done; with `answer`, `id` and `answer`, answers it.
async fn run_standin_queue(
    action: Option<QueueAction>,
    id: Option<String>,
    answer: Option<proofkin::standin::answers::Answer>,
    json: bool,
    profile: &ProfileArg,
) -> Result<()> {
    use proofkin::standin::{answers, log};
    let profile = Profile::open(&profile.name)?;
    let now = proofkin::runs::unix_now();
    match (action, id, answer) {
        (Some(QueueAction::Done), Some(id), None) => {
            let entry = log::mark_done(&profile, &id, now)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&entry)?);
            } else {
                let (id, asker) = (&entry.id, &entry.asker.name);
                println!(
                    "profile '{}': the question {id} from {asker} is done: it left the queue",
                    profile.name
                );
            }
        }
        (Some(QueueAction::Answer), Some(id), Some(answer)) => {
            let connect = || answers::connect(&profile);
            let entry = answers::answer(&profile, &id, &answer, connect, now).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&entry)?);
            } else {
                print!("{}", answers::describe_answered(&entry));
            }
        }
        (Some(QueueAction::Answer), Some(_), None) => bail!(
            "give your answer with --text, and --send, --save-to TOPIC or both: proofkin standin \
             queue answer <id> --text TEXT --send"
        ),
        (None, None, None) => {
            let queue = log::queue(&profile, now)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&queue)?);
            } else {
                print!("{}", log::describe_queue(&profile.name, &queue));
            }
        }
        (Some(QueueAction::Done), Some(_), Some(_)) => bail!(
            "--text, --send and --save-to go with answer, not done: proofkin standin queue \
             answer <id> --text TEXT --send"
        ),
        _ => bail!(
            "give done or answer and the question's ID: proofkin standin queue done <id>, or \
             proofkin standin queue answer <id> --text TEXT --send"
        ),
    }
    Ok(())
}

/// Prints the stand-in's log of the profile `profile` names, with `since` (in seconds) only
/// the questions asked within it.
fn run_standin_log(since: Option<u64>, json: bool, profile: &ProfileArg) -> Result<()> {
    use proofkin::standin::log;
    let profile = Profile::open(&profile.name)?;
    let standin = proofkin::standin::StandIn::load(&profile.standin_path())?;
    let now = proofkin::runs::unix_now();
    let entries = log::entries(&profile, now, standin.retention_secs(), since)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&entries)?);
    } else {
        print!("{}", log::describe_log(&profile.name, &entries, since));
    }
    Ok(())
}

/// `proofkin standin digest`: with `daily`, turns the daily digest on or off; else prints the
/// digest (see [`proofkin::standin::digest::View`]).
fn run_standin_digest(
    daily: Option<Switch>,
    since: Option<u64>,
    profile: &ProfileArg,
) -> Result<()> {
    use proofkin::standin::digest;
    if let Some(state) = daily {
        let (profile, standin) = change_standin(profile, |standin| {
            standin.digest_daily = state == Switch::On;
            Ok(())
        })?;
        println!(
            "profile '{}': digest is {}",
            profile.name,
            digest::describe_setting(&standin, &profile)
        );
        return Ok(());
    }
    let profile = Profile::open(&profile.name)?;
    let now = chrono::Local::now().timestamp();
    let view = digest::View::of(&profile, now, since, &chrono::Local)?;
    print!("{}", view.describe(&profile.name, &chrono::Local));
    Ok(())
}

fn run_standin_never(command: StandinNeverCommand) -> Result<()> {
    match command {
        StandinNeverCommand::Add { subject, profile } => {
            let mut done = (String::new(), false);
            let (profile, _) = change_standin(&profile, |standin| {
                done = standin.add_never(&subject)?;
                Ok(())
            })?;
            let (subject, added) = done;
            if added {
                println!(
                    "profile '{}': added \"{subject}\" to the stand-in's never-answer list",
                    profile.name
                );
            } else {
                println!(
                    "profile '{}': \"{subject}\" is on the stand-in's never-answer list already",
                    profile.name
                );
            }
        }
        StandinNeverCommand::Remove { subject, profile } => {
            let mut removed = String::new();
            let (profile, _) = change_standin(&profile, |standin| {
                removed = standin.remove_never(&subject)?;
                Ok(())
            })?;
            println!(
                "profile '{}': removed \"{removed}\" from the stand-in's never-answer list",
                profile.name
            );
        }
        StandinNeverCommand::List { profile } => {
            let profile = Profile::open(&profile.name)?;
            let standin = proofkin::standin::StandIn::load(&profile.standin_path())?;
            print!("{}", standin.describe_never_list(&profile));
        }
    }
    Ok(())
}

fn run_standin_topic(command: StandinTopicCommand) -> Result<()> {
    use proofkin::standin::{StandIn, Topic};
    match command {
        StandinTopicCommand::Add {
            name,
            about,
            knowledge,
            skills,
            mcp,
            mode,
            profile,
        } => {
            let topic = Topic::new(&name, &about, &knowledge, &skills, &mcp, mode)?;
            let name = topic.name.clone();
            let shown = topic.describe();
            let profile = Profile::open(&profile.name)?;
            let mut replaced = false;
            let standin = StandIn::update(&profile.standin_path(), |standin| {
                replaced = standin.add_topic(&profile, topic)?;
                Ok(())
            })?;
            let done = if replaced { "replaced" } else { "added" };
            println!(
                "profile '{}': {done} the stand-in topic '{name}'",
                profile.name
            );
            print!("{shown}");
            println!("the stand-in {}", standin.activity_in(&profile));
        }
        StandinTopicCommand::Remove { name, profile } => {
            let mut removed = String::new();
            let (profile, standin) = change_standin(&profile, |standin| {
                removed = standin.remove_topic(&name)?.name;
                Ok(())
            })?;
            println!(
                "profile '{}': removed the stand-in topic '{removed}'",
                profile.name
            );
            println!("the stand-in {}", standin.activity_in(&profile));
        }
        StandinTopicCommand::List { profile } => {
            let profile = Profile::open(&profile.name)?;
            let standin = StandIn::load(&profile.standin_path())?;
            print!("{}", standin.describe_topics(&profile));
        }
    }
    Ok(())
}

fn run_worker(command: WorkerCommand) -> Result<()> {
    use proofkin::workers;
    match command {
        WorkerCommand::Create {
            name,
            owner,
            role,
            providers,
            folders,
            start_with_owner,
            workiq,
        } => {
            let owner = Profile::open(&owner)?;
            let addr = proofkin::EndpointAddr::new(owner.identity()?.public());
            let trust = owner.trust()?;
            let spec = workers::WorkerSpec {
                name,
                role,
                providers,
                folders,
                start_with_owner,
                workiq,
            };
            let created = workers::create(&owner, addr, &trust, &spec)?;
            owner.update_trust(|trust| {
                trust.allow(created.entry);
                Ok(())
            })?;
            let worker = &created.worker;
            println!(
                "digital worker '{}' created for '{}' (endpoint id {}); it runs on '{}''s accounts",
                worker.name, owner.name, created.id, owner.name
            );
            let mut works_in = vec!["its data folder".to_owned()];
            works_in.extend(workers::folders(worker));
            println!("works in: {}", works_in.join(", "));
            if worker.config.workiq_from_owner {
                println!("it uses '{}''s Work IQ account", owner.name);
            }
            let providers: Vec<String> = worker
                .config
                .providers
                .iter()
                .map(Provider::to_string)
                .collect();
            if worker.config.start_with_owner {
                println!(
                    "'{}''s agent starts it (running {}) whenever it starts",
                    owner.name,
                    providers.join(", ")
                );
            } else {
                println!(
                    "start it:  proofkin --name {} --providers {} --serve",
                    worker.name,
                    if providers.is_empty() {
                        "copilot".to_owned()
                    } else {
                        providers.join(",")
                    }
                );
            }
            println!(
                "share its ticket with peers:  proofkin peers id --profile {}",
                worker.name
            );
            if owner.is_running() {
                println!(
                    "note: '{}' is running and lets the worker in once restarted; its web UI creates workers without a restart",
                    owner.name
                );
            }
        }
        WorkerCommand::List { owner } => {
            for name in Profile::list()? {
                let profile = Profile::open(&name)?;
                let Some(of) = &profile.config.owner else {
                    continue;
                };
                if owner.as_ref().is_some_and(|o| o != of) {
                    continue;
                }
                println!(
                    "  {name:<16} owner {of:<12} {}{}",
                    profile.config.role.as_deref().unwrap_or(""),
                    if profile.config.start_with_owner {
                        "  [starts with its owner]"
                    } else {
                        ""
                    }
                );
            }
        }
        WorkerCommand::Remove { name } => remove_worker(&name)?,
        WorkerCommand::Memory {
            name,
            context,
            lessons,
            retention_days,
            off,
        } => {
            use proofkin::factory::memory;
            let mut worker = Profile::open(&name)?;
            let mut settings = worker.config.memory.clone();
            let changed = off || context.is_some() || lessons.is_some() || retention_days.is_some();
            if off {
                settings = memory::Memory::default();
            }
            if let Some(context) = context {
                settings.context = context
                    .into_iter()
                    .map(|t| t.trim().to_owned())
                    .filter(|t| !t.is_empty())
                    .collect();
            }
            if let Some(lessons) = lessons {
                settings.lessons = Some(lessons.trim().to_owned()).filter(|t| !t.is_empty());
            }
            if retention_days.is_some() {
                settings.retention_days = retention_days;
            }
            if changed {
                let copied = memory::configure(&mut worker, settings)?;
                if !copied.is_empty() {
                    println!(
                        "copied from '{}''s knowledge, with their marks: {}",
                        worker.config.owner.as_deref().unwrap_or_default(),
                        copied.join(", ")
                    );
                }
            }
            let settings = &worker.config.memory;
            println!("memory of '{name}':");
            println!(
                "  in front of every task: {}",
                if settings.context.is_empty() {
                    "no knowledge".to_owned()
                } else {
                    settings.context.join(", ")
                }
            );
            match &settings.lessons {
                Some(topic) => println!(
                    "  lessons: topic '{topic}', kept {} days",
                    settings
                        .retention_days
                        .unwrap_or(memory::DEFAULT_RETENTION_DAYS)
                ),
                None => println!("  lessons: none"),
            }
            if changed {
                println!("it takes effect when '{name}' next starts");
            }
        }
    }
    Ok(())
}

/// Deletes digital worker `name` (ending a factory agent's deployment on it) and takes it
/// off its owner's allowlist and squads.
fn remove_worker(name: &str) -> Result<()> {
    use proofkin::workers;
    let worker = Profile::open(name)?;
    let Some(owner) = worker.config.owner.clone() else {
        bail!(
            "'{name}' isn't a digital worker; delete a profile with: proofkin profile delete --profile {name}"
        );
    };
    let owner = Profile::open(&owner)?;
    let ended = workers::delete(&owner, name)?;
    let squads = workers::forget(&owner, name)?;
    println!(
        "digital worker '{name}' deleted; it left '{}''s allowlist{}",
        owner.name,
        if squads.is_empty() {
            String::new()
        } else {
            format!(" and squads {}", squads.join(", "))
        }
    );
    if !ended.is_empty() {
        println!("its deployment of factory agent {} ended", ended.join(", "));
    }
    println!("its data folder stays: {}", worker.data_folder().display());
    if owner.is_running() {
        println!(
            "note: '{}' is running; its web UI deletes workers without a restart, otherwise restart it",
            owner.name
        );
    }
    Ok(())
}

fn share_tasks_text(limit: Option<std::num::NonZeroU32>) -> String {
    let tasks = limit.map_or_else(|| "any".to_owned(), |n| n.to_string());
    format!("editing tasks at once: {tasks}")
}

/// Details after the path of a share listing.
fn share_extras(share: &proofkin::shares::Share) -> String {
    let mut extras = String::new();
    if share.name != proofkin::shares::DATA_SHARE {
        extras += "; ";
        extras += &share_tasks_text(share.task_limit);
    }
    if !share.checks.is_empty() {
        extras += &format!(
            "; checks: {}",
            share
                .checks
                .iter()
                .map(|(name, cmd)| format!("{name} ({cmd})"))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    if share.worktrees {
        extras += "; a git worktree per editing task";
    }
    if share.pull_requests {
        extras += if share.pull_request_approval {
            "; takes pull request steps, each once you approve it"
        } else {
            "; takes pull request steps"
        };
        if !share.pull_request_checks.is_empty() {
            extras += &format!(
                "; pull request rounds also run: {}",
                share.pull_request_checks.join(", ")
            );
        }
        if !share.ci_checks.is_empty() {
            extras += &format!(
                "; its pull requests' CI also runs: {}",
                share.ci_checks.join(", ")
            );
        }
        if !share.review_from.is_empty() {
            extras += &format!(
                "; review rounds also act on comments from: {}",
                share.review_from.join(", ")
            );
        }
    }
    if !share.mcp.is_empty() {
        extras += &format!(
            "; MCP servers: {}",
            share.mcp.keys().cloned().collect::<Vec<_>>().join(", ")
        );
    }
    if let Some(plan) = &share.team {
        let steps = proofkin::plan::Plan::parse(plan).map_or(0, |p| p.steps.len());
        extras += &format!(
            "; team plan ({steps} step{}) for team steps",
            if steps == 1 { "" } else { "s" }
        );
    } else if share.team_model {
        extras += if share.team_approval {
            "; team plans written by its model for team steps (you approve each)"
        } else {
            "; team plans written by its model for team steps"
        };
    }
    extras
}

fn automatic_resumes(profile: &Profile, agent: &Agent) -> proofkin::resume::automatic::Retrier {
    let work_agent = agent.clone();
    let runs = profile.runs_dir();
    proofkin::resume::automatic::Retrier::new(
        agent.clone(),
        profile.clone(),
        move |retries, ready| {
            let agent = work_agent.clone();
            let runs = runs.clone();
            tokio::spawn(async move {
                let run = ready.run(&agent, print_step).await;
                println!("Evidence run {}: {}", run.id, run.verdict_line());
                if runs.join(&run.id).join("run.json").is_file() {
                    retries.saved(&run);
                }
            });
            Ok(())
        },
        |line| eprintln!("{line}"),
    )
}

/// Runs the profile's scheduled plans in the background while the agent runs (the
/// web UI runs its own, so their steps show up there).
fn start_schedules(
    profile: &Profile,
    agent: &Agent,
    retries: proofkin::resume::automatic::Retrier,
) -> Result<()> {
    use proofkin::schedule::{Launch, Outcome, Schedule, ScheduleStore, Scheduler};
    let store = ScheduleStore::load(&profile.schedules_path())?;
    if !store.schedules.is_empty() {
        println!(
            "schedules: {}",
            store
                .schedules
                .iter()
                .map(|s| format!(
                    "{} ({}{})",
                    s.name,
                    s.when,
                    if s.enabled { "" } else { ", paused" }
                ))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    let (agent, owner) = (agent.clone(), profile.clone());
    let launch: Launch = Arc::new(move |s: Schedule| {
        let ready = proofkin::plan::start(&agent, &owner, &s.plan)?;
        let agent = agent.clone();
        let retries = retries.clone();
        let runs = owner.runs_dir();
        Ok(Box::pin(async move {
            println!("=== scheduled plan '{}' started ({}) ===", s.name, s.when);
            let run = ready.run(&agent, print_step).await;
            if runs.join(&run.id).join("run.json").is_file() {
                retries.saved(&run);
            }
            println!(
                "=== scheduled plan '{}' finished: {} (runs show {}) ===",
                s.name,
                run.verdict_line(),
                run.id
            );
            Outcome {
                verdict: run.verdict_line(),
                run_id: Some(run.id),
            }
        }))
    });
    let tick = proofkin::profile::env_setting("SCHEDULE_TICK_SECS")
        .and_then(|v| v.parse().ok())
        .unwrap_or(30);
    Scheduler::new(profile.schedules_path(), launch).spawn(Duration::from_secs(tick));
    Ok(())
}

/// Runs the profile's monitors in the background. Incidents are printed and sent to
/// connected peers as chat, so the team sees alerts. Monitors added, removed or
/// changed while the agent runs (in the web UI or with `monitor add`) are followed.
fn start_monitors(
    profile: &Profile,
    agent: &Agent,
    executor: Option<Arc<dyn Executor>>,
) -> Result<()> {
    use proofkin::ops::{IncidentEvent, IncidentKind, MonitorList, MonitorStore, Ops};
    let monitors = MonitorStore::load(&profile.monitors_path())?.monitors;
    if !monitors.is_empty() {
        println!(
            "monitors: {} (incidents try troubleshooting guides, then {})",
            monitors
                .iter()
                .map(|m| format!("{} every {}s", m.name, m.every_secs))
                .collect::<Vec<_>>()
                .join(", "),
            if executor.is_some() {
                "the debugging agent"
            } else {
                "a person (no --providers for a debugging agent)"
            }
        );
    }
    let alerts = agent.clone();
    let name = agent.name().to_owned();
    let notify = move |e: &IncidentEvent| {
        let line = e.text.lines().next().unwrap_or_default();
        println!("! [{}] {:?}: {line}", e.monitor, e.kind);
        if matches!(
            e.kind,
            IncidentKind::Opened
                | IncidentKind::Escalated
                | IncidentKind::Resolved
                | IncidentKind::Learned
        ) {
            // Peers on the allowlist that aren't connected get it when they connect.
            alerts.alert(format!(
                "[{name} alert] {} {}: {line}",
                e.monitor,
                format!("{:?}", e.kind).to_lowercase()
            ));
        }
    };
    let current = agent.clone();
    // The file as it is now; while it can't be read (being written), the last list.
    let path = profile.monitors_path();
    let last = std::sync::Mutex::new(monitors);
    let monitors: MonitorList = Arc::new(move || match MonitorStore::load(&path) {
        Ok(store) => {
            *last.lock().unwrap() = store.monitors.clone();
            store.monitors
        }
        Err(_) => last.lock().unwrap().clone(),
    });
    let ops = Arc::new(Ops {
        agent_name: agent.name().to_owned(),
        monitors,
        reload: Duration::from_secs(5),
        // As they are now: shares changed while the agent runs apply to its monitors.
        shares: Arc::new(move || current.shares()),
        store: profile.ops_store(),
        kb: profile.knowledge(),
        skills: profile.skills(),
        executor,
        notify: Arc::new(notify),
    });
    tokio::spawn(ops.run());
    // Keep learning: refresh the ops summary in the knowledge base every hour (while
    // there are monitors).
    let profile = profile.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(3600)).await;
            let watched = MonitorStore::load(&profile.monitors_path())
                .is_ok_and(|store| !store.monitors.is_empty());
            if watched && let Ok(report) = ops_report(&profile, 168) {
                let _ = profile.knowledge().write(
                    "ops-summary",
                    &report,
                    "ops report of the last 168 hours (refreshed hourly)",
                );
            }
        }
    });
    Ok(())
}

/// The profile's ops report for the last `hours`.
fn ops_report(profile: &Profile, hours: u64) -> Result<String> {
    use proofkin::ops::{MonitorStore, report};
    let monitors = MonitorStore::load(&profile.monitors_path())?.monitors;
    let since_ms = proofkin::runs::unix_now().saturating_sub(hours * 3600) * 1000;
    let audit: Vec<_> = AuditLog::read(&profile.audit_path(), usize::MAX)
        .unwrap_or_default()
        .into_iter()
        .filter(|e| e.ts_ms >= since_ms)
        .collect();
    let runs = proofkin::runs::RunRecord::list(&profile.runs_dir()).unwrap_or_default();
    let mut md = report(
        &profile.name,
        hours,
        &monitors,
        &profile.shares()?,
        &profile.ops_store(),
        &audit,
        &runs,
    );
    let since = chrono::Utc::now() - chrono::Duration::hours(hours as i64);
    if let Some(agents) = proofkin::factory::metrics::ops_section(profile, since)? {
        md += &agents;
    }
    Ok(md)
}

async fn run_kb(command: KbCommand) -> Result<()> {
    match command {
        KbCommand::Import(KbImportCommand::Workiq {
            topic,
            query,
            from,
            replace,
            max_chars,
            max_results,
            profile,
        }) => {
            let profile = Profile::open(&profile.name)?;
            let work = proofkin::workiq::context::ClientWork::for_profile(&profile)?;
            let keep = proofkin::workiq::import::Keep {
                chars: max_chars,
                results: max_results,
            };
            let done = proofkin::workiq::import::import_knowledge_keeping(
                &work,
                &profile.knowledge(),
                &topic,
                &query,
                from.as_deref(),
                replace,
                keep,
            )
            .await?;
            if let Some(note) = done.fallback_note {
                println!("{note}");
            }
            println!(
                "profile '{}': saved topic {} from Work IQ: {} result(s) kept ({}), {} withheld",
                profile.name,
                done.topic,
                done.kept,
                done.labels.join(", "),
                done.withheld
            );
            if done.not_asked > 0 {
                println!(
                    "{} less relevant result(s) left out: you asked for {}",
                    done.not_asked,
                    max_results.unwrap_or_default()
                );
            }
            if let Some(cut) = done.cut {
                println!("{cut}");
            }
        }
        KbCommand::List { profile } => {
            let profile = Profile::open(&profile.name)?;
            let topics = profile.knowledge().list();
            if topics.is_empty() {
                println!(
                    "profile '{}' has no knowledge yet: run the discover playbook, or kb add",
                    profile.name
                );
            }
            for t in topics {
                let kind = match &t.tsg {
                    Some(g) => format!(
                        "TSG ({}, fix: {}{})",
                        g.status,
                        g.fix,
                        g.monitor
                            .as_ref()
                            .map(|m| format!(", monitor {m}"))
                            .unwrap_or_default()
                    ),
                    None if t.cut => format!("{} chars, cut", t.chars),
                    None => format!("{} chars", t.chars),
                };
                println!("  {:<28} {kind}", t.name);
            }
        }
        KbCommand::Show { topic, profile } => {
            print!(
                "{}",
                Profile::open(&profile.name)?.knowledge().read(&topic)?
            )
        }
        KbCommand::Add {
            topic,
            file,
            profile,
        } => {
            let text = if file.as_os_str() == "-" {
                let mut text = String::new();
                std::io::Read::read_to_string(&mut std::io::stdin(), &mut text)?;
                text
            } else {
                std::fs::read_to_string(&file)
                    .with_context(|| format!("reading {}", file.display()))?
            };
            let profile = Profile::open(&profile.name)?;
            profile.knowledge().write(&topic, &text, "added by hand")?;
            println!("profile '{}': saved topic {topic}", profile.name);
        }
        KbCommand::Remove {
            topic,
            lesson,
            profile,
        } => {
            let kb = Profile::open(&profile.name)?.knowledge();
            if let Some(id) = lesson {
                if topic != proofkin::retro::TOPIC {
                    bail!("--lesson is for the plan-lessons topic");
                }
                if !proofkin::retro::remove(&kb, &id)? {
                    bail!("there is no lesson '{id}' in plan-lessons");
                }
            } else if !kb.remove(&topic)? {
                bail!("there is no topic '{topic}'");
            }
        }
        KbCommand::Search { words, profile } => {
            for topic in Profile::open(&profile.name)?
                .knowledge()
                .search(&words.join(" "))
            {
                println!("  {topic}");
            }
        }
        KbCommand::Lesson(command) => run_kb_lesson(command)?,
        KbCommand::Learn { hours, profile } => {
            let profile = Profile::open(&profile.name)?;
            let report = ops_report(&profile, hours)?;
            profile.knowledge().write(
                "ops-summary",
                &report,
                &format!("ops report of the last {hours} hours"),
            )?;
            println!(
                "profile '{}': wrote topic ops-summary ({} chars); analyze it with the learn playbook",
                profile.name,
                report.chars().count()
            );
        }
    }
    Ok(())
}

/// `proofkin kb lesson`: the owner's view of plan-lessons and their say on each lesson.
fn run_kb_lesson(command: KbLessonCommand) -> Result<()> {
    use proofkin::retro::{self, Change, Feedback, Reading};
    let (profile, id, change, done) = match command {
        KbLessonCommand::List { profile } => {
            let profile = Profile::open(&profile.name)?;
            let text = profile.knowledge().read(retro::TOPIC).unwrap_or_default();
            let listed = retro::listed(&text);
            if listed.is_empty() {
                println!(
                    "profile '{}' has no planning lessons yet: add one with kb lesson add",
                    profile.name
                );
            }
            for (lesson, reading) in listed {
                let origin = if lesson.by_owner {
                    format!("added by you, {} UTC", lesson.date)
                } else {
                    format!("run {}, {} UTC", lesson.run, lesson.date)
                };
                let feedback = match lesson.feedback {
                    Some(Feedback::Useful) => ", useful",
                    Some(Feedback::NotUseful) => ", not useful",
                    None => "",
                };
                let pinned = if lesson.pinned { ", pinned" } else { "" };
                let reading = match reading {
                    Reading::Reads => "the drafter reads it",
                    Reading::Pinned => "the drafter reads it first",
                    Reading::NotUseful => "the drafter doesn't read it: not useful",
                    Reading::Contradicted => {
                        "the drafter doesn't read it: contradicted more often than confirmed"
                    }
                    Reading::BeyondLimit => {
                        "the drafter doesn't read it: not among the 20 it reads"
                    }
                };
                println!("{}  {}", lesson.id, lesson.text);
                println!(
                    "    confirmed {}, contradicted {}{feedback}{pinned}; {reading} ({origin})",
                    lesson.confirmed, lesson.contradicted
                );
            }
            return Ok(());
        }
        KbLessonCommand::Add { words, profile } => {
            let profile = Profile::open(&profile.name)?;
            let text = words.join(" ");
            match retro::add(&profile.knowledge(), &text, proofkin::runs::unix_now())? {
                Ok(id) => println!("profile '{}': added lesson {id}", profile.name),
                Err(why) => bail!("{why}"),
            }
            return Ok(());
        }
        KbLessonCommand::Useful { id, profile } => (
            profile,
            id,
            Change::Feedback(Some(Feedback::Useful)),
            "is marked useful",
        ),
        KbLessonCommand::NotUseful { id, profile } => (
            profile,
            id,
            Change::Feedback(Some(Feedback::NotUseful)),
            "is marked not useful: the drafter no longer reads it",
        ),
        KbLessonCommand::Unmark { id, profile } => (
            profile,
            id,
            Change::Feedback(None),
            "is neither useful nor not useful now",
        ),
        KbLessonCommand::Pin { id, profile } => (
            profile,
            id,
            Change::Pinned(true),
            "is pinned: the drafter always reads it",
        ),
        KbLessonCommand::Unpin { id, profile } => {
            (profile, id, Change::Pinned(false), "is no longer pinned")
        }
    };
    let profile = Profile::open(&profile.name)?;
    if !retro::change(&profile.knowledge(), &id, change)? {
        bail!("there is no lesson '{id}' in plan-lessons");
    }
    println!("profile '{}': lesson {id} {done}", profile.name);
    Ok(())
}

/// Signs `profile` in to GitHub with GitHub CLI account `user@host`; returns the
/// verified login.
fn github_login(profile: &mut Profile, user: &str, host: &str) -> Result<String> {
    profile.github_login(user, host)
}

/// Runs a GitHub CLI device flow in the terminal: shows the code, waits for the user to
/// enter it on GitHub (Ctrl-C cancels), and returns how it ended.
async fn device_flow(
    kind: proofkin::gh_auth::Kind,
    host: &str,
    what: &str,
) -> Result<proofkin::gh_auth::Flow> {
    use proofkin::gh_auth::{Flows, GhCli};
    let flows = Flows::new(std::sync::Arc::new(GhCli::new()));
    let flow = flows.start(kind, host, |_| {}).await?;
    println!("Enter the code {} at {} to {what}.", flow.code, flow.url);
    if let (Some(before), Some(login)) = (&flow.active_before, &flow.login)
        && !before.eq_ignore_ascii_case(login)
    {
        println!(
            "The GitHub CLI's active account is {login} until you finish, then {before} again."
        );
    }
    println!("Waiting (Ctrl-C cancels)...");
    let ended = tokio::select! {
        ended = flows.ended() => ended,
        _ = tokio::signal::ctrl_c() => {
            flows.cancel();
            flows.ended().await
        }
    };
    let ended = ended.context("the sign-in ended without a result")?;
    if let Some(note) = &ended.note {
        eprintln!("{note}");
    }
    Ok(ended)
}

/// `none` (any case) as no value.
fn unless_none(value: &str) -> Option<&str> {
    Some(value.trim()).filter(|v| !v.eq_ignore_ascii_case("none"))
}

async fn run_models(command: ModelsCommand) -> Result<()> {
    use proofkin::models::{
        choice, describe as describe_models, describe_offered, set_allowed, set_context,
        set_contexts, set_default, set_effort, set_efforts, unlisted_windows,
    };
    let apply_note = |profile: &Profile| {
        if profile.is_running() {
            println!(
                "(its agent is running: it applies them within seconds, and tells connected peers)"
            );
        }
    };
    match command {
        ModelsCommand::List { profile } => {
            let profile = Profile::open(&profile.name)?;
            let accounts = profile.account_profile()?;
            let models = profile.models();
            let inherited = profile.inherited_models();
            let mut any = false;
            for provider in [Provider::Copilot, Provider::Claude, Provider::Codex] {
                if !accounts.is_configured(provider) {
                    continue;
                }
                any = true;
                let set = choice(&models, provider);
                println!(
                    "{provider}: {}{}",
                    describe_models(&set),
                    if inherited.contains(&provider) {
                        format!(" (its owner {}'s settings)", accounts.name)
                    } else {
                        String::new()
                    }
                );
                if provider != Provider::Copilot {
                    println!(
                        "  (its SDK takes any model name it knows, and the efforts {}; there is no list to show)",
                        if provider == Provider::Claude {
                            "low to max (minimal is low)"
                        } else {
                            "minimal to max"
                        }
                    );
                    if let Some(windows) = unlisted_windows(provider) {
                        println!("  ({windows})");
                    }
                    continue;
                }
                let offered =
                    proofkin::llm::CopilotBackend::list_models_with(profile.copilot_credentials()?)
                        .await?;
                let width = offered.iter().map(|m| m.id.len()).max().unwrap_or(0);
                for m in &offered {
                    let mut marks = Vec::new();
                    if set
                        .default
                        .as_deref()
                        .is_some_and(|d| d.eq_ignore_ascii_case(&m.id))
                    {
                        marks.push("default");
                    }
                    if !set.allowed.is_empty() {
                        marks.push(if set.allows(&m.id) {
                            "allowed"
                        } else {
                            "not allowed"
                        });
                    }
                    println!(
                        "  {:width$}  {}{}",
                        m.id,
                        describe_offered(m),
                        if marks.is_empty() {
                            String::new()
                        } else {
                            format!("  [{}]", marks.join(", "))
                        }
                    );
                }
                for missing in set
                    .allowed
                    .iter()
                    .chain(&set.default)
                    .filter(|a| !offered.iter().any(|m| m.id.eq_ignore_ascii_case(a)))
                {
                    println!("  {missing}: set here, but not offered to this Copilot account");
                }
            }
            if !any {
                println!(
                    "profile '{}' isn't signed in to a provider: proofkin auth login <provider> --profile {}",
                    profile.name, profile.name
                );
            }
        }
        ModelsCommand::Default {
            provider,
            model,
            effort,
            context,
            profile,
        } => {
            let mut profile = Profile::open(&profile.name)?;
            set_default(&mut profile.config.models, provider, unless_none(&model))?;
            if let Some(effort) = &effort {
                set_effort(&mut profile.config.models, provider, unless_none(effort))?;
            }
            if let Some(context) = &context {
                set_context(&mut profile.config.models, provider, unless_none(context))?;
            }
            profile.save()?;
            println!(
                "profile '{}': {provider}: {}",
                profile.name,
                describe_models(&choice(&profile.config.models, provider))
            );
            apply_note(&profile);
        }
        ModelsCommand::Effort {
            provider,
            effort,
            profile,
        } => {
            let mut profile = Profile::open(&profile.name)?;
            set_effort(&mut profile.config.models, provider, unless_none(&effort))?;
            profile.save()?;
            println!(
                "profile '{}': {provider}: {}",
                profile.name,
                describe_models(&choice(&profile.config.models, provider))
            );
            apply_note(&profile);
        }
        ModelsCommand::Allow {
            provider,
            models,
            efforts,
            contexts,
            profile,
        } => {
            let mut profile = Profile::open(&profile.name)?;
            let any =
                |list: &[String]| list.len() == 1 && list[0].trim().eq_ignore_ascii_case("any");
            if !models.is_empty() {
                let list = if any(&models) { Vec::new() } else { models };
                set_allowed(&mut profile.config.models, provider, &list)?;
            }
            if let Some(efforts) = efforts {
                let list = if any(&efforts) { Vec::new() } else { efforts };
                set_efforts(&mut profile.config.models, provider, &list)?;
            }
            if let Some(contexts) = contexts {
                let list = if any(&contexts) { Vec::new() } else { contexts };
                set_contexts(&mut profile.config.models, provider, &list)?;
            }
            profile.save()?;
            println!(
                "profile '{}': {provider}: {}",
                profile.name,
                describe_models(&choice(&profile.config.models, provider))
            );
            apply_note(&profile);
        }
    }
    Ok(())
}

async fn run_github(command: GithubCommand) -> Result<()> {
    use proofkin::gh_auth::{Kind, State, check_scopes};
    match command {
        GithubCommand::Login {
            gh_user: Some(gh_user),
            host,
            profile,
            ..
        } => {
            let mut profile = Profile::open(&profile.name)?;
            let login = github_login(&mut profile, &gh_user, &host)?;
            println!(
                "profile '{}': GitHub repositories as {login}@{host}",
                profile.name
            );
        }
        GithubCommand::Login {
            scopes,
            host,
            profile,
            ..
        } => {
            let mut profile = Profile::open(&profile.name)?;
            if profile.config.owner.is_some() {
                bail!("digital workers use their owner's GitHub account");
            }
            // `--scope ""`: only the GitHub CLI's own scopes.
            let scopes: Vec<String> = scopes.into_iter().filter(|s| !s.is_empty()).collect();
            check_scopes(&scopes)?;
            let ended = device_flow(Kind::SignIn { scopes }, &host, "sign in to GitHub").await?;
            match ended.state {
                State::Done { login } => {
                    let login = github_login(&mut profile, &login, &host)?;
                    println!(
                        "profile '{}': GitHub repositories as {login}@{host}",
                        profile.name
                    );
                }
                State::Failed { reason } => bail!("the sign-in failed: {reason}"),
                State::Cancelled | State::Waiting => bail!("the sign-in was cancelled"),
            }
        }
        GithubCommand::Grant { scopes, profile } => {
            let profile = Profile::open(&profile.name)?;
            if profile.config.owner.is_some() {
                bail!(
                    "a digital worker uses its owner's GitHub account: grant the scope to the owner's profile"
                );
            }
            let Some(proofkin::profile::GithubAuth::Gh { user, host }) =
                profile.config.github.clone()
            else {
                bail!(
                    "profile '{}' isn't signed in to GitHub; run: proofkin github login --gh-user <login> --profile {}",
                    profile.name,
                    profile.name
                );
            };
            check_scopes(&scopes)?;
            let what = format!("approve the {} scope for {user}", scopes.join(", "));
            let ended = device_flow(
                Kind::Grant {
                    login: user,
                    scopes: scopes.clone(),
                },
                &host,
                &what,
            )
            .await?;
            match ended.state {
                State::Done { login } => {
                    println!("{login}'s token now has the {} scope", scopes.join(", "))
                }
                State::Failed { reason } => bail!("the grant failed: {reason}"),
                State::Cancelled | State::Waiting => bail!("the grant was cancelled"),
            }
        }
        GithubCommand::Status { profile } => {
            let profile = Profile::open(&profile.name)?;
            match profile.github() {
                Ok(c) => println!(
                    "profile '{}': GitHub as {}@{}",
                    profile.name, c.user, c.host
                ),
                Err(e) => println!("{e:#}"),
            }
            println!("GitHub CLI accounts on this machine:");
            for a in proofkin::github::gh_accounts() {
                println!(
                    "  {}@{}{} (scopes: {})",
                    a.login,
                    a.host,
                    if a.active { ", active" } else { "" },
                    a.scopes.join(", ")
                );
            }
        }
        GithubCommand::CopilotReview { setting, profile } => {
            let profile = Profile::open(&profile.name)?;
            profile.set_copilot_review(setting == "on")?;
            println!(
                "profile '{}': automatic Copilot pull request review is {setting}",
                profile.name
            );
        }
        GithubCommand::SigningKey { add, profile } => {
            use proofkin::account_proof::{Registered, register_signing_key, sshsig};
            let profile = Profile::open(&profile.name)?;
            if profile.config.owner.is_some() {
                bail!(
                    "a digital worker proves its owner's GitHub account: run this with the owner's profile"
                );
            }
            let Some(proofkin::profile::GithubAuth::Gh { user, host }) =
                profile.config.github.clone()
            else {
                bail!(
                    "profile '{}' isn't signed in to GitHub; run: proofkin github login --gh-user <login> --profile {}",
                    profile.name,
                    profile.name
                );
            };
            let key = profile.account_signing_key()?;
            let title = format!("proofkin {}", profile.name);
            println!("{}", sshsig::public_key_line(&key, &title));
            if add {
                match register_signing_key(&profile, &key, &title).await? {
                    Registered::Added => println!(
                        "Registered to {user}@{host} as a signing key: peers can check that this profile's agent signs in as {user}."
                    ),
                    Registered::Already => {
                        println!(
                            "GitHub already has this key; peers check it against {user}@{host}."
                        )
                    }
                }
            } else {
                println!(
                    "Register it to {user}@{host} as a signing key (key type: Signing Key) at https://{host}/settings/ssh/new, or run this again with --add. Peers then check that this profile's agent signs in as {user}."
                );
            }
        }
        GithubCommand::Logout { profile } => {
            let mut profile = Profile::open(&profile.name)?;
            profile.config.github = None;
            profile.save()?;
        }
    }
    Ok(())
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

/// Shared folder `name` of `profile`, for its checks.
fn shared_folder(profile: &Profile, name: &str) -> Result<proofkin::shares::Share> {
    profile
        .shares()?
        .get(name)
        .cloned()
        .ok_or_else(|| anyhow!("profile '{}' shares no folder named '{name}'", profile.name))
}

/// After a folder is shared without `--detect`: the checks its files propose, if any, and how
/// to add them.
fn hint_detected_checks(profile: &Profile, name: &str) -> Result<()> {
    let share = shared_folder(profile, name)?;
    let proposals =
        proofkin::check_detect::new_to(&share.checks, proofkin::check_detect::detect(&share.path));
    if !proposals.is_empty() {
        let names: Vec<&str> = proposals.iter().map(|p| p.name.as_str()).collect();
        println!(
            "its files propose the checks {}: see them and pick which to keep with \
             proofkin share checks {name} --detect --try --profile {}",
            names.join(", "),
            profile.name
        );
    }
    Ok(())
}

/// What Try checks did, a line for each check, with the end of a failing one's output.
fn print_tried(tried: &proofkin::check_detect::Tried) {
    println!("tried on {}:", tried.on);
    for r in &tried.results {
        let result = if r.passed { "passed" } else { "FAILED" };
        println!("  {result} {}: {} ({})", r.name, r.outcome(), r.command);
        if !r.passed {
            let lines: Vec<&str> = r.output.lines().collect();
            for line in &lines[lines.len().saturating_sub(8)..] {
                println!("      {line}");
            }
        }
    }
}

/// Proposes checks for shared folder `name` from its files (#1152) and adds those its owner
/// keeps: each printed with where it came from, then asked about on the terminal, to keep,
/// edit or drop (`yes` keeps them all; without a terminal, it only prints them). With
/// `try_them`, the kept ones run once on the default branch first, and each that fails is
/// left out unless the owner keeps it anyway (never with `yes`).
async fn add_detected_checks(
    profile: &Profile,
    name: &str,
    try_them: bool,
    yes: bool,
) -> Result<()> {
    use proofkin::check_detect::{detect, kept_after_try, new_to, try_checks};
    let share = shared_folder(profile, name)?;
    let proposals = new_to(&share.checks, detect(&share.path));
    if proposals.is_empty() {
        println!("'{name}': its files propose no checks it doesn't have");
        return Ok(());
    }
    println!("'{name}': its files propose these checks:");
    for p in &proposals {
        println!("  {}: {}\n      from {}", p.name, p.command, p.source);
    }
    if !yes && !std::io::stdin().is_terminal() {
        println!(
            "No checks were added: there is no terminal to ask on; add --yes to keep them all"
        );
        return Ok(());
    }
    let mut accepted = std::collections::BTreeMap::new();
    for p in proposals {
        let answer = if yes {
            "y".to_owned()
        } else {
            answer_to(&format!("keep {}: {}? [y/N, e to edit]", p.name, p.command))?
        };
        match answer.to_ascii_lowercase().as_str() {
            "y" | "yes" => {
                accepted.insert(p.name, p.command);
            }
            "e" | "edit" => {
                let command = answer_to(&format!("command for {} [{}]:", p.name, p.command))?;
                let command = if command.is_empty() {
                    p.command
                } else {
                    command
                };
                accepted.insert(p.name, command);
            }
            _ => {}
        }
    }
    if try_them && !accepted.is_empty() {
        let root = profile.worktrees_dir().join(name);
        let timeout = proofkin::evidence::CHECK_TIMEOUT;
        let tried = try_checks(&share.path, &root, &accepted, timeout).await?;
        print_tried(&tried);
        let mut keep_failing = Vec::new();
        for r in tried.results.iter().filter(|r| !r.passed) {
            let question = format!("{} failed on the default branch. Keep it anyway?", r.name);
            if !yes && confirmed(false, &question)? {
                keep_failing.push(r.name.clone());
            }
        }
        let (kept, left_out) = kept_after_try(&accepted, &tried.results, &keep_failing);
        if !left_out.is_empty() {
            println!(
                "left out, as it failed on the default branch: {} (fix it, or keep it anyway \
                 with proofkin share checks {name} --detect)",
                left_out.join(", ")
            );
        }
        accepted = kept;
    }
    if accepted.is_empty() {
        println!("'{name}': no checks were added");
        return Ok(());
    }
    let added: Vec<String> = accepted.keys().cloned().collect();
    let (checks, _) = profile.update_shares(|shares| {
        let mut checks = shares
            .get(name)
            .map(|s| s.checks.clone())
            .unwrap_or_default();
        checks.extend(accepted);
        shares.set_checks(name, checks)?;
        Ok(shares
            .get(name)
            .map(|s| s.checks.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default())
    })?;
    println!(
        "profile '{}': '{name}' adds the checks {}; its checks: {}",
        profile.name,
        added.join(", "),
        checks.join(", ")
    );
    Ok(())
}

/// Try checks for a shared folder's own checks: runs each once on the default branch and
/// says how each did, changing nothing. Fails if one of them did.
async fn try_folder_checks(profile: &Profile, name: &str) -> Result<()> {
    let share = shared_folder(profile, name)?;
    if share.checks.is_empty() {
        bail!(
            "'{name}' has no checks to try; propose some from its files with: proofkin share \
             checks {name} --detect"
        );
    }
    let root = profile.worktrees_dir().join(name);
    let tried = proofkin::check_detect::try_checks(
        &share.path,
        &root,
        &share.checks,
        proofkin::evidence::CHECK_TIMEOUT,
    )
    .await?;
    print_tried(&tried);
    let failed: Vec<&str> = tried
        .results
        .iter()
        .filter(|r| !r.passed)
        .map(|r| r.name.as_str())
        .collect();
    if !failed.is_empty() {
        bail!(
            "'{name}': {} failed on the default branch, so a plan step that runs it fails too",
            failed.join(", ")
        );
    }
    Ok(())
}

async fn run_repo(command: RepoCommand) -> Result<()> {
    use proofkin::github::{RepoStore, link, task_branches, unlink};
    match command {
        RepoCommand::Link {
            repo,
            name,
            access,
            checks,
            detect_checks,
            try_checks,
            yes,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let checks = proofkin::shares::parse_checks(&checks)?;
            let (repo, _) = link(&profile, &repo, name.as_deref(), access, checks).await?;
            println!(
                "profile '{}': linked {} ({}) as folder '{}' at {} (at most {access}, a worktree per task)",
                profile.name,
                repo.slug,
                repo.branch,
                repo.name,
                repo.path.display()
            );
            if detect_checks {
                add_detected_checks(&profile, &repo.name, try_checks, yes).await?;
            } else {
                hint_detected_checks(&profile, &repo.name)?;
            }
            println!(
                "grant it to a peer: proofkin peers allow <peer> --profile {} --delegate --access {access} --share data,{}",
                profile.name, repo.name
            );
        }
        RepoCommand::List { profile } => {
            for r in RepoStore::load(&Profile::open(&profile.name)?.repos_path())?.repos {
                println!(
                    "  {:<14} {}/{} ({})  {}",
                    r.name,
                    r.host,
                    r.slug,
                    r.branch,
                    r.path.display()
                );
            }
        }
        RepoCommand::Create {
            name,
            private: _,
            public,
            owner,
            starter,
            license,
            spec,
            folder,
            access,
            worker,
            yes,
            profile,
        } => {
            use proofkin::repo_new::{self, NewRepo};
            let me = Profile::open(&profile.name)?;
            let new = NewRepo {
                name,
                owner,
                private: !public,
                starter,
                license,
                spec,
                folder,
            };
            let target = match &worker {
                Some(worker) => proofkin::workers::worker_of(&me, worker)?,
                None => me.clone(),
            };
            let planned = repo_new::plan(&target, &new).await?;
            println!("{}", planned.summary);
            println!("  first commit: {}", planned.files.join(", "));
            for (check, command) in &planned.checks {
                println!("  check {check}: {command}");
            }
            if !confirmed(yes, "Create it?")? {
                println!("Nothing was created.");
                return Ok(());
            }
            let (made, on) = match &worker {
                Some(worker) => {
                    let owner_id = me.identity()?.public();
                    let (_, made) =
                        repo_new::create_for_worker(&me, owner_id, worker, &new).await?;
                    (made, worker.clone())
                }
                None => (
                    repo_new::create(&me, &new, access, None).await?,
                    format!("profile '{}'", me.name),
                ),
            };
            println!("{}", repo_new::made_text(&made, &on));
            println!("  clone: {} ({})", made.path.display(), made.branch);
            match &worker {
                Some(worker) => println!(
                    "next: restart {worker} if it runs, then start a flow on it: proofkin idea \
                     new --peer {worker} --folder {} --problem \"...\" --profile {}",
                    made.folder, me.name
                ),
                None => println!(
                    "next: open Develop in the web UI on folder {}, or grant it to a peer: \
                     proofkin peers allow <peer> --profile {} --delegate --access {access} \
                     --share data,{}",
                    made.folder, me.name, made.folder
                ),
            }
        }
        RepoCommand::Sync { name, profile } => {
            let profile = Profile::open(&profile.name)?;
            let repo = RepoStore::load(&profile.repos_path())?.get(&name)?.clone();
            let head = profile.github()?.sync(&repo).await?;
            println!("{name}: {} at {head}", repo.branch);
        }
        RepoCommand::Branches { name, profile } => {
            let profile = Profile::open(&profile.name)?;
            let repo = RepoStore::load(&profile.repos_path())?.get(&name)?.clone();
            for b in task_branches(&repo).await? {
                println!(
                    "  {:<36} {}  {}",
                    b.name,
                    proofkin::runs::utc(b.unix),
                    b.subject
                );
            }
        }
        RepoCommand::Pr {
            name,
            branch,
            title,
            mut body,
            no_proof,
            no_close,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let repo = RepoStore::load(&profile.repos_path())?.get(&name)?.clone();
            let creds = profile.github()?;
            let found = task_branches(&repo)
                .await?
                .into_iter()
                .find(|b| b.name == branch);
            let title = match title {
                Some(t) => t,
                None => found.as_ref().map(|b| b.subject.clone()).with_context(|| {
                    format!("{name} has no branch {branch} (see repo branches)")
                })?,
            };
            if !no_close && let Some(b) = &found {
                let closes = proofkin::tracker::closing_lines(&b.issues, &repo.slug);
                if !closes.is_empty() {
                    println!("closes: {}", b.issues.join(", "));
                    body = format!("{closes}\n{body}");
                }
            }
            creds.push(&repo, &branch).await?;
            if !no_proof {
                match creds.pr_proof(&repo, &branch, &profile).await {
                    Ok(Some(proof)) => {
                        println!("with its proof: {}", proof.summary);
                        body += &proof.markdown;
                    }
                    Ok(None) => println!("without proof: its commit has no signed record"),
                    Err(e) => println!("without proof: {e:#}"),
                }
            }
            println!("{}", creds.create_pr(&repo, &branch, &title, &body).await?);
        }
        RepoCommand::AddCi { name, yes, profile } => {
            use proofkin::add_ci;
            let profile = Profile::open(&profile.name)?;
            let Some(offer) = add_ci::offer_for(&profile, &name)? else {
                println!(
                    "'{name}' has a CI workflow already: the boss merges a pull request there \
                     once CI has run on its head"
                );
                return Ok(());
            };
            println!("{}", offer.summary(&name));
            println!("{}:\n{}", offer.path, offer.workflow);
            if !confirmed(yes, "Open the pull request?")? {
                println!("Nothing was pushed.");
                return Ok(());
            }
            let (_, url) = add_ci::open_pull_request(&profile, &name).await?;
            println!("opened: {url}");
        }
        RepoCommand::Unlink {
            name,
            delete,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            unlink(&profile, &name, delete)?;
            println!("profile '{}': unlinked {name}", profile.name);
        }
    }
    Ok(())
}

fn print_tracker(info: &proofkin::tracker::TrackerInfo, waiting: &[proofkin::tracker::WaitingRun]) {
    println!(
        "issues: {} ({}{}), as {}",
        info.repo,
        info.repo_url,
        match info.visibility.as_deref() {
            Some("public") => ", public: anyone can read them",
            Some("internal") => ", internal: everyone in its enterprise can read them",
            Some("private") => ", private",
            _ => "",
        },
        info.login
    );
    match (&info.board, &info.board_problem) {
        (Some(b), _) => println!(
            "board: {} ({}), status {}{}",
            b.title,
            b.url,
            if b.statuses.is_empty() {
                "field missing".to_owned()
            } else {
                b.statuses.join(" / ")
            },
            if b.agent_field {
                ", Agent field"
            } else {
                ", no Agent field"
            }
        ),
        (None, Some(problem)) => println!("board: not updated: {problem}"),
        (None, None) => println!("board: none (add one with --project)"),
    }
    println!(
        "plan records: {}",
        if info.hide_plan_details {
            "table and statuses only (instructions and plan text kept off GitHub)"
        } else {
            "table, statuses, instructions and plan text"
        }
    );
    print_waiting(waiting);
}

/// The run issues left open and what each waits for.
fn print_waiting(waiting: &[proofkin::tracker::WaitingRun]) {
    print_waiting_in(waiting, "");
}

fn print_waiting_in(waiting: &[proofkin::tracker::WaitingRun], repo: &str) {
    if waiting.is_empty() {
        return;
    }
    println!("run issues left open until their sub-issues close:");
    for run in waiting {
        let closed = run.sub_issues.iter().filter(|s| !s.open).count();
        println!(
            "  {repo}#{} {}: {closed} of {} sub-issues closed",
            run.number,
            run.title,
            run.sub_issues.len()
        );
        for sub in run.sub_issues.iter().filter(|s| s.open) {
            let prs: Vec<String> = sub.pull_requests.iter().map(|n| format!("#{n}")).collect();
            println!(
                "    #{} {}: {}",
                sub.number,
                sub.title,
                if prs.is_empty() {
                    "no pull request yet".to_owned()
                } else {
                    format!("pull request {}", prs.join(", "))
                }
            );
        }
    }
}

async fn run_tracker(command: TrackerCommand) -> Result<()> {
    use proofkin::tracker::{self, Slot};
    match command {
        TrackerCommand::Link {
            repo,
            project,
            plan_details,
            tracker,
        } => {
            let (profile, slot) = tracker.open()?;
            let tracker = tracker::link(
                &profile,
                slot,
                &repo,
                project.as_deref(),
                plan_details.map(|switch| switch == Switch::On),
            )
            .await?;
            println!(
                "profile '{}' tracks its {} on GitHub",
                profile.name,
                if slot == Slot::Tasks {
                    "task plans"
                } else {
                    "plan runs"
                }
            );
            let waiting = tracker.waiting().await?;
            print_tracker(&tracker.info(), &waiting);
        }
        TrackerCommand::Status { tracker } => {
            let (profile, slot) = tracker.open()?;
            match tracker::open(&profile, slot).await? {
                Some(tracker) => {
                    let waiting = tracker.waiting().await?;
                    print_tracker(&tracker.info(), &waiting);
                }
                None => println!(
                    "profile '{}' has no {}; link one with: proofkin tracker link <owner/repo> --project <url>{} --profile {}",
                    profile.name,
                    slot.label(),
                    if slot == Slot::Tasks {
                        " --for tasks"
                    } else {
                        ""
                    },
                    profile.name
                ),
            }
            if slot == Slot::Main {
                for repo in tracker::waiting_other(&profile).await? {
                    if let Some(err) = repo.error {
                        eprintln!("reading open runs in {}: {err}", repo.repo);
                    }
                    print_waiting_in(&repo.runs.waiting, &repo.repo);
                }
            }
        }
        TrackerCommand::Items { tracker } => {
            let (profile, slot) = tracker.open()?;
            let tracker = tracker::open(&profile, slot)
                .await?
                .with_context(|| format!("profile '{}' has no {}", profile.name, slot.label()))?;
            if let Some(problem) = &tracker.board_problem {
                println!("(the repository's open issues: the board isn't used: {problem})");
            }
            let found = tracker.items().await?;
            for note in &found.notes {
                println!("({note})");
            }
            for item in found.items {
                let number = item
                    .number
                    .map(|n| format!("{}#{n}", item.repo.as_deref().unwrap_or_default()))
                    .unwrap_or_else(|| "draft".into());
                let mut extra = Vec::new();
                if let Some((done, all)) = item.sub_issues {
                    extra.push(format!("{done}/{all} sub-issues"));
                }
                if let Some(parent) = item.parent {
                    extra.push(format!("part of #{parent}"));
                }
                if !item.needs.is_empty() {
                    let needs: Vec<String> = item
                        .needs
                        .iter()
                        .map(|n| format!("{}#{}", n.repo.as_deref().unwrap_or_default(), n.number))
                        .collect();
                    extra.push(format!("needs {}", needs.join(", ")));
                }
                if let Some(agent) = &item.agent {
                    extra.push(format!("agent {agent}"));
                }
                if !item.assignees.is_empty() {
                    extra.push(format!("assigned to {}", item.assignees.join(", ")));
                }
                if !item.pull_requests.is_empty() {
                    let prs: Vec<String> =
                        item.pull_requests.iter().map(|n| format!("#{n}")).collect();
                    extra.push(format!("closed by {}", prs.join(", ")));
                }
                if !item.open {
                    extra.push("closed".into());
                }
                println!(
                    "  {:<8} {:<14} {}{}",
                    number,
                    item.status.as_deref().unwrap_or("-"),
                    item.title,
                    if extra.is_empty() {
                        String::new()
                    } else {
                        format!("  ({})", extra.join("; "))
                    }
                );
            }
        }
        TrackerCommand::Add {
            numbers,
            open,
            closed,
            tracker,
        } => {
            let (profile, slot) = tracker.open()?;
            let numbers = numbers
                .iter()
                .map(|n| {
                    proofkin::plan::issue_number(n)
                        .with_context(|| format!("{n:?} is not an issue or pull request number"))
                })
                .collect::<Result<Vec<u64>>>()?;
            if numbers.is_empty() && !open && !closed {
                bail!("say which to put on the board: numbers, --open or --closed");
            }
            let tracker = tracker::open(&profile, slot)
                .await?
                .with_context(|| format!("profile '{}' has no {}", profile.name, slot.label()))?;
            let result = tracker
                .add_to_board(&proofkin::tracker::AddItems {
                    numbers,
                    open,
                    closed,
                })
                .await?;
            for a in &result.added {
                println!(
                    "  #{:<6} {:<13} {:<14} {}{}",
                    a.number,
                    a.kind.replace('_', " "),
                    a.status.as_deref().unwrap_or("-"),
                    a.title,
                    if a.already {
                        "  (on the board already)"
                    } else {
                        ""
                    }
                );
            }
            let new = result.added.iter().filter(|a| !a.already).count();
            println!(
                "{new} put on the board, {} on it already",
                result.added.len() - new
            );
            for problem in &result.problems {
                println!("problem: {problem}");
            }
        }
        TrackerCommand::Sync { profile } => {
            let profile = Profile::open(&profile.name)?;
            let synced = tracker::sync(&profile).await?;
            print_synced(&synced.main);
            if let Some(tasks) = &synced.tasks {
                println!("tasks tracker:");
                print_synced(tasks);
            }
            for repo in synced.other {
                for number in repo.runs.closed {
                    println!(
                        "closed run issue {}#{number}: all its sub-issues are closed",
                        repo.repo
                    );
                }
                if let Some(err) = repo.error {
                    eprintln!("checking open runs in {}: {err}", repo.repo);
                }
                print_waiting_in(&repo.runs.waiting, &repo.repo);
            }
        }
        TrackerCommand::Unlink { tracker } => {
            let (profile, slot) = tracker.open()?;
            if tracker::unlink(&profile, slot)? {
                println!(
                    "profile '{}' unlinked its {} (its issues stay on GitHub)",
                    profile.name,
                    slot.label()
                );
            } else {
                println!("profile '{}' has no {}", profile.name, slot.label());
            }
        }
    }
    Ok(())
}

async fn run_release(command: ReleaseCommand) -> Result<()> {
    match command {
        ReleaseCommand::Notes {
            repo,
            since,
            json,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let notes =
                proofkin::release_notes::for_profile(&profile, repo.as_deref(), since.as_deref())
                    .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&notes)?);
            } else {
                print!("{}", notes.markdown());
            }
        }
        ReleaseCommand::Publish {
            version,
            notes,
            repo,
            sha,
            wait,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let request = proofkin::release_publish::Publish {
                version,
                notes: read_input(&notes)?,
                sha,
                wait: std::time::Duration::from_secs(wait.saturating_mul(60)),
                poll: proofkin::release_publish::POLL,
            };
            let published = proofkin::release_publish::for_profile(
                &profile,
                repo.as_deref(),
                &request,
                &mut |line| eprintln!("{line}"),
            )
            .await?;
            println!(
                "published {} ({} at commit {}): {}",
                published.title, published.repo, published.commit, published.url
            );
        }
    }
    Ok(())
}

fn print_synced(synced: &proofkin::tracker::Synced) {
    if synced.closed.is_empty() {
        println!("no run issue to close");
    }
    for num in &synced.closed {
        println!("closed run issue #{num}: all its sub-issues are closed");
    }
    print_waiting(&synced.waiting);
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

/// The built-in checks `part` names: a check (full or short name), a group or all.
fn spec_checks(part: &str, dir: &std::path::Path) -> Result<Vec<&'static str>> {
    use proofkin::spec::{BUILT_IN_CHECKS, CHANGED, DEPS};
    let read_only = || {
        BUILT_IN_CHECKS
            .iter()
            .copied()
            .filter(|n| *n != DEPS && *n != CHANGED)
    };
    let group = |prefix: &str| -> Vec<&'static str> {
        read_only().filter(|n| n.starts_with(prefix)).collect()
    };
    Ok(match part {
        "all" => {
            let mut names = group("spec:");
            for (folder, prefix) in [
                ("design", "design:"),
                ("review", "review:"),
                ("ready", "ready:"),
            ] {
                if dir.join(folder).is_dir() {
                    names.extend(group(prefix));
                } else {
                    println!("{folder}/: not started (proofkin design init writes a starter)");
                }
            }
            // A rehearsal is optional: the rehearse playbook writes it.
            if !dir.join("review").join("rehearsal.md").exists() {
                names.retain(|n| *n != "review:rehearsal");
            }
            // So is a model's review of the documents: the review-docs playbook writes it.
            if !dir.join(proofkin::docs_review::REVIEW).exists() {
                names.retain(|n| *n != proofkin::docs_review::CHECK);
            }
            // An agent kept as code, with its report once it was evaluated.
            if dir.join("agent").is_dir() {
                names.extend(group("agent:"));
                let reported = std::fs::read_dir(dir.join("agent").join("reports"))
                    .map(|mut e| {
                        e.any(|f| {
                            f.is_ok_and(|f| f.file_name().to_string_lossy().ends_with(".json"))
                        })
                    })
                    .unwrap_or(false);
                if !reported {
                    names.retain(|n| *n != "agent:report");
                }
            }
            names
        }
        "design" | "review" | "agent" | "ready" => group(&format!("{part}:")),
        name if read_only().any(|n| n == name) => {
            vec![read_only().find(|n| *n == name).expect("listed")]
        }
        DEPS => bail!("deps updates Cargo.lock in a plan step: add `deps` to `verify=`"),
        CHANGED => bail!(
            "changed runs the tests a plan step's change adds or edits: add `changed` to `verify=`"
        ),
        short => {
            let found: Vec<&'static str> = read_only()
                .filter(|n| n.split_once(':').is_some_and(|(_, s)| s == short))
                .collect();
            if found.len() != 1 {
                bail!(
                    "there is no check '{short}' (checks: {}; groups: spec, design, review, agent, ready, all)",
                    read_only().collect::<Vec<_>>().join(", ")
                );
            }
            found
        }
    })
}

/// Turns connecting other agents on (or off), and says how to set up clients.
fn run_connect(profile: &str, new: bool, off: bool) -> Result<()> {
    let profile = Profile::open(profile)?;
    if off {
        profile.delete_integration_token()?;
        println!(
            "profile '{}': other agents can no longer connect (their token stopped working).",
            profile.name
        );
        return Ok(());
    }
    let token = match profile.integration_token()? {
        Some(token) if !new => token,
        _ => profile.new_integration_token()?,
    };
    // The running agent's web UI port, if it has one.
    let port = profile
        .is_running()
        .then(|| std::fs::read_to_string(profile.ui_port_path()).ok())
        .flatten()
        .and_then(|p| p.trim().parse::<u16>().ok());
    let base = match port {
        Some(port) => format!("http://127.0.0.1:{port}"),
        None => "http://127.0.0.1:<port>".to_owned(),
    };
    let mcp = format!("{base}/mcp");
    let vscode = serde_json::json!({
        "inputs": [{ "type": "promptString", "id": "proofkin-token", "description": "Proofkin integration token", "password": true }],
        "servers": { "proofkin": { "type": "http", "url": mcp, "headers": { "Authorization": "Bearer ${input:proofkin-token}" } } },
    });
    println!(
        "profile '{}': other agents can connect (MCP and A2A) with this token:\n  {token}\n\
         MCP server:  {mcp}\n\
         A2A agent:   {base}/.well-known/agent-card.json\n\
         Set up a client:\n  \
         VS Code    add to .vscode/mcp.json (VS Code asks for the token):\n             {vscode}\n  \
         Claude     claude mcp add --transport http proofkin {mcp} --header \"Authorization: Bearer {token}\"\n  \
         A2A        the agent card above, with headers Authorization: Bearer <token> and A2A-Version: 1.0\n\
         They run tasks and plans on this profile's peers, never on this computer.",
        profile.name
    );
    if port.is_none() {
        println!(
            "The agent serves them with its web UI: start it with --ui --ui-port 7420 (any fixed port), then use that port above."
        );
    }
    println!(
        "Turn it off: proofkin connect --off --profile {}",
        profile.name
    );
    Ok(())
}

/// `proofkin idea ...` (#1047): asks the profile's running web UI, which runs the flows.
async fn run_idea_command(command: IdeaCommand) -> Result<()> {
    use reqwest::Method;
    let path_of = |id: &str, action: &str| -> Result<String> {
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            bail!("a flow is named idea-N, as `proofkin idea list` shows");
        }
        Ok(format!("/api/ideas/{id}{action}"))
    };
    let (profile, method, path, body) = match command {
        IdeaCommand::New {
            problem,
            users,
            constraints,
            peer,
            folder,
            new_repo,
            starter,
            public,
            owner,
            license,
            spec,
            yes,
            reviewers,
            test,
            lint,
            profile,
        } => {
            let starter = starter.unwrap_or_default();
            if let Some(name) = &new_repo {
                // Nothing is made before the owner confirms what would be.
                let me = Profile::open(&profile.name)?;
                let worker = proofkin::workers::worker_of(&me, &peer)?;
                let planned = proofkin::repo_new::plan(
                    &worker,
                    &proofkin::repo_new::NewRepo {
                        name: name.clone(),
                        owner: owner.clone(),
                        private: !public,
                        starter,
                        license: license.clone(),
                        spec,
                        folder: Some(name.clone()),
                    },
                )
                .await?;
                println!("{}", planned.summary);
                if !confirmed(yes, "Create it and start the flow?")? {
                    println!("Nothing was created.");
                    return Ok(());
                }
            }
            (
                profile,
                Method::POST,
                "/api/ideas".to_owned(),
                serde_json::json!({
                    "problem": problem,
                    "users": users,
                    "constraints": constraints,
                    "peer": peer,
                    "folder": folder,
                    "new_repo": new_repo,
                    "starter": starter,
                    "private": !public,
                    "owner": owner,
                    "license": license,
                    "spec": spec,
                    "confirmed": new_repo.is_some(),
                    "reviewers": reviewers,
                    "test": test,
                    "lint": lint,
                }),
            )
        }
        IdeaCommand::List { profile } => (
            profile,
            Method::GET,
            "/api/ideas".to_owned(),
            serde_json::json!({}),
        ),
        IdeaCommand::Show { id, profile } => (
            profile,
            Method::GET,
            path_of(&id, "")?,
            serde_json::json!({}),
        ),
        IdeaCommand::Pause { id, profile } => (
            profile,
            Method::POST,
            path_of(&id, "/pause")?,
            serde_json::json!({}),
        ),
        IdeaCommand::Resume { id, profile } => (
            profile,
            Method::POST,
            path_of(&id, "/resume")?,
            serde_json::json!({}),
        ),
        IdeaCommand::Redo { id, note, profile } => (
            profile,
            Method::POST,
            path_of(&id, "/redo")?,
            serde_json::json!({ "note": note }),
        ),
    };
    let profile = Profile::open(&profile.name)?;
    let Some(message) = proofkin::ui::idea_in_running_ui(&profile, method, &path, &body).await?
    else {
        bail!(
            "the web UI of '{}' isn't running: flows from an idea run there (start the agent \
             with `--ui --profile {}`)",
            profile.name,
            profile.name
        );
    };
    println!("{message}");
    Ok(())
}

/// `proofkin plan pause|resume`: asks the profile's running web UI, which runs the plan.
async fn pause_plan_command(
    profile: &str,
    plan: u64,
    step: Option<&str>,
    resume: bool,
) -> Result<()> {
    let profile = Profile::open(profile)?;
    let Some(message) =
        proofkin::ui::pause_plan_in_running_ui(&profile, plan, step, resume).await?
    else {
        anyhow::bail!(
            "the web UI of '{}' isn't running: its plans run there (start the agent with \
             `--ui --profile {}`)",
            profile.name,
            profile.name
        );
    };
    println!("{message}");
    Ok(())
}

async fn run_plan_command(command: PlanCommand) -> Result<()> {
    match command {
        PlanCommand::Pause {
            plan,
            step,
            profile,
        } => pause_plan_command(&profile.name, plan, step.as_deref(), false).await?,
        PlanCommand::Resume {
            plan,
            step,
            profile,
        } => pause_plan_command(&profile.name, plan, step.as_deref(), true).await?,
        PlanCommand::Move {
            plan,
            step,
            to,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let Some(message) =
                proofkin::ui::move_step_in_running_ui(&profile, plan, &step, &to).await?
            else {
                anyhow::bail!(
                    "the web UI of '{}' isn't running: its plans run there (start the agent \
                     with `--ui --profile {}`)",
                    profile.name,
                    profile.name
                );
            };
            println!("{message}");
        }
        PlanCommand::Retro { setting, profile } => {
            let profile = Profile::open(&profile.name)?;
            let enabled = setting == Switch::On;
            proofkin::retro::set_enabled(&profile, enabled)?;
            let state = if enabled { "on" } else { "off" };
            println!("Plan retrospectives are {state} for '{}'.", profile.name);
        }
        PlanCommand::Delegate { setting, profile } => {
            let profile = Profile::open(&profile.name)?;
            let enabled = setting == Switch::On;
            profile.set_delegate_signoffs(enabled)?;
            let state = if enabled { "on" } else { "off" };
            println!(
                "Delegated plan sign-offs are {state} for '{}'.",
                profile.name
            );
        }
        PlanCommand::Merge { setting, profile } => {
            let profile = Profile::open(&profile.name)?;
            let mode = match setting {
                MergeSetting::Auto => proofkin::profile::PlanMerge::Auto,
                MergeSetting::Owner => proofkin::profile::PlanMerge::Owner,
                MergeSetting::Freeze | MergeSetting::Thaw => {
                    let frozen = setting == MergeSetting::Freeze;
                    if let Some(message) =
                        proofkin::ui::freeze_merges_in_running_ui(&profile, frozen).await?
                    {
                        println!("{message}");
                        return Ok(());
                    }
                    let Some(mut record) = proofkin::plan::freeze_merges(&profile, frozen, "you")?
                    else {
                        bail!(if frozen {
                            "every merge is already held"
                        } else {
                            "merges aren't all held"
                        });
                    };
                    record.from = Some(proofkin::audit::MergeHoldFrom::CommandLine);
                    AuditLog::new(profile.audit_path()).record_merge_hold(&record);
                    if frozen {
                        println!(
                            "Held every merge for '{}': no pull request merges until you \
                             thaw them.",
                            profile.name
                        );
                    } else {
                        println!(
                            "Released every merge for '{}'; pull requests held one by one \
                             stay held.",
                            profile.name
                        );
                    }
                    return Ok(());
                }
            };
            profile.set_plan_merge(mode)?;
            let who = match mode {
                proofkin::profile::PlanMerge::Auto => "the boss when ready",
                proofkin::profile::PlanMerge::Owner => "the owner",
            };
            println!(
                "Plan pull requests for '{}' are merged by {who}.",
                profile.name
            );
        }
        PlanCommand::MergeQueue {
            setting,
            batch,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            profile.set_plan_merge_queue(setting)?;
            if let Some(batch) = batch {
                profile.set_plan_merge_queue_batch(batch)?;
            }
            let batch = profile.reload()?.config.merge_batch();
            let how = match setting {
                proofkin::profile::PlanMergeQueue::Strict if batch > 1 => format!(
                    "in turn per repository, up to {batch} tested together on the latest base \
                     in one CI run"
                ),
                proofkin::profile::PlanMergeQueue::Strict => {
                    "one at a time per repository, each once its CI ran on the latest base"
                        .to_owned()
                }
                proofkin::profile::PlanMergeQueue::Off => {
                    "each as soon as its CI passed".to_owned()
                }
            };
            println!(
                "The boss's automatic merges for '{}' go {how}.",
                profile.name
            );
        }
        PlanCommand::CancelCiOnConflict { setting, profile } => {
            let profile = Profile::open(&profile.name)?;
            let enabled = setting == Switch::On;
            profile.set_plan_cancel_ci_on_conflict(enabled)?;
            if enabled {
                println!(
                    "Pull request steps for '{}' cancel their pull request's CI while it \
                     conflicts with its base.",
                    profile.name
                );
            } else {
                println!(
                    "Pull request steps for '{}' leave their pull request's CI running while it \
                     conflicts with its base.",
                    profile.name
                );
            }
        }
        PlanCommand::Checks { setting, profile } => {
            let profile = Profile::open(&profile.name)?;
            profile.set_plan_checks(setting)?;
            let place = match setting {
                proofkin::profile::PlanChecks::Local => "run on the worker",
                proofkin::profile::PlanChecks::Ci => "are left to the pull request's CI",
                proofkin::profile::PlanChecks::Auto => {
                    "go where they typically finished faster (CI while either time is unknown)"
                }
            };
            println!(
                "For '{}', checks a folder's pull request CI also runs {place}.",
                profile.name
            );
        }
        PlanCommand::UpgradePeers { setting, profile } => {
            let profile = Profile::open(&profile.name)?;
            let enabled = setting == Switch::On;
            profile.set_upgrade_peers(enabled)?;
            let state = if enabled { "on" } else { "off" };
            println!(
                "Automatic peer upgrades are {state} for '{}'.",
                profile.name
            );
        }
        PlanCommand::UpgradeDrain { setting, profile } => {
            let profile = Profile::open(&profile.name)?;
            let minutes = match setting.trim() {
                "off" => None,
                minutes => Some(
                    minutes
                        .parse::<u32>()
                        .ok()
                        .filter(|m| *m > 0)
                        .with_context(|| {
                            format!("expected minutes (1 or more) or off, not {minutes:?}")
                        })?,
                ),
            };
            profile.set_upgrade_drain(minutes)?;
            match minutes {
                Some(minutes) => println!(
                    "Peers whose upgrade request waited {minutes} minutes drain for '{}': no new squad, #any or fallback steps go to them until they upgrade.",
                    profile.name
                ),
                None => println!("Upgrade drains are off for '{}'.", profile.name),
            }
        }
        PlanCommand::InstallReleases { setting, profile } => {
            let profile = Profile::open(&profile.name)?;
            let enabled = setting == Switch::On;
            profile.set_install_releases(enabled)?;
            let state = if enabled { "on" } else { "off" };
            println!(
                "Install new releases when idle is {state} for '{}'.",
                profile.name
            );
        }
        PlanCommand::ReleaseSource { setting, profile } => {
            let profile = Profile::open(&profile.name)?;
            let source = match setting.trim() {
                "default" => None,
                source => Some(source.parse::<proofkin::upgrade::ReleaseSource>()?),
            };
            profile.set_release_source(source.as_ref())?;
            match source {
                Some(source) => println!(
                    "'{}' finds releases at {source}; their archives must carry the attestations of Proofkin's release workflow.",
                    profile.name
                ),
                None => println!(
                    "'{}' finds releases at PROOFKIN_RELEASE_SOURCE when it is set, else in the repository that built Proofkin.",
                    profile.name
                ),
            }
        }
        PlanCommand::UpgradePin { setting, profile } => {
            let profile = Profile::open(&profile.name)?;
            let pin = match setting.trim() {
                "off" => None,
                version => Some(version.parse::<Version>()?),
            };
            profile.set_upgrade_pin(pin)?;
            match pin {
                Some(pin) => println!(
                    "A boss can ask '{}' to install releases up to v{pin}, none newer.",
                    profile.name
                ),
                None => println!(
                    "A boss can ask '{}' to install any newer release.",
                    profile.name
                ),
            }
        }
        PlanCommand::AutoResume { setting, profile } => {
            let profile = Profile::open(&profile.name)?;
            let enabled = setting == Switch::On;
            profile.set_auto_resume(enabled)?;
            let state = if enabled { "on" } else { "off" };
            println!("Automatic plan resumes are {state} for '{}'.", profile.name);
        }
        PlanCommand::KeepAwake { setting, profile } => {
            use proofkin::profile::KeepAwake;

            let profile = Profile::open(&profile.name)?;
            profile.set_keep_awake(setting)?;
            let when = match setting {
                KeepAwake::PluggedIn => "only when plugged in",
                KeepAwake::Always => "even on battery",
                KeepAwake::Off => "off",
            };
            println!("Keep awake for '{}': {when}.", profile.name);
        }
        PlanCommand::Draft(args) => {
            let PlanDraftArgs {
                goal,
                issue,
                using,
                model,
                effort,
                from,
                note,
                out,
                project,
                wait,
                network,
                profile,
                bridge,
            } = *args;
            let profile = Profile::open(&profile.name)?;
            let plan = match &from {
                Some(file) => Some(
                    std::fs::read_to_string(file)
                        .with_context(|| format!("reading {}", file.display()))?,
                ),
                None => None,
            };
            let issue = issue
                .as_deref()
                .map(|raw| {
                    proofkin::plan::NamedIssue::parse(raw).with_context(|| {
                        format!("{raw:?} isn't an issue: write #N or owner/repo#N")
                    })
                })
                .transpose()?;
            let ask = proofkin::plan_draft::Ask {
                goal,
                issue,
                provider: using,
                model,
                effort,
                plan,
                note,
                tree: None,
                project,
            };
            let drafted = proofkin::plan_draft::draft_offline(
                &profile,
                &ask,
                Duration::from_secs(wait),
                network,
                bridge.path(),
                &|line: String| eprintln!("  {line}"),
            )
            .await?;
            match &out {
                Some(file) => {
                    std::fs::write(file, &drafted.plan)
                        .with_context(|| format!("writing {}", file.display()))?;
                    eprintln!("Wrote the plan to {}.", file.display());
                }
                None => print!("{}", drafted.plan),
            }
            if drafted.untracked {
                eprintln!("{}", proofkin::plan_draft::UNTRACKED_NOTICE);
            }
            for problem in &drafted.problems {
                let kind = if problem.error { "error" } else { "warning" };
                match &problem.step {
                    Some(step) => eprintln!("{kind}: step {step}: {}", problem.message),
                    None => eprintln!("{kind}: {}", problem.message),
                }
            }
            let errors = drafted.errors();
            if errors > 0 {
                eprintln!(
                    "{errors} error{} left: fix the plan before you run it",
                    if errors == 1 { "" } else { "s" }
                );
                std::process::exit(1);
            }
            eprintln!(
                "Review it, then run it with /plan <file> in the agent of profile '{}', or paste it in the web UI's Plan mode.",
                profile.name
            );
        }
    }
    Ok(())
}

async fn run_spec(command: SpecCommand) -> Result<()> {
    use proofkin::spec;
    match command {
        SpecCommand::Check { part, dir } => {
            let names = spec_checks(part.trim(), &dir)?;
            let mut failed = Vec::new();
            for name in names {
                let report = spec::run(name, &dir);
                println!(
                    "{name}: {}",
                    if report.passed() { "passed" } else { "FAILED" }
                );
                for note in &report.notes {
                    println!("  ok: {note}");
                }
                for problem in &report.problems {
                    println!("  - {problem}");
                }
                if !report.passed() {
                    failed.push(name);
                }
            }
            if !failed.is_empty() {
                bail!("{} failed", failed.join(", "));
            }
        }
        SpecCommand::Init { title, dir, force } => {
            for path in spec::init(&dir, &title, force)? {
                println!("created {path}");
            }
            println!(
                "Edit them, then: proofkin spec check --dir {}\n\
                 Or let peers write them: pick the 'spec' playbook in Plan mode.",
                dir.display()
            );
        }
        SpecCommand::Import {
            path,
            from,
            set,
            out,
            profile,
        } => {
            let mut vars = set_vars(&set)?;
            let link = match (path, from) {
                (Some(_), Some(_)) => bail!(
                    "give a folder or --from <link>, not both: --from reads a spec document on \
                     SharePoint or OneDrive instead of a folder"
                ),
                (None, None) => bail!(
                    "give the spec to import: a feature's folder, or --from <link> for a \
                     document on SharePoint or OneDrive"
                ),
                (Some(path), None) => {
                    vars.insert("spec".into(), path.display().to_string());
                    false
                }
                (None, Some(link)) => {
                    // A link that isn't one is refused before the sign-in is looked at.
                    proofkin::workiq::document::share_path(&link)?;
                    vars.insert("spec".into(), link);
                    true
                }
            };
            let profile = Profile::open(&profile.name)?;
            let rendered = if link {
                let work = proofkin::workiq::context::ClientWork::for_profile(&profile)?;
                proofkin::playbooks::render_document(&vars, &work).await?
            } else {
                proofkin::playbooks::render_full(proofkin::playbooks::SPEC_IMPORT, &vars)?
            };
            rendered.save_knowledge(&profile.knowledge())?;
            for note in &rendered.notes {
                eprintln!("{note}");
            }
            match out {
                Some(file) => {
                    std::fs::write(&file, &rendered.text)
                        .with_context(|| format!("writing {}", file.display()))?;
                    eprintln!(
                        "Wrote the plan to {0}. Run it with /plan {0} in the agent of profile '{1}', or paste it in the web UI's Plan mode.",
                        file.display(),
                        profile.name
                    );
                }
                None => print!("{}", rendered.text),
            }
        }
    }
    Ok(())
}

fn run_design(command: DesignCommand) -> Result<()> {
    use proofkin::{design, preview};
    match command {
        DesignCommand::Init { title, dir, force } => {
            for path in design::init(&dir, &title, force)? {
                println!("created {path}");
            }
            println!(
                "Edit them, then: proofkin spec check design --dir {0} (and review)\n\
                 See the review pack: proofkin design render --dir {0}\n\
                 Or let peers write them: pick the 'design' playbook in Plan mode.",
                dir.display()
            );
        }
        DesignCommand::Render { dir, out } => {
            let out = out.unwrap_or_else(|| dir.join("review").join("html"));
            let sources = preview::sources_from_dir(&dir);
            if preview::label(&sources) != Some("review pack") {
                bail!(
                    "{} has no review/ decks or design/ documents to render (proofkin design init writes a starter)",
                    dir.display()
                );
            }
            let files = preview::site(&sources);
            for (path, content) in &files {
                let target = out.join(path);
                std::fs::create_dir_all(target.parent().expect("has a parent"))?;
                std::fs::write(&target, content)
                    .with_context(|| format!("writing {}", target.display()))?;
            }
            println!(
                "wrote {} files; open {}",
                files.len(),
                out.join("index.html").display()
            );
        }
    }
    Ok(())
}

fn run_skill(command: SkillCommand) -> Result<()> {
    match command {
        SkillCommand::List { profile } => {
            for s in Profile::open(&profile.name)?.skills().list() {
                println!("  {:<22} {:<9} {}", s.name, s.source, s.description);
            }
        }
        SkillCommand::Show { name, profile } => {
            print!("{}", Profile::open(&profile.name)?.skills().text(&name)?)
        }
        SkillCommand::Add {
            name,
            file,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            profile.skills().add(&name, &read_input(&file)?)?;
            println!("profile '{}': saved skill {name}", profile.name);
        }
        SkillCommand::Remove { name, profile } => {
            if !Profile::open(&profile.name)?.skills().remove(&name)? {
                bail!("profile has no skill '{name}' of its own");
            }
        }
        SkillCommand::Import {
            path,
            rename,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let (found, text) = proofkin::skills::read_skill_file(&path)?;
            let name = rename.unwrap_or(found);
            let skills = profile.skills();
            let replaces = skills.list().into_iter().find(|s| s.name == name);
            skills.add(&name, &text)?;
            println!(
                "profile '{}': imported skill {name}{}. Use it with skill={name} in a plan step.",
                profile.name,
                match replaces.map(|s| s.source) {
                    Some("built-in") => " (replaces the built-in one)",
                    Some("profile") => " (replaces the profile's own)",
                    Some(_) => " (used instead of the plugin's)",
                    None => "",
                }
            );
        }
    }
    Ok(())
}

fn run_agent_command(command: AgentCommand) -> Result<()> {
    let uses = |a: &proofkin::skills::AgentDef| {
        [("skills", &a.skills), ("MCP servers", &a.mcp)]
            .into_iter()
            .filter(|(_, v)| !v.is_empty())
            .map(|(what, v)| format!("{what}: {}", v.join(", ")))
            .collect::<Vec<_>>()
            .join("; ")
    };
    match command {
        AgentCommand::List { profile } => {
            let agents = Profile::open(&profile.name)?.skills().agents();
            if agents.is_empty() {
                println!(
                    "no agents yet: add one with agent add FILE, or import a plugin that has some"
                );
            }
            let from = |a: &proofkin::skills::AgentDef| {
                a.plugin
                    .as_deref()
                    .map(|p| format!("plugin {p}"))
                    .unwrap_or_else(|| "yours".into())
            };
            let width = agents.iter().map(|a| from(a).len()).max().unwrap_or(0);
            for a in &agents {
                println!("  {:<22} {:<width$} {}", a.name, from(a), a.description);
                let uses = uses(a);
                if !uses.is_empty() {
                    println!("  {:<22} {:<width$} {uses}", "", "");
                }
            }
        }
        AgentCommand::Show { name, profile } => {
            let a = Profile::open(&profile.name)?.skills().agent(&name)?;
            println!(
                "agent {}{}",
                a.name,
                a.plugin
                    .as_deref()
                    .map(|p| format!(" (plugin {p})"))
                    .unwrap_or_default()
            );
            if !a.description.is_empty() {
                println!("  {}", a.description);
            }
            let uses = uses(&a);
            if !uses.is_empty() {
                println!("  {uses}");
            }
            for note in &a.notes {
                println!("  note: {note}");
            }
            println!("\n{}", a.instructions);
        }
        AgentCommand::Add {
            file,
            rename,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let text = read_input(&file)?;
            let fallback = file
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("agent")
                .trim_end_matches(".md")
                .trim_end_matches(".agent")
                .to_owned();
            let name = rename
                .or_else(|| proofkin::skills::front_matter_name(&text))
                .unwrap_or(fallback);
            let a = profile.skills().add_agent(&name, &text)?;
            println!(
                "profile '{}': saved agent {}. Use it with agent={} in a plan step.",
                profile.name, a.name, a.name
            );
            for note in &a.notes {
                println!("  note: {note}");
            }
        }
        AgentCommand::Remove { name, profile } => {
            if !Profile::open(&profile.name)?.skills().remove_agent(&name)? {
                bail!("profile has no agent '{name}' of its own");
            }
        }
        AgentCommand::Limits {
            limits,
            ranges,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let change = limits.change();
            let range_change = ranges.change();
            let audit = proofkin::audit::AuditLog::new(profile.audit_path());
            if !change.is_empty() || limits.reset {
                profile.update_limits(&change, limits.reset)?;
            }
            if !range_change.is_empty() || ranges.reset_ranges {
                profile.update_limit_ranges(&range_change, ranges.reset_ranges)?;
            }
            if ranges.reset_boss && profile.reset_boss_limits()? {
                println!("Undid the controlling boss's changes: your own limits are in effect.");
            }
            if !change.is_empty() || limits.reset || !range_change.is_empty() {
                audit.record_limits(proofkin::audit::LimitsRecord {
                    ts_ms: 0,
                    limits_by: profile.name.clone(),
                    requester: None,
                    limits: change,
                    ranges: range_change,
                    reset: limits.reset,
                });
            }
            let config = profile.reload()?.config;
            println!(
                "profile '{}': {}",
                profile.name,
                config.effective_limits().summary()
            );
            println!("  {}", config.limit_ranges.summary());
            if let Some(boss) = &config.boss_limits {
                println!(
                    "  set by {}: {}; undo with --reset-boss",
                    boss.name,
                    boss.limits.changed().join(", ")
                );
            }
        }
    }
    Ok(())
}

/// Bytes in GiB with one decimal, for the command line.
fn gib_text(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / (1u64 << 30) as f64)
}

fn run_worktrees(profile: &str) -> Result<()> {
    let profile = Profile::open(profile)?;
    let worktrees = proofkin::worktree::numbered_worktrees(&profile.worktrees_dir());
    if worktrees.is_empty() {
        println!("profile '{}' has no task worktrees yet", profile.name);
        return Ok(());
    }
    let width = worktrees.iter().map(|w| w.name.len()).max().unwrap_or(0);
    let mut total = 0u64;
    for worktree in &worktrees {
        let size = worktree.size();
        total = total.saturating_add(size);
        let state = if worktree.in_use() { "in use" } else { "idle" };
        let used = worktree
            .used
            .and_then(|at| at.elapsed().ok())
            .map_or_else(|| "never used".to_owned(), |age| used_ago(age.as_secs()));
        println!(
            "  {:<width$}  {state:<6}  {:>10}  {used}",
            worktree.name,
            gib_text(size)
        );
    }
    println!(
        "{} worktrees, {} with their build caches",
        worktrees.len(),
        gib_text(total)
    );
    Ok(())
}

fn used_ago(secs: u64) -> String {
    match secs {
        0..120 => "used just now".to_owned(),
        120..7_200 => format!("used {} minutes ago", secs / 60),
        7_200..172_800 => format!("used {} hours ago", secs / 3_600),
        _ => format!("used {} days ago", secs / 86_400),
    }
}

fn run_playbook(command: PlaybookCommand) -> Result<()> {
    use proofkin::playbooks;
    match command {
        PlaybookCommand::List => {
            for (name, description) in playbooks::list() {
                let vars: Vec<String> = playbooks::variables(name)?
                    .into_iter()
                    .map(|(v, d)| match d {
                        Some(d) => format!("{v}={d}"),
                        None => format!("{v} (required)"),
                    })
                    .collect();
                println!(
                    "  {name:<15} {description}\n                  --set {}",
                    vars.join(", ")
                );
            }
        }
        PlaybookCommand::Explain { name, set } => {
            let description = playbooks::list()
                .into_iter()
                .find(|(n, _)| *n == name)
                .map(|(_, d)| d)
                .unwrap_or_default();
            let o = playbooks::outline_with(&name, &set_vars(&set)?)?;
            println!("{name}: {description}\n\nWhat it does, step by step:");
            for (i, step) in o.steps.iter().enumerate() {
                println!("  {}. {}", i + 1, step.replace("**", ""));
            }
            println!("\nWhat it proves (only with passing checks or a sign-off):");
            for (id, claim) in &o.claims {
                println!("  - {id}: {claim}");
            }
            println!("\nWhat you need:");
            for need in &o.needs {
                println!("  - {need}");
            }
            println!(
                "\nFill it in: proofkin playbook show {name} --set peer=<peer> ... > {name}.plan, then /plan {name}.plan"
            );
        }
        PlaybookCommand::Show { name, set } => {
            print!("{}", playbooks::render(&name, &set_vars(&set)?)?);
        }
    }
    Ok(())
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

fn run_schedule(command: ScheduleCommand) -> Result<()> {
    use proofkin::schedule::{Schedule, ScheduleStore};
    let when = |s: &Schedule| {
        s.next_run()
            .map(|t| t.format("%a %Y-%m-%d %H:%M").to_string())
            .unwrap_or_else(|| "paused".into())
    };
    match command {
        ScheduleCommand::Add {
            name,
            when: at,
            plan,
            playbook,
            set,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let (text, source) = match (plan, playbook) {
                (Some(file), None) => (
                    std::fs::read_to_string(&file)
                        .with_context(|| format!("reading plan file {}", file.display()))?,
                    file.display().to_string(),
                ),
                (None, Some(book)) => (
                    proofkin::playbooks::render(&book, &set_vars(&set)?)?,
                    format!("playbook {book}"),
                ),
                _ => bail!("give the plan to run: --plan FILE or --playbook NAME (with --set)"),
            };
            let schedule = Schedule::new(&name, &at, &text, &source)?;
            let next = when(&schedule);
            ScheduleStore::update(&profile.schedules_path(), |store| {
                store.add(schedule);
                Ok(())
            })?;
            println!(
                "profile '{}': scheduled '{name}' ({at}; next run {next}). It runs while this profile's agent runs; each run is an evidence run.",
                profile.name
            );
        }
        ScheduleCommand::List { profile } => {
            let profile = Profile::open(&profile.name)?;
            for s in ScheduleStore::load(&profile.schedules_path())?.schedules {
                println!(
                    "  {:<14} {:<20} next: {:<22} {}{}",
                    s.name,
                    s.when,
                    when(&s),
                    s.source,
                    s.last_result
                        .as_deref()
                        .map(|r| format!("\n  {:<14} last: {r}", ""))
                        .unwrap_or_default()
                );
            }
        }
        ScheduleCommand::Remove { name, profile } => {
            let profile = Profile::open(&profile.name)?;
            ScheduleStore::update(&profile.schedules_path(), |store| {
                if !store.remove(&name) {
                    bail!("profile '{}' has no schedule named '{name}'", profile.name);
                }
                Ok(())
            })?;
            println!("profile '{}': removed schedule '{name}'", profile.name);
        }
        ScheduleCommand::Pause { name, profile } => set_enabled(&name, &profile.name, false)?,
        ScheduleCommand::Resume { name, profile } => set_enabled(&name, &profile.name, true)?,
    }
    Ok(())
}

fn set_enabled(name: &str, profile: &str, enabled: bool) -> Result<()> {
    use proofkin::schedule::ScheduleStore;
    let profile = Profile::open(profile)?;
    ScheduleStore::update(&profile.schedules_path(), |store| {
        store
            .get_mut(name)
            .with_context(|| format!("profile '{}' has no schedule named '{name}'", profile.name))?
            .set_enabled(enabled);
        Ok(())
    })?;
    println!(
        "profile '{}': schedule '{name}' {}",
        profile.name,
        if enabled {
            "resumed (its time counts from now)"
        } else {
            "paused"
        }
    );
    Ok(())
}

fn run_monitor(command: MonitorCommand) -> Result<()> {
    use proofkin::ops::{Monitor, MonitorStore};
    match command {
        MonitorCommand::Add {
            name,
            share,
            check,
            every,
            fail_after,
            slo,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let shares = profile.shares()?;
            MonitorStore::update(&profile.monitors_path(), |store| {
                store.set(
                    Monitor {
                        name: name.clone(),
                        share,
                        check,
                        every_secs: every,
                        fail_after,
                        slo,
                    },
                    &shares,
                )
            })?;
            println!(
                "profile '{}': monitor {name} every {every}s (SLO {slo}%); it runs while the profile's agent runs (a running agent starts it within seconds)",
                profile.name
            );
        }
        MonitorCommand::List { profile } => {
            for m in MonitorStore::load(&Profile::open(&profile.name)?.monitors_path())?.monitors {
                println!(
                    "  {:<12} {}:{} every {}s, incident after {} failures, SLO {}%",
                    m.name, m.share, m.check, m.every_secs, m.fail_after, m.slo
                );
            }
        }
        MonitorCommand::Remove { name, profile } => {
            let profile = Profile::open(&profile.name)?;
            if !proofkin::ops::remove_monitor(
                &profile.monitors_path(),
                &profile.ops_store(),
                &name,
            )? {
                bail!("there is no monitor '{name}'");
            }
        }
    }
    Ok(())
}

fn run_ops(command: OpsCommand) -> Result<()> {
    match command {
        OpsCommand::Report { hours, profile } => {
            print!("{}", ops_report(&Profile::open(&profile.name)?, hours)?)
        }
        OpsCommand::Incidents { hours, profile } => {
            let since = proofkin::runs::unix_now().saturating_sub(hours * 3600);
            for e in Profile::open(&profile.name)?.ops_store().incidents(since) {
                println!(
                    "{}  {:<10} {:<10} {}",
                    proofkin::runs::utc(e.ts),
                    e.monitor,
                    format!("{:?}", e.kind).to_lowercase(),
                    e.text.lines().next().unwrap_or_default()
                );
            }
        }
    }
    Ok(())
}

async fn run_runs(command: RunsCommand) -> Result<()> {
    use proofkin::runs::{RunRecord, utc};
    match command {
        RunsCommand::Resume {
            id,
            send_back,
            on,
            note,
            wait,
            network,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let ask = proofkin::resume::Ask::of_cli(&send_back, &on, note)?;
            resume_run(&profile, &id, &ask, Duration::from_secs(wait), network).await?;
        }
        RunsCommand::List { profile } => {
            let profile = Profile::open(&profile.name)?;
            let runs = RunRecord::list(&profile.runs_dir())?;
            if runs.is_empty() {
                println!(
                    "profile '{}' has no evidence runs yet (run a plan)",
                    profile.name
                );
            }
            for run in runs {
                let plan = proofkin::runs::plan_label(run.plan, run.resumes_plan)
                    .map(|plan| format!("  {plan}"))
                    .unwrap_or_default();
                println!(
                    "  {}  {} UTC  {}  {}/{} claims proven, {}/{} steps done{plan}",
                    run.id,
                    utc(run.started_unix),
                    if run.passed { "PASS" } else { "FAIL" },
                    run.proven,
                    run.claims,
                    run.steps_done,
                    run.steps
                );
            }
        }
        RunsCommand::Show { id, profile } => {
            let profile = Profile::open(&profile.name)?;
            // A running run's ready pull requests waiting for their turn to merge.
            let places =
                proofkin::plan::merge_queue::places_for_run(&profile.merge_queue_path(), &id);
            // A running run's running steps, and how long their checks have run (#1109).
            let going = proofkin::ui::running_steps(&profile.runs_in_progress_dir(), &id);
            match RunRecord::load(&profile.runs_dir(), &id) {
                Ok(run) => print!("{}", run.render_markdown()),
                Err(error) if places.is_empty() && going.is_none() => return Err(error),
                Err(_) => println!("Run {id} is still running."),
            }
            if let Some(steps) = going.filter(|steps| !steps.is_empty()) {
                println!("\nRunning steps:");
                for (step, peer, progress) in steps {
                    let line = progress_line(&progress, now_ms());
                    println!("- step {step} on {peer}: {line}");
                }
            }
            if !places.is_empty() {
                println!("\nMerge queue:");
                for (step, place) in places {
                    println!("- step {step}: {place}");
                }
            }
        }
        RunsCommand::Verify {
            id,
            dir,
            file,
            profile,
        } => {
            // A single file has no patches next to it: only signatures and outputs count.
            let (path, dir) = match (file, dir, id, profile) {
                (Some(file), _, _, _) => (file, None),
                (None, Some(dir), _, _) => (dir.join("run.json"), Some(dir)),
                (None, None, Some(id), Some(profile)) => {
                    let dir = Profile::open(&profile)?.runs_dir().join(id);
                    (dir.join("run.json"), Some(dir))
                }
                _ => unreachable!("clap requires a run id with --profile, --dir or --file"),
            };
            let run: RunRecord = serde_json::from_str(
                &std::fs::read_to_string(&path)
                    .with_context(|| format!("reading {}", path.display()))?,
            )
            .with_context(|| format!("parsing {}", path.display()))?;
            let mut failed = false;
            let (run, checks) = run.reverified(dir.as_deref());
            for (step, result) in &checks {
                match result {
                    Ok(text) => println!("  ok      {step}: {text}"),
                    Err(e) => {
                        failed = true;
                        println!("  FAILED  {step}: {e:#}");
                    }
                }
            }
            println!("run {}: {}", run.id, run.verdict_line());
            if failed {
                bail!("some evidence doesn't verify");
            }
            println!("all {} signed records verify", checks.len());
            println!(
                "requested by {} ({}); signed by (check these keys are the people you expect):",
                run.boss, run.boss_id
            );
            let signers = run.signers();
            if signers.is_empty() {
                println!("  nobody: no step has signed evidence");
            }
            for (name, id) in signers {
                println!("  {name:<12} {id}");
            }
        }
    }
    Ok(())
}

async fn run_pr(command: PrCommand) -> Result<()> {
    use proofkin::pulls::retry::{Requested, request};
    let (pr, wait, network, profile) = match command {
        PrCommand::Retry {
            pr,
            wait,
            network,
            profile,
        } => (pr, wait, network, profile),
        PrCommand::Hold { pr, profile } => return hold_pull(&pr, &profile.name, false).await,
        PrCommand::Release { pr, profile } => return hold_pull(&pr, &profile.name, true).await,
        PrCommand::Merge { pr, profile } => return merge_pull(&pr, &profile.name).await,
        PrCommand::Approvals { pr, profile } => return pull_approvals(&pr, &profile.name).await,
    };
    let profile = Profile::open(&profile.name)?;
    match request(&profile, &pr)? {
        Requested::Live(pull) => println!(
            "Asked the pull request step for #{} to try again.",
            pull.number
        ),
        Requested::Stopped { run, pull } => {
            if let Some(message) =
                proofkin::ui::retry_pull_in_running_ui(&profile, &pull.url).await?
            {
                println!("{message}");
            } else {
                resume_run(
                    &profile,
                    &run,
                    &proofkin::resume::Ask::default(),
                    Duration::from_secs(wait),
                    network,
                )
                .await?;
            }
        }
    }
    Ok(())
}

/// `proofkin pr hold|release`: holds (or releases) a running pull request step's merge
/// through the profile's running web UI, where its plan runs (#1125).
async fn hold_pull(pr: &str, profile: &str, release: bool) -> Result<()> {
    let profile = Profile::open(profile)?;
    match proofkin::ui::hold_pull_in_running_ui(&profile, pr, release).await? {
        Some(message) => println!("{message}"),
        None => bail!(
            "no web UI of '{}' is running: start its agent with --ui, where its plans run, to \
             hold or release a merge",
            profile.name
        ),
    }
    Ok(())
}

/// `proofkin pr merge`: asks the boss to try again a merge it left to its owner, through
/// the profile's running web UI, where its plan runs (#1132).
async fn merge_pull(pr: &str, profile: &str) -> Result<()> {
    let profile = Profile::open(profile)?;
    match proofkin::ui::merge_pull_in_running_ui(&profile, pr).await? {
        Some(message) => println!("{message}"),
        None => bail!(
            "no web UI of '{}' is running: start its agent with --ui, where its plans run, to \
             ask the boss to try a merge again",
            profile.name
        ),
    }
    Ok(())
}

/// `proofkin pr approvals`: what a running pull request step's pull request still needs
/// approved, and by whom, from the profile's running web UI, where its plan runs (#1126).
async fn pull_approvals(pr: &str, profile: &str) -> Result<()> {
    let profile = Profile::open(profile)?;
    match proofkin::ui::approvals_in_running_ui(&profile, pr).await? {
        Some(message) => println!("{message}"),
        None => bail!(
            "no web UI of '{}' is running: start its agent with --ui, where its plans run, to \
             show a pull request's approvals",
            profile.name
        ),
    }
    Ok(())
}

/// `proofkin runs resume`: run `id` of `profile` resumed as `ask` asks (see
/// [`proofkin::resume`]) by an agent of the profile, with the peers connected within `wait`
/// over `network`. The sign-offs it asks of you are answered on this terminal.
async fn resume_run(
    profile: &Profile,
    id: &str,
    ask: &proofkin::resume::Ask,
    wait: Duration,
    network: Network,
) -> Result<()> {
    use proofkin::resume;
    // What can't be resumed as asked is refused before any peer is dialed.
    if let Some(why) = resume::still_going(&profile.runs_in_progress_dir(), id) {
        bail!("{why}");
    }
    let boss = profile.identity()?.public().to_string();
    resume::prepare_profile(profile, id, &boss, ask)?;
    let (agent, _instance) = resume::connect(profile, wait, network).await?;
    let ready = match resume::start(&agent, profile, id, ask) {
        Ok(ready) => ready,
        Err(e) => {
            agent.shutdown().await;
            return Err(e);
        }
    };
    let resumed = &ready.resumed;
    let listed = |steps: &[String]| match steps {
        [] => "none".to_owned(),
        steps => steps.join(", "),
    };
    println!(
        "resuming run {id}: reusing {}; running {}",
        listed(&resumed.reused),
        listed(&resumed.runs)
    );
    for (step, place) in &resumed.moved {
        println!("  step {step} runs on {place}");
    }
    for (step, rework) in &resumed.redo {
        let found: Vec<String> = rework.found.iter().map(|f| f.step.clone()).collect();
        println!(
            "  step {step} is done again first, told what step {} found",
            found.join(" and ")
        );
    }
    let answering = tokio::spawn(answer_signoffs(agent.clone()));
    let cancellation = RunCancellation::default();
    let run = ready.run_cancellable(&agent, cancellation.clone(), print_step);
    tokio::pin!(run);
    let run = tokio::select! {
        run = &mut run => run,
        interrupted = tokio::signal::ctrl_c() => {
            interrupted?;
            cancellation.request(agent.name());
            run.await
        }
    };
    answering.abort();
    println!(
        "=== run {} (resumes run {id}) finished: {} ===",
        run.id,
        run.verdict_line()
    );
    for claim in run.claim_results() {
        println!(
            "  {} {}: {}",
            claim.verdict.label(),
            claim.claim.id,
            claim.claim.text
        );
    }
    agent.shutdown().await;
    Ok(())
}

/// A read waiting for a line must not hold up the exit after Ctrl+C.
fn terminal_lines() -> tokio::sync::mpsc::UnboundedReceiver<std::io::Result<String>> {
    let (tx, lines) = tokio::sync::mpsc::unbounded_channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            let failed = line.is_err();
            if tx.send(line).is_err() || failed {
                break;
            }
        }
    });
    lines
}

/// Shows on this terminal each sign-off asked of `agent`'s user while a run goes (`proofkin
/// runs resume`), and answers it as typed: `/approve N [note]`, `/reject N <why>` or
/// `/changes N <what>`.
async fn answer_signoffs(agent: Agent) {
    let mut lines = terminal_lines();
    let mut shown = std::collections::HashSet::new();
    let mut open = true;
    let mut tick = tokio::time::interval(Duration::from_millis(200));
    loop {
        tokio::select! {
            _ = tick.tick() => {
                for a in agent.approvals() {
                    if shown.insert(a.id) {
                        println!(
                            "=== sign-off #{} from {}: {} ===\n{}\n=== /approve {} [note]{} or /reject {} <why> ===",
                            a.id,
                            a.from,
                            a.title,
                            a.text,
                            a.id,
                            if a.changes {
                                format!(", /changes {} <what to change>", a.id)
                            } else {
                                String::new()
                            },
                            a.id
                        );
                    }
                }
            }
            line = lines.recv(), if open => match line {
                Some(Ok(line)) => answer_signoff(&agent, &line).await,
                Some(Err(e)) => {
                    eprintln!("could not read the terminal: {e}");
                    open = false;
                }
                None => open = false,
            },
        }
    }
}

/// Answers a sign-off as `line` says (see [`answer_signoffs`]).
async fn answer_signoff(agent: &Agent, line: &str) {
    use proofkin::agent::Answer;
    let line = line.trim();
    let (command, rest) = line.split_once(' ').unwrap_or((line, ""));
    let answer = match command {
        "" => return,
        "/approve" => Answer::Approve,
        "/reject" => Answer::Reject,
        "/changes" => Answer::Changes,
        _ => {
            eprintln!(
                "answer a sign-off with /approve N [note], /reject N <why> or /changes N <what>"
            );
            return;
        }
    };
    let (n, note) = rest.trim().split_once(' ').unwrap_or((rest.trim(), ""));
    match n.parse::<u64>() {
        Err(_) => eprintln!("usage: {command} <n> [note]"),
        Ok(_) if answer == Answer::Reject && note.trim().is_empty() => {
            eprintln!("say why: /reject {n} <why>")
        }
        Ok(_) if answer == Answer::Changes && note.trim().is_empty() => {
            eprintln!("say what to change: /changes {n} <what>")
        }
        Ok(id) => match agent.answer(id, answer, note).await {
            Ok(()) => match answer {
                Answer::Approve => println!("approved request {id}"),
                Answer::Reject => println!("rejected request {id}"),
                Answer::Changes => println!(
                    "asked for changes on request {id}: the work is done again, then you are asked again"
                ),
            },
            Err(e) => eprintln!("{e:#}"),
        },
    }
}

fn run_squad(command: SquadCommand) -> Result<()> {
    match command {
        SquadCommand::Create {
            name,
            member,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            SquadStore::check_name(&name)?;
            let trust = profile.trust()?;
            if let Some(unknown) = member.iter().find(|m| trust.get_by_name(m).is_none()) {
                bail!(
                    "'{unknown}' is not on profile '{}''s allowlist; add it with: proofkin peers allow <ticket> --profile {}",
                    profile.name,
                    profile.name
                );
            }
            let mut squads = SquadStore::load(&profile.squads_path())?;
            squads.set(&name, member)?;
            squads.save(&profile.squads_path())?;
            let squad = squads.get(&name).expect("just set");
            println!(
                "profile '{}': squad {name} = {}",
                profile.name,
                squad.members.join(", ")
            );
        }
        SquadCommand::List { profile } => {
            use proofkin::check_history::{CheckHistory, HISTORY_DAYS, TYPICAL_OF};
            let profile = Profile::open(&profile.name)?;
            let squads = SquadStore::load(&profile.squads_path())?;
            let mut members = std::collections::BTreeSet::new();
            if squads.is_any(ANY_SQUAD) {
                let trust = profile.trust()?;
                println!(
                    "  #{ANY_SQUAD} (built in): every peer on your allowlist ({})",
                    trust.peers.len()
                );
                members.extend(trust.peers.into_iter().map(|p| p.name));
            }
            for squad in squads.squads {
                let hides = if squad.name == ANY_SQUAD {
                    " (saved before #any was built in: it hides the built-in one)"
                } else {
                    ""
                };
                println!("  {:<12} {}{hides}", squad.name, squad.members.join(", "));
                members.extend(squad.members);
            }
            // What squads learned about their members from your evidence runs, once one says.
            let history = CheckHistory::load(&profile.runs_dir(), proofkin::runs::unix_now());
            let times: Vec<(String, String)> = members
                .into_iter()
                .filter_map(|m| history.summary(&m).map(|line| (m, line)))
                .collect();
            if !times.is_empty() {
                println!(
                    "Typical check times by folder (the median of a member's last {TYPICAL_OF} passing runs in {HISTORY_DAYS} days):"
                );
                for (member, line) in times {
                    println!("  {member:<12} {line}");
                }
            }
        }
        SquadCommand::Remove { name, profile } => {
            let profile = Profile::open(&profile.name)?;
            let mut squads = SquadStore::load(&profile.squads_path())?;
            if !squads.remove(&name) {
                bail!("profile '{}' has no squad {name}", profile.name);
            }
            squads.save(&profile.squads_path())?;
            println!("profile '{}': removed squad {name}", profile.name);
        }
    }
    Ok(())
}

fn run_project(command: ProjectCommand) -> Result<()> {
    use proofkin::project::{Project, ProjectStore};
    match command {
        ProjectCommand::Create {
            name,
            repo,
            order,
            tracker,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let project = Project::new(&name, &repo, &order, tracker.as_deref())?;
            ProjectStore::update(&profile.projects_path(), |store| {
                store.set(project.clone());
                Ok(())
            })?;
            println!(
                "profile '{}': project {} = {}, in the order their changes land; tracked in {}",
                profile.name,
                project.name,
                project.repos.join(", "),
                project.tracker
            );
        }
        ProjectCommand::List { profile } => {
            let profile = Profile::open(&profile.name)?;
            let store = ProjectStore::load(&profile.projects_path())?;
            if store.projects.is_empty() {
                println!(
                    "profile '{}' has no project: create one with proofkin project create",
                    profile.name
                );
            }
            for project in store.projects {
                println!(
                    "  {:<12} {}; tracked in {}",
                    project.name,
                    project.repos.join(", "),
                    project.tracker
                );
            }
        }
        ProjectCommand::Remove { name, profile } => {
            let profile = Profile::open(&profile.name)?;
            let path = profile.projects_path();
            if ProjectStore::load(&path)?.get(&name).is_none() {
                bail!("profile '{}' has no project {name}", profile.name);
            }
            ProjectStore::update(&path, |store| Ok(store.remove(&name)))?;
            println!("profile '{}': removed project {name}", profile.name);
        }
    }
    Ok(())
}

async fn run_share(command: ShareCommand) -> Result<()> {
    use proofkin::shares::{parse_checks, parse_task_limit};
    match command {
        ShareCommand::Add {
            name,
            path,
            access,
            checks,
            worktrees,
            tasks,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let checks = parse_checks(&checks)?;
            let tasks = tasks.as_deref().map(parse_task_limit).transpose()?;
            let (_, shares) = profile.update_shares(|shares| {
                shares.add_with(&name, &path, access, checks, worktrees)?;
                if let Some(limit) = tasks {
                    shares.set_task_limit(&name, limit)?;
                }
                Ok(())
            })?;
            let share = shares.get(&name).expect("just added the share");
            println!(
                "profile '{}': sharing {} as '{name}' (at most {access}){}. Grant it to a peer with: proofkin peers allow <peer> --profile {} --delegate --share data,{name}",
                profile.name,
                share.path.display(),
                share_extras(share),
                profile.name
            );
            hint_detected_checks(&profile, &name)?;
        }
        ShareCommand::List { profile } => {
            let profile = Profile::open(&profile.name)?;
            for share in profile.shares()?.shares {
                println!(
                    "  {:<12} at most {:<16} {}{}",
                    share.name,
                    share.max_access.to_string(),
                    share.path.display(),
                    share_extras(&share)
                );
            }
        }
        ShareCommand::Tasks {
            name,
            tasks,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let limit = parse_task_limit(&tasks)?;
            profile.update_shares(|shares| shares.set_task_limit(&name, limit))?;
            println!(
                "profile '{}': '{name}' {}",
                profile.name,
                share_tasks_text(limit)
            );
        }
        ShareCommand::Team {
            name,
            file,
            model,
            approve,
            clear,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let data = profile.data_folder();
            if model {
                proofkin::shares::ShareStore::update(&profile.shares_path(), data, |shares| {
                    shares.set_team_model(&name, approve)
                })?;
                println!(
                    "profile '{}': '{name}' takes team steps; its model writes the team plan for each one{}; peers hand them over with: name team @{}:{name} what to do",
                    profile.name,
                    if approve {
                        ", and you approve each plan before it runs"
                    } else {
                        ""
                    },
                    profile.name
                );
                return Ok(());
            }
            let plan = match (file, clear) {
                (Some(file), _) => Some(
                    std::fs::read_to_string(&file)
                        .with_context(|| format!("reading {}", file.display()))?,
                ),
                (None, true) => None,
                (None, false) => bail!(
                    "give the team plan file, --model to have its model write each one, or --clear to remove it"
                ),
            };
            let steps = plan
                .as_deref()
                .map(proofkin::team::validate_template)
                .transpose()?
                .map(|p| p.steps.len());
            proofkin::shares::ShareStore::update(&profile.shares_path(), data, |shares| {
                shares.set_team(&name, plan)
            })?;
            match steps {
                Some(n) => println!(
                    "profile '{}': '{name}' takes team steps with a team plan of {n} step{}; peers hand them over with: name team @{}:{name} what to do",
                    profile.name,
                    if n == 1 { "" } else { "s" },
                    profile.name
                ),
                None => println!(
                    "profile '{}': '{name}' has no team plan any more",
                    profile.name
                ),
            }
        }
        ShareCommand::PullRequests {
            name,
            off,
            approve,
            checks,
            review_from,
            merge_without_ci,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            if !off {
                proofkin::github::RepoStore::load(&profile.repos_path())?
                    .get(&name)
                    .with_context(|| {
                        format!(
                            "pull requests need a GitHub repository linked as '{name}' (repo link)"
                        )
                    })?;
            }
            let data = profile.data_folder();
            let ((round_checks, review_logins), _) =
                proofkin::shares::ShareStore::update(&profile.shares_path(), data, |shares| {
                    shares.set_pull_requests(&name, !off, approve)?;
                    if !off {
                        shares.set_merge_without_ci(&name, merge_without_ci)?;
                    }
                    if let Some(checks) = &checks {
                        let names: Vec<String> = checks.split(',').map(str::to_owned).collect();
                        shares.set_pull_request_checks(&name, &names)?;
                    }
                    if let Some(logins) = &review_from {
                        let logins: Vec<String> = logins
                            .split(',')
                            .map(str::trim)
                            .filter(|login| !login.is_empty())
                            .map(str::to_owned)
                            .collect();
                        shares.set_review_from(&name, &logins)?;
                    }
                    Ok(shares
                        .get(&name)
                        .map(|s| (s.pull_request_checks.clone(), s.review_from.clone()))
                        .unwrap_or_default())
                })?;
            if off {
                println!(
                    "profile '{}': '{name}' no longer takes pull request steps",
                    profile.name
                );
            } else {
                println!(
                    "profile '{}': '{name}' takes pull request steps from peers with edit access{}; they end a plan with: ship after <steps> pr @{}:{name} <title>",
                    profile.name,
                    if approve {
                        ", each opened once you approve it (web UI: Approvals)"
                    } else {
                        ""
                    },
                    profile.name
                );
                if round_checks.is_empty() {
                    println!("pull request rounds run the checks the signed work ran");
                } else {
                    println!(
                        "pull request rounds run the checks the signed work ran and: {}",
                        round_checks.join(", ")
                    );
                }
                if review_logins.is_empty() {
                    println!(
                        "review rounds act on comments from Copilot, you, the person who asked and the reviewers the step asked"
                    );
                } else {
                    println!(
                        "review rounds act on comments from Copilot, you, the person who asked, the reviewers the step asked and: {}",
                        review_logins.join(", ")
                    );
                }
                if merge_without_ci {
                    println!(
                        "in a repository without a CI workflow, the boss merges its pull requests on the folder's pull request checks this agent ran on the head merged with its base, once they pass"
                    );
                }
            }
        }
        ShareCommand::Checks {
            name,
            ci,
            detect,
            try_checks,
            yes,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            if detect {
                add_detected_checks(&profile, &name, try_checks, yes).await?;
            } else if try_checks {
                try_folder_checks(&profile, &name).await?;
            }
            let Some(ci) = ci else {
                return Ok(());
            };
            let data = profile.data_folder();
            let names: Vec<String> = ci
                .split(',')
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(str::to_owned)
                .collect();
            let (ci_checks, _) =
                proofkin::shares::ShareStore::update(&profile.shares_path(), data, |shares| {
                    shares.set_ci_checks(&name, &names)?;
                    Ok(shares
                        .get(&name)
                        .map(|s| s.ci_checks.clone())
                        .unwrap_or_default())
                })?;
            if ci_checks.is_empty() {
                println!(
                    "profile '{}': '{name}' names no checks its pull requests' CI also runs; steps run all their checks on the worker",
                    profile.name
                );
            } else {
                println!(
                    "profile '{}': '{name}' pull requests' CI also runs: {}; the boss's `plan checks` says whether steps leave them to it",
                    profile.name,
                    ci_checks.join(", ")
                );
            }
        }
        ShareCommand::Reviews {
            repo,
            state,
            requesters,
            engine,
            model,
            approve,
            never_approve,
            max_lines,
            per_hour,
            comment_only,
            confirm_person,
            profile,
        } => {
            use proofkin::pulls::peer_approve::{ApproveMode, ApprovePolicy, confirm_people};
            use proofkin::pulls::peer_review::{PeerReviewer as _, ProfileReviewer, ReviewEngine};
            let profile = Profile::open(&profile.name)?;
            let on = state == "on";
            let engine = engine.as_deref().map(ReviewEngine::parse).transpose()?;
            let limits = !never_approve.is_empty() || max_lines.is_some() || per_hour.is_some();
            let approve = approve.as_deref().map(ApproveMode::parse).transpose()?;
            if !on && (approve.is_some() || limits || comment_only) {
                bail!(
                    "turning reviews off stops approving too: leave out --approve and its limits"
                );
            }
            if limits && approve.is_none_or(|mode| mode == ApproveMode::Off) {
                bail!("--never-approve, --max-lines and --per-hour go with --approve ask or auto");
            }
            if comment_only && approve != Some(ApproveMode::Auto) {
                bail!("--comment-only goes with --approve auto");
            }
            if let Some(mode) = approve {
                // Refused while this profile, its owner or the enterprise forbids it (#1209).
                profile.auto_approvals().check(mode)?;
            }
            let trust = profile.trust()?;
            let own = proofkin::trust::Own::of(&profile);
            let signed_in = ProfileReviewer::new(profile.clone(), None)
                .account()
                .is_some();
            let data = profile.data_folder();
            let (offer, _) =
                proofkin::shares::ShareStore::update(&profile.shares_path(), data, |shares| {
                    if approve == Some(ApproveMode::Auto) {
                        // Another person's agent: its approvals post with this account (#1209).
                        let people = shares.auto_for_other_people(&repo, &requesters, &trust, &own);
                        confirm_people(&people, &confirm_person, "--confirm-person {login}")?;
                    }
                    shares.set_reviews(&repo, on, &requesters, engine, model)?;
                    if let Some(mode) = approve {
                        let policy = ApprovePolicy {
                            mode,
                            never: never_approve
                                .iter()
                                .map(|g| g.trim().to_owned())
                                .filter(|g| !g.is_empty())
                                .collect(),
                            max_lines,
                            per_hour,
                            comment_only,
                        };
                        shares.set_approve(&repo, &requesters, policy)?;
                    }
                    Ok(shares
                        .reviews
                        .iter()
                        .find(|o| o.repo.eq_ignore_ascii_case(repo.trim()))
                        .cloned())
                })?;
            match &offer {
                Some(offer) => println!(
                    "profile '{}': reviews {}'s pull requests for {} ({}{})",
                    profile.name,
                    offer.repo,
                    offer.requesters.join(", "),
                    offer.engine.label(),
                    offer
                        .model
                        .as_deref()
                        .map(|m| format!(", {m}"))
                        .unwrap_or_default()
                ),
                None => println!(
                    "profile '{}': doesn't review {}'s pull requests for anyone",
                    profile.name,
                    repo.trim()
                ),
            }
            if let Some(offer) = &offer {
                let auto = profile.auto_approvals();
                for name in &offer.requesters {
                    let Some(policy) = offer.approve_for(name) else {
                        continue;
                    };
                    let how = match auto.effective(policy.mode) {
                        ApproveMode::Auto if policy.comment_only => {
                            "comments automatically, never approving (comment-only)"
                        }
                        mode => mode.describe(),
                    };
                    println!(
                        "  for {name}, it {how} (never: {}; at most {} changed lines, {} an hour)",
                        policy.never_approve().join(", "),
                        policy.max_lines(),
                        policy.per_hour()
                    );
                }
            }
            if on && !signed_in {
                println!(
                    "it reviews once this profile is signed in to GitHub: proofkin github login --gh-user <login> --profile {}",
                    profile.name
                );
            }
        }
        ShareCommand::ApproveAuto { state, profile } => {
            use proofkin::pulls::peer_approve::AutoApprove;
            let profile = Profile::open(&profile.name)?;
            if let Some(state) = state {
                let value = AutoApprove::parse(&state)?;
                profile.set_approve_auto(value)?;
                println!(
                    "profile '{}': this profile's setting: automatic approvals {}",
                    profile.name,
                    value.as_str()
                );
            }
            let profile = profile.reload()?;
            let Some(by) = profile.auto_approvals().forbidden_by else {
                println!(
                    "profile '{}': automatic approvals are allowed (share reviews --approve auto)",
                    profile.name
                );
                return Ok(());
            };
            println!(
                "profile '{}': automatic approvals are forbidden by {by}",
                profile.name
            );
            if profile.is_running() {
                println!(
                    "its running agent turns every `auto` into `ask`, with a notice in its feed"
                );
            } else {
                let (changed, _) = profile.update_shares(|shares| Ok(shares.forbid_auto()))?;
                for change in changed {
                    println!("  {change}");
                }
            }
        }
        ShareCommand::Remove { name, profile } => {
            let profile = Profile::open(&profile.name)?;
            profile.update_shares(|shares| {
                if !shares.remove(&name)? {
                    bail!("profile '{}' shares no folder named '{name}'", profile.name);
                }
                Ok(())
            })?;
            println!("profile '{}': stopped sharing '{name}'", profile.name);
        }
    }
    Ok(())
}

fn run_mcp(command: McpCommand) -> Result<()> {
    use proofkin::mcp::{
        ArgRule, Fill, McpServer, McpTemplate, parse_config, parse_pairs, server_name,
    };
    use proofkin::mcp_preset::McpPreset;
    use proofkin::shares::McpOffer;
    let tools_text = |tools: &[String]| {
        if tools.is_empty() {
            "all".to_owned()
        } else {
            tools.join(", ")
        }
    };
    match command {
        McpCommand::Add(args) => {
            let McpAddArgs {
                share,
                name,
                url,
                headers,
                sse,
                env,
                plugin,
                server,
                set,
                workiq,
                changes,
                azure_data_explorer,
                cluster_uri,
                preset_version,
                tools,
                allow_args,
                deny_arg_prefixes,
                deny_args,
                access,
                description,
                peers,
                yes,
                profile,
                command,
            } = *args;
            let profile = Profile::open(&profile.name)?;
            let before = profile
                .shares()?
                .get(&share)
                .and_then(|s| s.mcp.get(&name))
                .map(|s| s.peers.clone())
                .unwrap_or_default();
            let as_you = proofkin::shares::profile_mcp_as_you(&profile, &name, &peers, &before)?;
            confirm_as_you(&as_you, yes)?;
            let access = access.unwrap_or(if workiq {
                Access::ReadOnly
            } else {
                Access::Full
            });
            let arg_rules = allow_args
                .iter()
                .map(|def| ArgRule::parse_allow(def))
                .chain(
                    deny_arg_prefixes
                        .iter()
                        .map(|def| ArgRule::parse_deny_prefix(def)),
                )
                .chain(deny_args.iter().map(|def| ArgRule::parse_deny(def)))
                .collect::<Result<Vec<_>>>()?;
            let offer = McpOffer {
                share: share.clone(),
                name: name.clone(),
                access,
                tools,
                description: description.unwrap_or_default(),
                arg_rules,
                replace: true,
                peers,
            };
            let (server, _) = if workiq {
                profile.update_shares(|shares| {
                    shares.offer_mcp(&offer, |_| {
                        let mut server = McpServer::workiq(Vec::new());
                        server.changes = changes;
                        Ok(server)
                    })
                })?
            } else if azure_data_explorer {
                let preset = McpPreset::azure_data_explorer(
                    preset_version.as_deref(),
                    cluster_uri.as_deref(),
                )?;
                let server = preset.server(&offer.tools)?;
                profile.update_shares(|shares| shares.offer_mcp(&offer, |_| Ok(server)))?
            } else if let Some(plugin) = plugin {
                let store = profile.plugins();
                let p = store.get(&plugin)?;
                let template = p.pick_server(server.as_deref(), &name)?;
                let mut values = parse_pairs(&set, "value")?;
                values_from_env(&p.mcp[&template], &mut values);
                profile.update_shares(|shares| {
                    shares.offer_mcp(&offer, |folder| {
                        store.instantiate(&plugin, &template, folder, &values)
                    })
                })?
            } else {
                let mut server = match (url, command.split_first()) {
                    (Some(url), None) => McpServer::remote(url, sse),
                    (None, Some((cmd, args))) => McpServer::local(cmd.clone(), args.to_vec()),
                    (Some(_), Some(_)) => {
                        bail!("give either --url or a command after --, not both")
                    }
                    (None, None) => bail!(
                        "give the server's command after -- (local), its --url (remote) or --plugin"
                    ),
                };
                server.env = parse_pairs(&env, "variable")?;
                server.headers = parse_pairs(&headers, "header")?;
                profile.update_shares(|shares| shares.offer_mcp(&offer, |_| Ok(server)))?
            };
            println!(
                "profile '{}': tasks in '{share}' with at least {access} access may use MCP server '{name}' ({}); tools: {}. {}",
                profile.name,
                server.describe(),
                tools_text(&server.tools),
                if server.workiq {
                    format!(
                        "Its owner's tasks ask for it with mcp={name} in a plan step, and peers' tasks once you grant them --m365-tools; it needs this profile's Work IQ sign-in (or its owner's, for a digital worker)."
                    )
                } else {
                    format!("Peers ask for it with mcp={name} in a plan step.")
                }
            );
            print_rules(&format!("{share}/{name}"), &server);
            print_peers(&format!("{share}/{name}"), &server);
            for sentence in &as_you {
                println!("  {sentence}");
            }
            if let Some(preset) = &server.preset {
                println!("  {:<20} preset: {preset}", format!("{share}/{name}"));
                println!(
                    "It runs here with your Azure sign-in (Azure CLI, VS Code, Azure PowerShell or Windows SSO), so tasks' calls get your access to the clusters (Viewer or more on a database to read it), and needs Node.js 18+ for npx: `proofkin doctor` checks both. Claude and Copilot tasks can use it; Codex tasks can't (it has argument rules)."
                );
            }
        }
        McpCommand::Import {
            file,
            share,
            servers,
            set,
            access,
            replace,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let text = read_input(&file)?;
            let config: serde_json::Value =
                serde_json::from_str(text.trim_start_matches('\u{feff}'))
                    .with_context(|| format!("{} isn't valid JSON", file.display()))?;
            let (mut found, notes) = parse_config(&config, &Default::default())?;
            for note in &notes {
                println!("  note: {note}");
            }
            let chosen: Vec<(String, McpTemplate)> = if servers.is_empty() {
                found.into_iter().collect()
            } else {
                let all = found.keys().cloned().collect::<Vec<_>>().join(", ");
                servers
                    .iter()
                    .map(|s| {
                        found.remove(s).map(|t| (s.clone(), t)).with_context(|| {
                            format!("{} has no server '{s}' (it has: {all})", file.display())
                        })
                    })
                    .collect::<Result<_>>()?
            };
            if chosen.is_empty() {
                bail!("{} has no servers to offer", file.display());
            }
            let mut values = parse_pairs(&set, "value")?;
            for (_, template) in &chosen {
                values_from_env(template, &mut values);
            }
            let (offered, _) = profile.update_shares(|shares| {
                let mut offered = Vec::new();
                for (original, template) in &chosen {
                    let offer = McpOffer {
                        share: share.clone(),
                        name: server_name(original),
                        access,
                        tools: Vec::new(),
                        description: String::new(),
                        arg_rules: Vec::new(),
                        replace,
                        peers: Vec::new(),
                    };
                    let server = shares
                        .offer_mcp(&offer, |folder| {
                            template.instantiate(&Fill {
                                plugin_root: None,
                                data_dir: None,
                                folder,
                                values: &values,
                            })
                        })
                        .with_context(|| format!("server '{original}'"))?;
                    offered.push((offer.name, server));
                }
                Ok(offered)
            })?;
            for (name, server) in offered {
                println!(
                    "profile '{}': '{share}' offers MCP server '{name}' ({}) to tasks with at least {access} access; tools: {}",
                    profile.name,
                    server.describe(),
                    tools_text(&server.tools)
                );
                print_rules(&format!("{share}/{name}"), &server);
            }
        }
        McpCommand::List { profile } => {
            let profile = Profile::open(&profile.name)?;
            for share in profile.shares()?.shares {
                for (name, server) in &share.mcp {
                    let state = match (server.paused, server.plugin_off) {
                        (_, true) => "  [plugin off]",
                        (true, _) => "  [paused]",
                        _ => "",
                    };
                    println!(
                        "  {:<20} {}+ access, tools: {}  {}{}{state}",
                        format!("{}/{name}", share.name),
                        server.access,
                        tools_text(&server.tools).replace(", ", ","),
                        server.describe(),
                        server
                            .from
                            .as_ref()
                            .map(|f| format!("  (plugin {}: {})", f.plugin, f.server))
                            .unwrap_or_default(),
                    );
                    if !server.description.is_empty() {
                        println!("  {:<20} {}", "", server.description);
                    }
                    if let Some(preset) = &server.preset {
                        println!("  {:<20} preset: {preset}", "");
                    }
                    print_rules("", server);
                    print_peers("", server);
                }
            }
        }
        McpCommand::Pause {
            share,
            name,
            profile,
        } => set_mcp_paused(&share, &name, &profile.name, true)?,
        McpCommand::Resume {
            share,
            name,
            profile,
        } => set_mcp_paused(&share, &name, &profile.name, false)?,
        McpCommand::Peers {
            share,
            name,
            peers,
            add,
            none,
            yes,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let server = profile
                .shares()?
                .get(&share)
                .with_context(|| format!("no share named '{share}'"))?
                .mcp
                .get(&name)
                .cloned()
                .with_context(|| format!("'{share}' offers no MCP server named '{name}'"))?;
            if peers.is_empty() && !none {
                print_peers(&format!("{share}/{name}"), &server);
                return Ok(());
            }
            let named: Vec<String> = if add {
                server.peers.iter().cloned().chain(peers).collect()
            } else {
                peers
            };
            let as_you =
                proofkin::shares::profile_mcp_as_you(&profile, &name, &named, &server.peers)?;
            confirm_as_you(&as_you, yes)?;
            let (server, _) = profile.update_shares(|shares| {
                shares.set_mcp_peers(&share, &name, &named)?;
                Ok(shares.get(&share).and_then(|s| s.mcp.get(&name)).cloned())
            })?;
            println!(
                "profile '{}': MCP server '{name}' in '{share}' (a running agent applies it within seconds)",
                profile.name
            );
            if let Some(server) = server {
                print_peers(&format!("{share}/{name}"), &server);
            }
            for sentence in &as_you {
                println!("  {sentence}");
            }
        }
        McpCommand::Remove {
            share,
            name,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            profile.update_shares(|shares| {
                if !shares.remove_mcp(&share, &name)? {
                    bail!("folder '{share}' offers no MCP server named '{name}'");
                }
                Ok(())
            })?;
            println!(
                "profile '{}': '{share}' no longer offers MCP server '{name}' (a running agent stops offering it within seconds)",
                profile.name
            );
        }
    }
    Ok(())
}

/// Prints a server's argument rules, one a line, as its owner gives them.
fn print_rules(label: &str, server: &proofkin::mcp::McpServer) {
    for rule in &server.arg_rules {
        println!("  {label:<20} rule: {rule}");
    }
}

/// Prints who may use a server, which runs as its owner.
fn print_peers(label: &str, server: &proofkin::mcp::McpServer) {
    if server.peers.is_empty() {
        println!(
            "  {label:<20} used by: your own peers only (name other people's with `mcp peers`)"
        );
    } else {
        println!(
            "  {label:<20} used by: your own peers, and as you by {}",
            server.peers.join(", ")
        );
    }
}

/// Without `yes`, prints what other people's peers would get as the owner and stops, so
/// nothing changes until the owner confirms with --yes.
fn confirm_as_you(sentences: &[String], yes: bool) -> Result<()> {
    if sentences.is_empty() || yes {
        return Ok(());
    }
    println!("This would let other people's peers act with your accounts:");
    for sentence in sentences {
        println!("  {sentence}");
    }
    bail!("nothing changed: run the same command with --yes to confirm")
}

/// Fills values a server template needs, not given with --set, from environment
/// variables of the same name.
fn values_from_env(
    template: &proofkin::mcp::McpTemplate,
    values: &mut std::collections::BTreeMap<String, String>,
) {
    for input in &template.inputs {
        if !values.contains_key(&input.name)
            && let Ok(value) = std::env::var(&input.name)
            && !value.is_empty()
        {
            println!("  using {} from the environment", input.name);
            values.insert(input.name.clone(), value);
        }
    }
}

fn set_mcp_paused(share: &str, name: &str, profile: &str, paused: bool) -> Result<()> {
    let profile = Profile::open(profile)?;
    profile.update_shares(|shares| {
        shares.edit_mcp(share, name, |server| {
            server.paused = paused;
            Ok(())
        })
    })?;
    println!(
        "profile '{}': MCP server '{name}' in '{share}' is {}",
        profile.name,
        if paused {
            "paused (offered to no task)"
        } else {
            "offered again"
        }
    );
    Ok(())
}

async fn run_plugin(command: PluginCommand) -> Result<()> {
    use proofkin::plugins::{Inspection, Source, display_source, fetch, inspect};
    let print_changes = |lines: &[String]| {
        for line in lines {
            println!("  {line}");
        }
    };
    match command {
        PluginCommand::Add {
            source,
            plugin,
            sha256,
            rename,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let store = profile.plugins();
            let creds = profile.github().ok();
            let parsed = Source::parse(&source)?.with_sha256(sha256.as_deref())?;
            let fetched = fetch(&parsed, &store.staging(), creds.as_ref()).await?;
            let entry = match inspect(&fetched.root)? {
                Inspection::Plugin(_) if plugin.is_some() => {
                    let shown = display_source(&source);
                    bail!("{shown} is a plugin, not a marketplace: leave out --plugin")
                }
                Inspection::Plugin(_) => None,
                Inspection::Marketplace { name, plugins } => {
                    let Some(pick) = plugin else {
                        println!("{source} is the marketplace '{name}'. Its plugins:");
                        for e in &plugins {
                            println!("  {:<24} {}", e.name, e.description);
                        }
                        bail!("pick one: proofkin plugin add {source} --plugin NAME");
                    };
                    let entry = plugins
                        .iter()
                        .find(|e| e.name == pick)
                        .with_context(|| format!("marketplace '{name}' has no plugin '{pick}'"))?;
                    Some(
                        fetched
                            .entry(entry, &store.staging(), creds.as_ref())
                            .await?,
                    )
                }
            };
            let installed = store.install(entry.as_ref().unwrap_or(&fetched), rename.as_deref())?;
            print_plugin(&installed, &profile)?;
            println!(
                "\nprofile '{}': imported plugin '{}'. Nothing in it ran.",
                profile.name, installed.name
            );
            if let Some((server, _)) = installed.mcp.iter().next() {
                println!(
                    "Offer its MCP servers in a shared folder: proofkin mcp add <folder> {server} --plugin {} [--set NAME=VALUE]",
                    installed.name
                );
            }
        }
        PluginCommand::Discover {
            intent,
            types,
            top,
            profile,
        } => {
            use proofkin::workiq::{catalog::Catalog, context::client_for_profile};
            if intent.trim().is_empty() || intent.chars().count() > 1_000 {
                bail!("intent must be 1 to 1,000 characters and not blank");
            }
            let profile = Profile::open(&profile.name)?;
            let client = client_for_profile(&profile)?;
            let types: Vec<&str> = types.into_iter().map(CatalogType::media_type).collect();
            let catalog = Catalog::read(&client.discover(&intent, &types, top).await?)?;
            print!("{}", catalog.listing(&intent, &profile.name));
        }
        PluginCommand::List { profile } => {
            let profile = Profile::open(&profile.name)?;
            let plugins = profile.plugins().list()?;
            if plugins.is_empty() {
                println!(
                    "profile '{}' has no plugins: proofkin plugin add <source>",
                    profile.name
                );
            }
            for p in plugins {
                println!(
                    "  {:<20} {:<10} {:<4} {} skills, {} MCP servers  {}",
                    p.name,
                    if p.version.is_empty() {
                        "-"
                    } else {
                        &p.version
                    },
                    if p.enabled { "on" } else { "off" },
                    p.skills.len(),
                    p.mcp.len(),
                    display_source(&p.source)
                );
            }
        }
        PluginCommand::Show { name, profile } => {
            let profile = Profile::open(&profile.name)?;
            print_plugin(&profile.plugins().get(&name)?, &profile)?;
        }
        PluginCommand::Update { name, profile } => {
            let profile = Profile::open(&profile.name)?;
            let store = profile.plugins();
            let old = store.get(&name)?;
            let creds = profile.github().ok();
            let fetched = fetch(
                &Source::parse(&old.source)?,
                &store.staging(),
                creds.as_ref(),
            )
            .await?;
            let ((plugin, changes), _) =
                profile.update_shares(|shares| store.update(&name, &fetched, shares))?;
            println!(
                "profile '{}': updated plugin '{}':",
                profile.name, plugin.name
            );
            print_changes(&changes.lines);
        }
        PluginCommand::Enable { name, profile } => set_plugin_enabled(&name, &profile.name, true)?,
        PluginCommand::Disable { name, profile } => {
            set_plugin_enabled(&name, &profile.name, false)?
        }
        PluginCommand::Remove { name, profile } => {
            let profile = Profile::open(&profile.name)?;
            let store = profile.plugins();
            let (changes, _) = profile.update_shares(|shares| store.remove(&name, shares))?;
            println!("profile '{}': removed plugin '{name}'", profile.name);
            print_changes(&changes.lines);
        }
    }
    Ok(())
}

fn set_plugin_enabled(name: &str, profile: &str, enabled: bool) -> Result<()> {
    let profile = Profile::open(profile)?;
    let store = profile.plugins();
    let (changes, _) = profile.update_shares(|shares| store.set_enabled(name, enabled, shares))?;
    println!(
        "profile '{}': plugin '{name}' is {}",
        profile.name,
        if enabled {
            "on"
        } else {
            "off: its skills and MCP servers no longer apply"
        }
    );
    for line in changes.lines {
        println!("  {line}");
    }
    Ok(())
}

/// Prints what plugin `p` contains and where its MCP servers are offered.
fn print_plugin(p: &proofkin::plugins::Plugin, profile: &Profile) -> Result<()> {
    println!(
        "{} {}({}, {})",
        p.name,
        if p.version.is_empty() {
            String::new()
        } else {
            format!("{} ", p.version)
        },
        p.format,
        if p.enabled { "on" } else { "off" }
    );
    if !p.description.is_empty() {
        println!("  {}", p.description);
    }
    println!(
        "  from {}{}",
        proofkin::plugins::display_source(&p.source),
        p.commit
            .as_deref()
            .map(|c| format!(" at {}", &c[..c.len().min(12)]))
            .unwrap_or_default()
    );
    if !p.skills.is_empty() {
        println!("  skills (use with skill=NAME in a plan step):");
        for s in &p.skills {
            println!("    {:<24} {}", s.name, s.description);
        }
    }
    if !p.agents.is_empty() {
        println!("  agents (use with agent=NAME in a plan step):");
        for a in &p.agents {
            println!("    {:<24} {}", a.name, a.description);
            for (what, names) in [("skills", &a.skills), ("MCP servers", &a.mcp)] {
                if !names.is_empty() {
                    println!("    {:<24} {what}: {}", "", names.join(", "));
                }
            }
        }
    }
    if !p.mcp.is_empty() {
        let shares = profile.shares()?;
        println!(
            "  MCP servers (offer one with: mcp add <folder> <name> --plugin {}):",
            p.name
        );
        for (name, t) in &p.mcp {
            println!("    {:<24} {}", name, t.describe());
            if !t.inputs.is_empty() {
                let needs: Vec<String> = t
                    .inputs
                    .iter()
                    .map(|i| {
                        format!(
                            "{}{}{}",
                            i.name,
                            if i.secret { " (secret)" } else { "" },
                            i.default
                                .as_deref()
                                .map(|d| format!(" [default {d}]"))
                                .unwrap_or_default()
                        )
                    })
                    .collect();
                println!("    {:<24} needs: {}", "", needs.join(", "));
            }
            for share in &shares.shares {
                for (offered, def) in &share.mcp {
                    if def
                        .from
                        .as_ref()
                        .is_some_and(|f| f.plugin == p.name && &f.server == name)
                    {
                        println!(
                            "    {:<24} offered in '{}' as {offered}{}",
                            "",
                            share.name,
                            if def.paused { " (paused)" } else { "" }
                        );
                    }
                }
            }
        }
    }
    for note in &p.notes {
        println!("  note: {note}");
    }
    Ok(())
}

async fn change_peer_state(args: PeerStateArgs, state: ControlState) -> Result<()> {
    let profile = Profile::open(&args.profile.name)?;
    if state == ControlState::Paused && !profile.is_running() {
        let name = profile.set_peer_paused(&args.peer, true)?;
        println!("{}", proofkin::agent::PauseSource::You.notice(&name, true));
        return Ok(());
    }
    let status = Agent::request_running_peer_control(&profile, &args.peer, state, args.now).await?;
    println!(
        "{}",
        proofkin::agent::describe_control_status(&args.peer, state, &status)
    );
    Ok(())
}

/// `ms` (unix milliseconds) as this machine's local date and time, to the minute.
fn local_time(ms: u64) -> String {
    i64::try_from(ms)
        .ok()
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|at| {
            at.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "at an unknown time".to_owned())
}

async fn run_peers(command: PeersCommand) -> Result<()> {
    match command {
        PeersCommand::Id { profile } => {
            let profile = Profile::open(&profile.name)?;
            let new = profile.identity_file().is_none() && !profile.exists()?;
            let key = profile.identity()?;
            if new {
                eprintln!(
                    "note: '{0}' is a new profile; it got its identity just now (a typo? remove it with: proofkin profile delete {0})",
                    profile.name
                );
            }
            let ticket = Ticket {
                name: profile.name.clone(),
                addr: key.public().into(),
            };
            println!(
                "profile '{}'\n  endpoint id: {}",
                profile.name,
                key.public()
            );
            println!("  ticket:      {}", ticket.encode());
            println!(
                "Give the ticket to peers (they run: proofkin peers allow <ticket>). A running"
            );
            println!("agent prints a fuller ticket with its current addresses (/ticket).");
        }
        PeersCommand::Allow {
            target,
            profile,
            name,
            delegate,
            tasks_per_hour,
            access,
            other_person,
            no_other_person,
            allow_shell,
            share,
            m365,
            m365_tools,
            github,
            no_github,
            own,
            not_own,
            agents,
            no_agents,
            yes,
        } => {
            let profile = Profile::open(&profile.name)?;
            let owners = proofkin::trust::Own::of(&profile);
            if let Some(bad) = agents
                .iter()
                .flatten()
                .find(|a| proofkin::profile::validate_name(a).is_err())
            {
                bail!("{bad:?} isn't a factory agent's name");
            }
            let grant = m365
                .as_deref()
                .map(|spec| proofkin::M365Grant::parse(spec, m365_tools))
                .transpose()?;
            let github = github
                .map(|login| {
                    let login = login.trim().trim_start_matches('@').to_owned();
                    if proofkin::github::login_ok(&login) {
                        Ok(login)
                    } else {
                        Err(anyhow::anyhow!("{login:?} isn't a GitHub login"))
                    }
                })
                .transpose()?;
            let ticket = Ticket::parse(&target)?;
            let name = name
                .or_else(|| Some(ticket.name.clone()).filter(|n| !n.is_empty()))
                .context("a bare endpoint id has no name; pass --name")?;
            proofkin::profile::validate_name(&name).context("invalid peer name")?;
            if ticket.addr.id == profile.identity()?.public() {
                bail!("that is this profile's own id");
            }
            let shared = profile.shares()?;
            if let Some(missing) = share.iter().find(|s| shared.get(s).is_none()) {
                bail!(
                    "profile '{}' shares no folder named '{missing}'; add it first: proofkin share add {missing} <folder> --profile {}",
                    profile.name,
                    profile.name
                );
            }
            // Another person's peer gets a linked repository's folder only if the GitHub
            // account it proved may read the repository (#1207).
            let repo_notes = if delegate {
                let mut trust = profile.trust()?;
                // A peer this marks as another person's is checked like one.
                let other = if other_person || no_other_person {
                    other_person
                } else {
                    trust.other_person_of(&ticket.addr.id, &name)
                };
                trust.set_other_person(ticket.addr.id, other);
                let before = trust
                    .get(&ticket.addr.id)
                    .filter(|p| p.can_delegate)
                    .map(|p| p.shares.clone())
                    .unwrap_or_default();
                let repos = proofkin::github::RepoStore::load(&profile.repos_path())?;
                proofkin::repo_access::RepoAccess::for_profile(&profile)
                    .check_grant(
                        &trust,
                        &ticket.addr.id,
                        &name,
                        &before,
                        &share,
                        &shared,
                        &repos.repos,
                    )
                    .await
                    .map_err(anyhow::Error::msg)?
            } else {
                Vec::new()
            };
            let ((m365_note, github_note, agents_note, chosen), _) =
                profile.update_trust(|trust| {
                    let other = if other_person || no_other_person {
                        other_person
                    } else {
                        trust.other_person_of(&ticket.addr.id, &name)
                    };
                    // Another person's peer gets least privilege unless chosen otherwise.
                    let defaults = DefaultGrant::for_peer(other);
                    let access = if delegate {
                        access.unwrap_or(defaults.access)
                    } else {
                        Access::ReadOnly
                    };
                    let tasks_per_hour = tasks_per_hour.unwrap_or(defaults.tasks_per_hour);
                    if needs_shell_consent(access, other) && !allow_shell {
                        bail!("{SHELL_CONSENT} (--allow-shell)");
                    }
                    let own = if own {
                        true
                    } else if not_own {
                        false
                    } else {
                        trust.own_of(&ticket.addr.id, &name)
                    };
                    let m365 = match grant {
                        Some(grant) => grant,
                        None => trust.m365_of(&ticket.addr.id, &name),
                    };
                    let m365_note = m365
                        .as_ref()
                        .map(|g| format!("; Microsoft 365 {}", g.describe()))
                        .unwrap_or_default();
                    let github = match github {
                        Some(login) => Some(login),
                        None if no_github => None,
                        None => trust.github_of(&ticket.addr.id, &name),
                    };
                    let github_note = github
                        .as_deref()
                        .map(|g| format!("; GitHub account {g}"))
                        .unwrap_or_default();
                    let agents = match agents {
                        Some(mut list) => {
                            list.sort();
                            list.dedup();
                            list
                        }
                        None if no_agents => Vec::new(),
                        None => trust.agents_of(&ticket.addr.id, &name),
                    };
                    let agents_note = if agents.is_empty() {
                        String::new()
                    } else {
                        format!("; factory agents {}", agents.join(","))
                    };
                    let peer = TrustedPeer {
                        name: name.clone(),
                        id: ticket.addr.id,
                        addrs: ticket.addr.addrs,
                        can_delegate: delegate,
                        can_upgrade: trust.get(&ticket.addr.id).is_some_and(|p| p.can_upgrade),
                        can_control: trust.get(&ticket.addr.id).is_some_and(|p| p.can_control),
                        paused: false,
                        tasks_per_hour,
                        access,
                        shares: share.clone(),
                        m365,
                        own,
                        github,
                        agents,
                    };
                    let before = trust
                        .replaced(&ticket.addr.id, &name)
                        .map(|b| (b, trust.owns(&owners, &b.id)));
                    let as_you = peer.m365_as_you(trust.owns_entry(&owners, &peer, other), before);
                    if let Some(sentence) = as_you.as_deref().filter(|_| !yes) {
                        bail!(
                            "this would let another person's peer act with your account: {sentence}. \
                             Nothing changed: run the same command with --yes to confirm"
                        );
                    }
                    trust.allow(peer);
                    trust.set_other_person(ticket.addr.id, other);
                    Ok((
                        m365_note,
                        github_note,
                        agents_note,
                        (other, access, tasks_per_hour, as_you),
                    ))
                })?;
            let (other, access, tasks_per_hour, as_you) = chosen;
            let rights = if delegate {
                format!(
                    "may delegate up to {tasks_per_hour} tasks/hour with {access} access in: {}",
                    share.join(", ")
                )
            } else {
                "chat only, may not delegate".into()
            };
            let rights = if other {
                format!("another person's peer, {rights}")
            } else {
                rights
            };
            println!(
                "profile '{}': allowed {name} ({}), {rights}{m365_note}{github_note}{agents_note}",
                profile.name,
                ticket.addr.id.fmt_short()
            );
            if let Some(sentence) = as_you {
                println!("  {sentence}");
            }
            for note in repo_notes {
                println!("  {note}");
            }
        }
        PeersCommand::Ignore { id, profile } => {
            let id = id
                .parse::<iroh::EndpointId>()
                .map_err(|_| anyhow::anyhow!("not a full endpoint id: {id}"))?;
            let profile = Profile::open(&profile.name)?;
            profile.update_trust(|trust| {
                trust.ignore(id);
                Ok(())
            })?;
            println!("profile '{}': ignored {id}", profile.name);
        }
        PeersCommand::List { profile } => {
            let profile = Profile::open(&profile.name)?;
            let advertised = profile.peer_pause_reports()?;
            let trust = profile.trust()?;
            let owners = proofkin::trust::Own::of(&profile);
            if trust.peers.is_empty() {
                println!("profile '{}' has no allowlisted peers", profile.name);
            }
            for entry in &trust.peers {
                // A peer paused until it proves its GitHub account again keeps the grants
                // its owner gave it: they are listed.
                let p = trust.unheld(&entry.id).unwrap_or_else(|| entry.clone());
                let rights = if p.can_delegate {
                    format!(
                        "delegate <= {}/h, {}, folders: {}",
                        p.tasks_per_hour,
                        p.access,
                        p.shares.join(",")
                    )
                } else {
                    "no delegation".into()
                };
                let m365 = match &p.m365 {
                    Some(g) => format!("; Microsoft 365 {}", g.describe()),
                    None => String::new(),
                };
                let proven = match trust.proven_account(&p.id) {
                    Some(proven) => format!(
                        "; GitHub {} proven {}{}",
                        proven.account(),
                        local_time(proven.proven_ms),
                        // The account is one of the owner's, and makes the peer theirs.
                        if trust.owns(&owners, &p.id) && trust.proved_own_account(&owners, &p.id) {
                            " (yours)"
                        } else {
                            ""
                        }
                    ),
                    None => "; no proven GitHub account".to_owned(),
                };
                let typed = match &p.github {
                    Some(g) if trust.typed_disagrees(&p.id) => {
                        format!("; typed GitHub {g} disagrees with the proof and isn't used")
                    }
                    Some(g) if trust.proven_account(&p.id).is_none() => {
                        format!("; typed GitHub {g} (not used until it proves it)")
                    }
                    _ => String::new(),
                };
                let agents = if p.agents.is_empty() {
                    String::new()
                } else {
                    format!("; factory agents {}", p.agents.join(","))
                };
                let upgrades = if p.can_upgrade { "on" } else { "off" };
                let own = if p.own { "; your own" } else { "" };
                let scope = trust
                    .control_scopes
                    .get(&p.id.to_string())
                    .copied()
                    .unwrap_or_default();
                let control = match (p.can_control, scope.is_all()) {
                    (false, _) => "off".to_owned(),
                    (true, true) => "on".to_owned(),
                    (true, false) => format!("on ({})", scope.describe()),
                };
                let pause = match (p.paused, advertised.contains(&p.id)) {
                    (true, true) => "; paused by you and by its owner",
                    (true, false) => "; paused by you",
                    (false, true) => "; paused by its owner",
                    (false, false) => "",
                };
                let held = match trust.hold_of(&p.id) {
                    Some(hold) => format!(
                        "; paused since {} until it proves its GitHub account again: {}",
                        local_time(hold.since_ms),
                        hold.reason
                    ),
                    None => String::new(),
                };
                let person = match (
                    trust.others.contains(&p.id),
                    trust.machine_readings.contains(&p.id),
                ) {
                    (true, true) => "; another person's peer; gets this machine's readings",
                    (true, false) => "; another person's peer",
                    (false, _) => "",
                };
                println!(
                    "  {:<16} {}  {rights}; upgrades {upgrades}; control {control}{m365}{proven}{typed}{agents}{own}{pause}{held}{person}",
                    p.name, p.id
                );
            }
            for id in trust.ignored {
                println!("  {:<16} {id}", "ignored");
            }
        }
        PeersCommand::Pause(args) => change_peer_state(args, ControlState::Paused).await?,
        PeersCommand::Online(args) => change_peer_state(args, ControlState::Online).await?,
        PeersCommand::Offline(args) => change_peer_state(args, ControlState::Offline).await?,
        PeersCommand::Resume { peer, profile } => {
            let name = Profile::open(&profile.name)?.set_peer_paused(&peer, false)?;
            println!("{}", proofkin::agent::PauseSource::You.notice(&name, false));
        }
        PeersCommand::Control {
            peer,
            setting,
            availability,
            limits,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let enabled = setting == Switch::On;
            let scope = if availability || limits {
                proofkin::protocol::ControlScope {
                    availability,
                    limits,
                }
            } else {
                proofkin::protocol::ControlScope::default()
            };
            let (name, _) = profile.update_trust(|trust| {
                let entry = trust
                    .peers
                    .iter_mut()
                    .find(|p| p.name == peer || p.id.to_string() == peer)
                    .with_context(|| {
                        format!("no allowlisted peer {peer} in profile '{}'", profile.name)
                    })?;
                entry.can_control = enabled;
                let (id, name) = (entry.id, entry.name.clone());
                trust.set_control_scope(&id, scope);
                Ok(name)
            })?;
            if enabled {
                profile.release_online_choice()?;
            }
            let state = if !enabled {
                "off".to_owned()
            } else if scope.is_all() {
                "on".to_owned()
            } else {
                format!("on ({})", scope.describe())
            };
            println!("profile '{}': control from {name} is {state}", profile.name);
        }
        PeersCommand::Upgrades {
            peer,
            setting,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let enabled = setting == Switch::On;
            let (name, _) = profile.update_trust(|trust| {
                let entry = trust
                    .peers
                    .iter_mut()
                    .find(|p| p.name == peer || p.id.to_string() == peer)
                    .with_context(|| {
                        format!("no allowlisted peer {peer} in profile '{}'", profile.name)
                    })?;
                entry.can_upgrade = enabled;
                Ok(entry.name.clone())
            })?;
            let state = if enabled { "on" } else { "off" };
            println!(
                "profile '{}': upgrades from {name} are {state}",
                profile.name
            );
        }
        PeersCommand::Own {
            peer,
            setting,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let own = setting == Switch::On;
            let (name, _) = profile.update_trust(|trust| {
                let id = trust
                    .peers
                    .iter()
                    .find(|p| p.name == peer || p.id.to_string() == peer)
                    .map(|p| p.id);
                id.and_then(|id| trust.set_own(&id, own)).with_context(|| {
                    format!("no allowlisted peer {peer} in profile '{}'", profile.name)
                })
            })?;
            if own {
                println!(
                    "profile '{}': {name} is one of your own peers: it gets your linked \
                     repositories' folders without a GitHub check",
                    profile.name
                );
            } else {
                println!(
                    "profile '{}': {name} isn't marked as one of your own peers: unless it \
                     proved your GitHub account, it gets a linked repository's folder only if \
                     the GitHub account it proved can read the repository",
                    profile.name
                );
            }
            println!(
                "A running agent checks {name}'s next task with it at once; {name} sees a folder \
                 it gets back once it reconnects or the agent restarts (the web UI's Change… \
                 does both at once)."
            );
        }
        PeersCommand::MachineReadings {
            peer,
            setting,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let share = setting == Switch::On;
            let (name, _) = profile.update_trust(|trust| {
                let Some(entry) = trust
                    .peers
                    .iter()
                    .find(|p| p.name == peer || p.id.to_string() == peer)
                else {
                    bail!("no allowlisted peer {peer} in profile '{}'", profile.name);
                };
                let (id, name) = (entry.id, entry.name.clone());
                if !trust.is_other_person(&id) {
                    bail!("{name} is your own peer: it gets this machine's readings already");
                }
                trust.set_machine_readings(id, share);
                Ok(name)
            })?;
            if share {
                println!(
                    "profile '{}': {name} gets this machine's readings and their last hour",
                    profile.name
                );
            } else {
                println!(
                    "profile '{}': {name} gets only this agent's free task slots and whether it \
                     has room, not this machine's readings",
                    profile.name
                );
            }
            println!(
                "A running agent uses it once it restarts (the web UI's Change… sets it at once)."
            );
        }
        PeersCommand::Upgrade { peer, profile } => {
            let profile = Profile::open(&profile.name)?;
            Agent::request_running_peer_upgrade(&profile, &peer).await?;
            println!("Asked {peer} to upgrade; see the agent's feed for its answer.");
        }
        PeersCommand::Limits {
            peer,
            limits,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let now =
                Agent::request_running_peer_limits(&profile, &peer, limits.change(), limits.reset)
                    .await?;
            println!("{peer}: {}", now.summary());
        }
        PeersCommand::Github {
            peer,
            login,
            off: _,
            yes,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let owners = proofkin::trust::Own::of(&profile);
            let account = login
                .map(|login| {
                    let login = login.trim().trim_start_matches('@').to_owned();
                    if proofkin::github::login_ok(&login) {
                        Ok(login)
                    } else {
                        Err(anyhow::anyhow!("{login:?} isn't a GitHub login"))
                    }
                })
                .transpose()?;
            let (name, _) = profile.update_trust(|trust| {
                let missing =
                    || format!("no allowlisted peer {peer} in profile '{}'", profile.name);
                let id = trust
                    .peers
                    .iter()
                    .find(|p| p.name == peer || p.id.to_string() == peer)
                    .map(|p| p.id)
                    .with_context(missing)?;
                // A typed login makes no peer the owner's own (#1325): typing one changes
                // whose it is shown as, not whose it is.
                let owned = trust.owns(&owners, &id);
                let entry = trust
                    .peers
                    .iter_mut()
                    .find(|p| p.id == id)
                    .with_context(missing)?;
                let before = entry.clone();
                entry.github = account.clone();
                if let Some(sentence) = entry
                    .m365_as_you(owned, Some((&before, owned)))
                    .filter(|_| !yes)
                {
                    bail!(
                        "this would let another person's peer act with your account: {sentence}. \
                         Nothing changed: run the same command with --yes to confirm"
                    );
                }
                Ok(entry.name.clone())
            })?;
            match account {
                Some(login) => println!(
                    "profile '{}': the GitHub login typed for {name} is {login}; pull request steps ask the account {name} proves, and flag a typed one that disagrees (proofkin peers verify {name})",
                    profile.name
                ),
                None => println!(
                    "profile '{}': forgot the GitHub login typed for {name}",
                    profile.name
                ),
            }
            println!(
                "A running agent uses it once it restarts (the web UI's Change… sets it at once)."
            );
        }
        PeersCommand::Usage { profile } => {
            let profile = Profile::open(&profile.name)?;
            let ledger = proofkin::peer_usage::Ledger::load(&profile.peer_usage_path())?;
            // Peers that may delegate, and those whose tasks it still has records of.
            let mut peers: Vec<(String, String)> = profile
                .trust()?
                .peers
                .into_iter()
                .filter(|p| p.can_delegate || ledger.requester(&p.id).is_some())
                .map(|p| (p.name, p.id.to_string()))
                .collect();
            for (id, requester) in &ledger.peers {
                if !peers.iter().any(|(_, known)| known == id) {
                    let name = match requester.name.as_str() {
                        "" => "a peer no longer on the allowlist".to_owned(),
                        name => format!("{name} (no longer on the allowlist)"),
                    };
                    peers.push((name, id.clone()));
                }
            }
            if peers.is_empty() {
                println!(
                    "profile '{}': no peer may delegate tasks to it",
                    profile.name
                );
            } else {
                println!(
                    "profile '{}': what peers' tasks used of its model accounts",
                    profile.name
                );
            }
            peers.sort();
            let today = proofkin::peer_usage::today();
            for (name, id) in peers {
                let requester = ledger.peers.get(&id).cloned().unwrap_or_default();
                println!("  {name}  {}", id.chars().take(10).collect::<String>());
                println!("    today         {}", requester.on(today).describe());
                println!("    this month    {}", requester.month_to(today).describe());
                println!("    last 7 days   {}", requester.week_to(today).describe());
                println!("    caps          {}", requester.caps.describe());
            }
        }
        PeersCommand::Caps {
            peer,
            tasks_per_day,
            tasks_per_month,
            tokens_per_day,
            tokens_per_month,
            requests_per_day,
            requests_per_month,
            off,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let entry = profile
                .trust()?
                .peers
                .into_iter()
                .find(|p| p.name == peer || p.id.to_string() == peer)
                .with_context(|| {
                    format!("no allowlisted peer {peer} in profile '{}'", profile.name)
                })?;
            let path = profile.peer_usage_path();
            let caps = proofkin::peer_usage::Caps {
                tasks_per_day,
                tasks_per_month,
                tokens_per_day,
                tokens_per_month,
                requests_per_day,
                requests_per_month,
            };
            if caps.is_empty() && !off {
                let set = proofkin::peer_usage::Ledger::load(&path)?
                    .requester(&entry.id)
                    .map(|requester| requester.caps)
                    .unwrap_or_default();
                println!(
                    "profile '{}': {}'s caps: {}",
                    profile.name,
                    entry.name,
                    set.describe()
                );
            } else {
                proofkin::peer_usage::set_caps(&path, &entry.id, &entry.name, caps)?;
                println!(
                    "profile '{}': {}'s caps: {}",
                    profile.name,
                    entry.name,
                    caps.describe()
                );
                println!("A running agent applies them to its next task.");
            }
        }
        PeersCommand::Remove { peer, profile } => {
            let profile = Profile::open(&profile.name)?;
            profile.update_trust(|trust| {
                if !trust.remove(&peer) {
                    bail!("no allowlisted peer {peer} in profile '{}'", profile.name);
                }
                Ok(())
            })?;
            println!("profile '{}': removed {peer}", profile.name);
        }
        PeersCommand::Verify { peer, profile } => {
            let profile = Profile::open(&profile.name)?;
            println!(
                "{}",
                Agent::request_running_account_check(&profile, &peer).await?
            );
        }
        PeersCommand::Mine {
            add,
            remove,
            profile,
        } => {
            use proofkin::trust::GithubAccount;
            let profile = Profile::open(&profile.name)?;
            let parse = |specs: &[String]| -> Result<Vec<GithubAccount>> {
                specs
                    .iter()
                    .map(|spec| {
                        GithubAccount::parse(spec.trim().trim_start_matches('@'))
                            .map_err(anyhow::Error::msg)
                    })
                    .collect()
            };
            let (add, remove) = (parse(&add)?, parse(&remove)?);
            let trust = if add.is_empty() && remove.is_empty() {
                profile.trust()?
            } else {
                let (_, trust) = profile.update_trust(|trust| {
                    for account in &remove {
                        let before = trust.own_accounts.len();
                        trust
                            .own_accounts
                            .retain(|own| !own.is(&account.host, &account.login));
                        if trust.own_accounts.len() == before {
                            bail!("{account} isn't one of your accounts");
                        }
                    }
                    for account in add {
                        if !trust
                            .own_accounts
                            .iter()
                            .any(|own| own.is(&account.host, &account.login))
                        {
                            trust.own_accounts.push(account);
                        }
                    }
                    Ok(())
                })?;
                trust
            };
            if trust.own_accounts.is_empty() {
                println!(
                    "profile '{}' lists none of your GitHub accounts",
                    profile.name
                );
            } else {
                println!("profile '{}': your GitHub accounts", profile.name);
            }
            for own in &trust.own_accounts {
                let machines: Vec<&str> = trust
                    .peers
                    .iter()
                    .filter(|p| {
                        !trust.is_held(&p.id)
                            && trust
                                .proven_account(&p.id)
                                .is_some_and(|proven| own.is(&proven.host, &proven.login))
                    })
                    .map(|p| p.name.as_str())
                    .collect();
                if machines.is_empty() {
                    println!("  {own}: no peer has proven it");
                } else {
                    println!("  {own}: proven by {}", machines.join(", "));
                }
            }
            let signed_in = profile.github_host().zip(profile.github_user());
            if let Some((host, login)) = signed_in
                && !trust.own_accounts.iter().any(|own| own.is(&host, &login))
            {
                println!(
                    "This profile signs in to GitHub as {host}/{login}, which is yours too: a peer that proves it is your own"
                );
            }
        }
        PeersCommand::Revoke { peer, profile } => {
            let profile = Profile::open(&profile.name)?;
            let (entry, _) = profile.update_trust(|trust| {
                let Some(entry) = trust
                    .peers
                    .iter()
                    .find(|p| p.name == peer || p.id.to_string() == peer)
                    .cloned()
                else {
                    bail!("no allowlisted peer {peer} in profile '{}'", profile.name);
                };
                trust.ignore(entry.id);
                Ok(entry)
            })?;
            println!(
                "profile '{}': dropped {} ({}); its key is ignored from now on",
                profile.name,
                entry.name,
                entry.id.fmt_short()
            );
            // A running agent closes its connections and tells it; otherwise this does.
            let told = if profile.is_running() {
                Agent::request_running_revoke(&profile, entry.id).await
            } else {
                tell_dropped(&profile, &entry).await
            };
            match told {
                Ok(_) => println!("Told {} that you dropped it.", entry.name),
                Err(error) => println!(
                    "Couldn't tell {} that you dropped it ({error:#}); it's dropped anyway.",
                    entry.name
                ),
            }
        }
        PeersCommand::RotateKey { grace, profile } => {
            let profile = Profile::open(&profile.name)?;
            let old = profile.identity()?.public();
            let chain = proofkin::keys::rotate(&profile, grace)?;
            let new = profile.identity()?;
            println!(
                "profile '{}': its new key is {} (it was {})",
                profile.name,
                new.public(),
                old.fmt_short()
            );
            let peers = profile.trust()?.peers;
            let addrs: Vec<iroh::EndpointAddr> = peers.iter().map(|p| p.addr()).collect();
            let request = proofkin::keys::Request::Successors { chain };
            let answers = if addrs.is_empty() {
                Vec::new()
            } else {
                proofkin::keys::tell(new, addrs, &request, &profile.network_services()).await?
            };
            for (id, answer) in answers {
                let name = peers
                    .iter()
                    .find(|p| p.id == id)
                    .map_or("?", |p| p.name.as_str());
                match answer {
                    Ok(message) => println!("  {name:<16} {message}"),
                    Err(error) => println!("  {name:<16} not told yet: {error:#}"),
                }
            }
            let hours = grace.as_secs().div_ceil(3600);
            println!(
                "Restart the profile's agent to connect with the new key. Peers not told yet get \
                 the statement when it next dials them. On the peers that moved their trust, the \
                 old key works for {hours} more hour{}.",
                if hours == 1 { "" } else { "s" }
            );
        }
        PeersCommand::RecoveryKey { out, profile } => {
            let profile = Profile::open(&profile.name)?;
            let recovery = proofkin::keys::make_recovery_key(&profile, &out)?;
            println!(
                "profile '{}': its recovery key {} is in {}",
                profile.name,
                recovery.fmt_short(),
                out.display()
            );
            println!(
                "Move that file to offline storage. With it, proofkin peers revoke-key drops this \
                 profile's key on its peers; they learn the recovery key from its agent once that \
                 (re)starts."
            );
        }
        PeersCommand::RevokeKey {
            recovery_key,
            peers,
            profile,
        } => {
            let key = proofkin::keys::read_recovery_key(&recovery_key)?;
            let addrs = peers
                .iter()
                .map(|peer| Ticket::parse(peer).map(|t| t.addr))
                .collect::<Result<Vec<_>>>()?;
            let services = match &profile {
                Some(name) => Profile::open(name)?.network_services(),
                None => Default::default(),
            };
            let revocation = proofkin::keys::Revocation::sign(&key, proofkin::runs::unix_now());
            let request = proofkin::keys::Request::Revoke { revocation };
            // Any key may send it: its recovery key's signature is what counts.
            let sender = iroh::SecretKey::generate();
            let answers = proofkin::keys::tell(sender, addrs, &request, &services).await?;
            let mut failed = 0;
            for (id, answer) in answers {
                match answer {
                    Ok(message) => println!("  {}: {message}", id.fmt_short()),
                    Err(error) => {
                        failed += 1;
                        println!("  {}: not revoked: {error:#}", id.fmt_short());
                    }
                }
            }
            if failed > 0 {
                bail!("{failed} peer(s) didn't drop the key; try them again later");
            }
        }
    }
    Ok(())
}

/// Tells the peer `entry` that `profile` dropped it (`proofkin peers revoke` while the
/// profile's agent isn't running), from a short-lived connection with the profile's key.
async fn tell_dropped(profile: &Profile, entry: &TrustedPeer) -> Result<String> {
    let (key, addrs) = (profile.identity()?, vec![entry.addr()]);
    let request = proofkin::keys::Request::Dropped;
    let answers = proofkin::keys::tell(key, addrs, &request, &profile.network_services()).await?;
    let (_, answer) = answers.into_iter().next().context("no answer")?;
    answer
}

async fn run_auth(command: AuthCommand) -> Result<()> {
    match command {
        AuthCommand::Login {
            target,
            tenant,
            client_id,
            device_code,
            cli,
            account,
            cli_path,
            profile,
            gh_user,
            host,
            token,
            api_key,
            bridge,
        } => {
            let Some(provider) = target.provider() else {
                if cli {
                    let mut profile = Profile::open(&profile.name)?;
                    profile.check_can_sign_in()?;
                    let mut login = proofkin::workiq::login::CliLogin::new(account.as_deref());
                    if let Some(path) = cli_path {
                        login = login.with_cli_path(path);
                    }
                    let who = login.run(&mut profile).await?;
                    let at = match profile.config.workiq.as_ref().map(|a| &a.connection) {
                        Some(proofkin::profile::WorkIqConnection::Cli {
                            program: Some(program),
                            ..
                        }) => format!(" ({})", program.display()),
                        _ => String::new(),
                    };
                    println!(
                        "profile '{}': Work IQ signed in through the Work IQ CLI{at} as {who}",
                        profile.name
                    );
                    return Ok(());
                }
                let (Some(tenant), Some(client_id)) = (tenant, client_id) else {
                    bail!(
                        "Work IQ sign-in needs --tenant <id-or-domain> and --client-id <app-id>, \
                         or --cli"
                    );
                };
                let mut profile = Profile::open(&profile.name)?;
                profile.check_can_sign_in()?;
                let flow = if device_code {
                    proofkin::workiq::login::Flow::DeviceCode
                } else {
                    proofkin::workiq::login::Flow::Browser
                };
                let endpoints = proofkin::workiq::Endpoints::configured()?;
                let who = proofkin::workiq::login::Login::new(&tenant, &client_id)
                    .with_authority(&endpoints.authority)
                    .with_mcp_url(&endpoints.mcp_url)
                    .run(&mut profile, flow)
                    .await?;
                println!("profile '{}': Work IQ signed in as {who}", profile.name);
                return Ok(());
            };
            let method = match (gh_user, token, api_key) {
                (Some(user), _, _) => LoginMethod::GhUser { user, host },
                (None, true, _) => LoginMethod::Token { host },
                (None, false, true) => LoginMethod::ApiKey,
                (None, false, false) => LoginMethod::Browser,
            };
            let mut profile = Profile::open(&profile.name)?;
            profile.check_can_sign_in()?;
            let account = ProviderTools::new(&bridge.path())
                .login(&mut profile, provider, method)
                .await?;
            println!(
                "profile '{}': {provider} signed in as {account}",
                profile.name
            );
        }
        AuthCommand::Logout {
            target,
            profile,
            bridge,
        } => {
            let mut profile = Profile::open(&profile.name)?;
            profile.check_can_sign_in()?;
            match target.provider() {
                Some(provider) => {
                    ProviderTools::new(&bridge.path()).logout(&mut profile, provider)?;
                    println!("profile '{}': {provider} signed out", profile.name);
                }
                None => {
                    proofkin::workiq::account::logout(&mut profile)?;
                    println!("profile '{}': Work IQ signed out", profile.name);
                }
            }
        }
        AuthCommand::Status { profile, bridge } => {
            let names = match profile {
                Some(name) => vec![name],
                None => Profile::list()?,
            };
            if names.is_empty() {
                println!(
                    "no profiles yet; create one with: proofkin auth login copilot --profile <name> --gh-user <login>"
                );
            }
            let tools = ProviderTools::new(&bridge.path());
            for name in names {
                let profile = Profile::open(&name)?;
                println!("profile '{name}' ({})", profile.dir.display());
                if let Some(owner) = &profile.config.owner {
                    println!(
                        "  digital worker of '{owner}': runs on its accounts (see profile '{owner}'){}",
                        profile
                            .config
                            .role
                            .as_deref()
                            .map(|r| format!("; role: {r}"))
                            .unwrap_or_default()
                    );
                    println!(
                        "  workiq   {}",
                        proofkin::workiq::account::describe(&profile)
                    );
                    continue;
                }
                for provider in [Provider::Copilot, Provider::Claude, Provider::Codex] {
                    let state = if profile.is_configured(provider) {
                        match tools.check(&profile, provider).await {
                            Ok(account) => format!("signed in: {account}"),
                            Err(e) => format!("ERROR: {e:#}"),
                        }
                    } else {
                        format!("not signed in  ({})", profile.login_hint(provider))
                    };
                    println!("  {provider:<8} {state}");
                }
                println!(
                    "  workiq   {}",
                    proofkin::workiq::account::describe(&profile)
                );
            }
        }
    }
    Ok(())
}

async fn run_join(args: proofkin::join::JoinArgs) -> Result<()> {
    let start = args.start;
    let bridge = BridgeArg { bridge: None };
    let (joined, restarted) = match args.restart()? {
        Some(launch) => (launch, true),
        None => (args.join(&bridge.path()).await?, false),
    };
    let name = joined.profile;
    let provider = joined.provider;
    let network = joined.network;
    let listen = (network == Network::Local).then(|| SocketAddr::from(([0, 0, 0, 0], 0)));
    if !restarted {
        println!("Joined {} using profile '{name}'.", joined.boss);
    }
    if start {
        return run_agent(RunArgs {
            name: Some(name),
            profile: None,
            supervised_by: None,
            network,
            listen,
            peers: Vec::new(),
            providers: vec![provider],
            serve: true,
            workspace: PathBuf::from("."),
            access: Access::ReadOnly,
            ui: false,
            ui_port: None,
            ui_listen: None,
            no_open: false,
            bridge,
        })
        .await
        .map(drop);
    }
    let local = listen.map_or_else(String::new, |addr| {
        format!(" --network local --listen {addr}")
    });
    println!("Start the worker: proofkin --name={name} --providers {provider} --serve{local}");
    Ok(())
}

async fn run_agent(args: RunArgs) -> Result<ExitCode> {
    // Says on stderr when this agent's runtime stops running its tasks (#855).
    if let Err(error) = proofkin::watchdog::start() {
        eprintln!("could not start the runtime watchdog: {error}");
    }
    let service = proofkin::service::running_under_service();
    let Some(name) = args
        .name
        .clone()
        .or_else(|| if service { args.profile.clone() } else { None })
    else {
        use clap::CommandFactory;
        Cli::command()
            .error(
                clap::error::ErrorKind::MissingRequiredArgument,
                "--name <NAME> is required to run an agent",
            )
            .exit();
    };
    let profile = Profile::open(args.profile.as_deref().unwrap_or(&name))?;
    let read_stdin = !service && !proofkin::upgrade::restarted_without_stdin(&profile.name);
    let worker_without_terminal = profile.config.owner.is_some() && !std::io::stdin().is_terminal();
    // A digital worker its owner's agent runs reads its input from the start: it stops
    // when that agent stops or ends, which closes it.
    let watch_owner_input = worker_without_terminal
        && read_stdin
        && !args.ui
        && args.supervised_by == profile.config.owner;
    let owner_input = watch_owner_input.then(proofkin::workers::owner_input);
    // One agent per profile: two would share one identity.
    if proofkin::upgrade::restarting_profile(&profile.name) {
        // The replacement is spawned before the old process releases its ports and lock.
        tokio::time::timeout(Duration::from_secs(60), async {
            while profile.is_running() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .context("the old agent did not finish shutting down after the upgrade")?;
    }
    let _instance = profile.lock_instance()?;
    // Before anything starts: a profile in use refuses to start under a new identity.
    let key = profile.identity()?;
    // The owner-pause listing belongs to this agent's connections, not an earlier run.
    if let Err(error) = std::fs::remove_file(profile.peer_pause_reports_path())
        && error.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!("could not clear the old peer pause reports: {error}");
    }
    let executor: Option<Arc<SdkExecutor>> = if args.providers.is_empty() {
        None
    } else {
        Some(
            SdkExecutor::start(ExecutorConfig {
                providers: args.providers.clone(),
                bridge_script: args.bridge.path(),
                profile: profile.clone(),
            })
            .await?,
        )
    };
    let local = TaskContext::new(args.access, std::path::absolute(&args.workspace)?);
    let shares = profile.shares()?;

    let (agent, mut events, invite_activity) = {
        if args.serve && executor.is_none() {
            bail!("--serve requires --providers");
        }
        if args.network == Network::Local && args.listen.is_none() {
            bail!("--network local needs --listen <IP:PORT> (a concrete IP peers can reach)");
        }
        let mut config = AgentConfig::new(name, key);
        config.network = args.network;
        config.services = profile.network_services();
        config.bind = args.listen;
        config.trust = profile.trust()?;
        config.pause_profile = Some(profile.clone());
        config.upgrade_profile = Some(profile.clone());
        config.service = service;
        config.updater = proofkin::upgrade::ReleaseUpdater::current(&profile, release_api_base()?)?
            .map(|updater| Arc::new(updater) as Arc<dyn proofkin::upgrade::PeerUpdater>);
        config.private_chat = args.ui;
        config.machine_home = Some(proofkin::profile::data_root()?);
        config.chat_context_profile = Some(profile.clone());
        config.keep_awake_profile = Some(profile.clone());
        // Peers' successor statements and revocations change the saved allowlist too; its
        // own earlier keys' statements, and its owner's recovery key, go to its peers.
        config.key_profile = Some(profile.clone());
        config.key_successors = proofkin::keys::successors(&profile)?;
        config.recovery = proofkin::keys::recovery_id(&profile)?;
        config.watch_delegation = true;
        config.owner = profile.config.owner.clone();
        // A digital worker knows its owner by key: names on its allowlist can change.
        if profile.config.owner.is_some() {
            config.owner_id = Some(profile.account_profile()?.identity()?.public());
        }
        config.role = profile.config.role.clone();
        config.models = profile.models();
        config.worktrees_dir = profile.worktrees_dir();
        // Task ids go on after a restart (a plan run resumed waits for its old ones).
        config.task_ids = Some(profile.task_ids_path());
        config.pull_retries = Some(profile.clone());
        // An owner's agent publishes what their factory shares with peers (a worker owns none).
        if profile.config.owner.is_none() {
            config.publisher = Some(proofkin::factory::catalog::ProfilePublisher::new(
                profile.clone(),
            ));
            // And its owner's stand-in answers allowlisted peers' /ask-standin in chat.
            config.standin = Some(Arc::new(proofkin::standin::peers::InChat::new(
                profile.clone(),
                executor.clone().map(|e| e as Arc<dyn Executor>),
                args.bridge.path(),
            )));
        }
        if let Some(secs) =
            proofkin::profile::env_setting("TASK_GRACE_SECS").and_then(|v| v.parse::<u64>().ok())
        {
            config.task_grace = Duration::from_secs(secs.max(3));
        }
        // Known for granting folders to peers; they're offered only while serving.
        config.shares = shares.clone();
        config.repos_path = Some(profile.repos_path());
        // Other people's peers get its MCP servers only where its offers name them.
        config.own = proofkin::trust::Own::of(&profile);
        config.squads_path = Some(profile.squads_path());
        // Peers prove their GitHub account to it when they connect and every day, and it
        // proves its owner's (#1204).
        config.accounts = Some(proofkin::account_proof::AccountChecks {
            prover: Some(Arc::new(proofkin::account_proof::ProfileProver::new(
                profile.clone(),
            ))),
            lookup: Some(Arc::new(proofkin::account_proof::GithubLookup::new(
                profile.clone(),
            ))),
            hosts: profile.github_host().into_iter().collect(),
            audit: Some(Arc::new(AuditLog::new(profile.audit_path()))),
            profile: Some(profile.clone()),
        });
        // Other people's peers get its linked repositories' folders only as far as their
        // GitHub accounts may read and write the repositories (#1207).
        config.repo_access = Some(Arc::new(proofkin::repo_access::RepoAccess::for_profile(
            &profile,
        )));
        // Its task and round commits are by its owner's GitHub account (#1208).
        config.commit_author = Some(Arc::new(proofkin::authorship::ProfileAccount::new(
            profile.clone(),
        )));
        if args.serve {
            let data = profile.data_folder();
            std::fs::create_dir_all(&data)
                .with_context(|| format!("creating the shared data folder {}", data.display()))?;
            config.executor = executor.clone().map(|e| e as Arc<dyn Executor>);
            config.audit = Some(Arc::new(AuditLog::new(profile.audit_path())));
            // What peers' tasks use of its owner's accounts, within the caps they set (#1212).
            config.peer_usage = Some(Arc::new(proofkin::peer_usage::UsageBook::new(
                profile.peer_usage_path(),
            )));
            config.team = Some(Arc::new(proofkin::team::TeamRunner::new(profile.clone())));
            config.memory = proofkin::factory::memory::WorkerMemory::of(&profile);
            // A deployed factory agent runs its pinned release, checked as it loads.
            config.deployed = proofkin::factory::deploy::Deployed::of(&profile, config.owner_id);
            config.pulls = Some(Arc::new(proofkin::pulls::ProfilePulls::new(
                profile.clone(),
            )));
            // It reviews the pull requests its owner opted in to, with its own account (#1127).
            config.reviewer = Some(Arc::new(
                proofkin::pulls::peer_review::ProfileReviewer::new(
                    profile.clone(),
                    executor.clone().map(|e| e as Arc<dyn Executor>),
                ),
            ));
            // This program serves a task's checks to its model (proofkin task-checks).
            config.task_checks = std::env::current_exe().ok();
            // And Work IQ to its owner's tasks that ask for a folder's `workiq` server.
            config.workiq_gateway = Some(proofkin::workiq::gateway::Gateway::new(profile.clone()));
            // Peers learn the Rust toolchain of its folders whose checks run Cargo.
            config.rust_tools = Some(Arc::new(proofkin::setup::SystemRust));
            // And the other tools its folders' checks need, on the PATH they run with (#1154).
            config.tool_path = Some(std::env::var_os("PATH").unwrap_or_default());
            // And what GitHub answers about its linked repositories: access, single sign-on,
            // IP allow list and enterprise boundary (#1205).
            config.github_policy = Some(Arc::new(proofkin::github_policy::ProfilePolicy(
                profile.clone(),
            )));
        }
        if profile.config.owner.is_none() {
            let (invites, activity) = proofkin::invite::Acceptor::new(profile.clone());
            let (agent, events) = Agent::bind_with_invites(config, invites).await?;
            (agent, events, Some(activity))
        } else {
            let (agent, events) = Agent::bind(config).await?;
            (agent, events, None)
        }
    };
    agent.watch_shares(
        profile.shares_path(),
        profile.data_folder(),
        Duration::from_secs(2),
    );
    // What the factory publishes can change (the web UI, the command line): peers hear of it.
    agent.watch_catalog(Duration::from_secs(3));
    // Model settings changed while it runs (the CLI, the owner's) apply right away; so does
    // forbidding automatic approvals (the profile's or the enterprise's, #1209).
    agent.watch_models(
        profile.clone(),
        executor.clone().map(|e| e as Arc<dyn Executor>),
        Duration::from_secs(2),
    );
    // Peers pick from the models its accounts offer: listed once it runs.
    if let Some(executor) = executor.clone() {
        let agent = agent.clone();
        tokio::spawn(async move {
            for (provider, error) in agent.learn_offers(&*executor).await {
                eprintln!(
                    "could not list the models {provider} offers (peers can still name one): {error}"
                );
            }
        });
    }
    println!(
        "{} [profile '{}'] endpoint id {}",
        agent.name(),
        profile.name,
        agent.id()
    );
    if let Some(owner) = &profile.config.owner {
        println!(
            "digital worker of '{owner}' (runs on its accounts){}",
            profile
                .config
                .role
                .as_deref()
                .map(|r| format!("; role: {r}"))
                .unwrap_or_default()
        );
    }
    if let Some(deployed) = agent.deployed() {
        match deployed.current() {
            Ok(pinned) => println!(
                "deployed factory agent {} {} ({})",
                pinned.agent, pinned.version, pinned.state
            ),
            Err(why) => eprintln!("its release can't run, so it refuses every task: {why}"),
        }
        // Its owner pins another release (a rollback, a canary's verdict, budgets): taken
        // within seconds.
        deployed.watch(proofkin::factory::deploy::WATCH_EVERY);
    }
    if args.network == Network::Internet
        && profile.network_services().has_relays()
        && !agent.online(Duration::from_secs(15)).await
    {
        eprintln!("warning: no relay reachable yet; peers behind NAT may not reach this agent");
    }
    let ticket = Ticket {
        name: profile.name.clone(),
        addr: agent.addr(),
    };
    if invite_activity.is_some()
        && let Err(error) = proofkin::invite::publish_ticket(&profile, &ticket)
    {
        eprintln!("could not keep this agent's addresses for invites: {error:#}");
    }
    println!("ticket: {}", ticket.encode());
    let allowed = profile.trust()?.peers.len();
    if allowed == 0 {
        println!(
            "no allowlisted peers yet: proofkin peers allow <their-ticket> --profile {}",
            profile.name
        );
    } else {
        println!("{allowed} allowlisted peer(s); connecting automatically");
    }
    if let Some(executor) = &executor {
        println!(
            "providers: {:?} (your tasks: {} in {})",
            executor.providers(),
            args.access,
            local.workspace.display()
        );
        for (provider, account) in executor.accounts() {
            println!("  {provider}: {account} [profile '{}']", profile.name);
        }
        if args.serve {
            println!("folders shared with peers (each peer sees only those you granted it):");
            for share in &shares.shares {
                println!(
                    "  {:<12} at most {:<16} {}{}",
                    share.name,
                    share.max_access.to_string(),
                    share.path.display(),
                    share_extras(share)
                );
            }
        }
    }

    start_monitors(
        &profile,
        &agent,
        executor.clone().map(|e| e as Arc<dyn Executor>),
    )?;
    proofkin::standin::away::spawn(&profile, Arc::new(|line: &str| println!("{line}")));
    // When the owner is back, and each morning with `standin digest daily on`, the digest of
    // their time away goes through the profile's sign-off notices.
    proofkin::standin::digest::spawn(&profile, Arc::new(|line: &str| println!("{line}")));
    // The Teams chat watcher's dry run: it decides on each question it finds and logs it in
    // the stand-in's log, posting nothing; the agent's log never shows a question's text.
    let standin_log: proofkin::standin::away::Log = Arc::new(|line: &str| println!("{line}"));
    proofkin::standin::chats::spawn(
        &profile,
        standin_log.clone(),
        Arc::new(proofkin::standin::chats::Decider::new(
            &profile,
            executor.clone().map(|e| e as Arc<dyn Executor>),
            args.bridge.path(),
            standin_log,
        )),
    );
    // The stand-in's log keeps questions for its retention period only: pruned now, then
    // once a day while the agent runs.
    tokio::spawn(proofkin::standin::log::keep_pruned(profile.clone()));

    // Audit records go, as they're written, to the sink the owner or the enterprise default
    // names; while it fails, they wait in the audit log.
    tokio::spawn(proofkin::audit_export::drive(profile.clone()));

    for peer in &args.peers {
        let result = match Ticket::parse(peer) {
            Ok(ticket) => agent.connect(ticket.addr).await,
            Err(e) => Err(e),
        };
        if let Err(e) = result {
            eprintln!("{e:#}");
        }
    }
    agent.keep_connected(Duration::from_secs(30));

    // Digital workers this profile owns: started by this agent, which stops them
    // when it stops (a digital worker can't own workers).
    let workers = match (profile.config.owner.is_none(), std::env::current_exe()) {
        (true, Ok(exe)) => Some(proofkin::workers::Supervisor::new(
            profile.clone(),
            agent.clone(),
            proofkin::workers::Launch {
                exe,
                network: args.network,
                ip: args.listen.map(|a| a.ip()),
                bridge: Some(args.bridge.path()),
            },
        )),
        _ => None,
    };
    agent.watch_peer_control_commands(profile.clone(), workers.clone());
    if let Some(workers) = &workers {
        for (name, started) in workers.start_all() {
            match started {
                Ok(()) => println!("started digital worker {name}"),
                Err(e) => eprintln!("could not start digital worker {name}: {e:#}"),
            }
        }
    }

    if args.ui {
        let info = proofkin::ui::UiInfo {
            profile: profile.clone(),
            network: args.network,
            serving: args.serve,
            access: args.access,
            workspace: local.workspace.clone(),
            providers: executor.as_ref().map(|e| e.providers()).unwrap_or_default(),
            accounts: executor
                .as_ref()
                .map(|e| e.accounts().to_vec())
                .unwrap_or_default(),
            workers: workers.clone(),
        };
        let local = executor.clone().map(|e| e as Arc<dyn Executor>);
        // A tab can reconnect only at its original origin. An explicit port still wins.
        let port = match args.ui_port {
            Some(port) => port,
            None => saved_ui_port(&profile.ui_port_path()),
        };
        let bind = SocketAddr::new(
            args.ui_listen
                .unwrap_or(std::net::Ipv4Addr::LOCALHOST.into()),
            port,
        );
        let server = proofkin::ui::start_with_invites(
            agent.clone(),
            events,
            info,
            local,
            bind,
            invite_activity,
        )
        .await
        .context("starting the web UI (use --ui-port to choose a different port)")?;
        let open = format!("proofkin open --profile {}", profile.name);
        if std::io::stdout().is_terminal() {
            println!("web UI: {}", server.url);
            println!("(the link includes a private access token)");
        } else {
            let (address, _) = server.url.split_once('#').expect("UI link has a fragment");
            println!("web UI: {address}");
            println!("Run {open} to open it.");
        }
        if !service {
            println!("Press Ctrl+C to stop the agent.");
        }
        if !service
            && !args.no_open
            && let Err(e) = open_browser(&server.url)
        {
            eprintln!("could not open a browser: {e}; run {open} --print to get the link");
        }
        let interrupted = tokio::select! {
            interrupted = agent_interrupt(service) => interrupted,
            _ = agent.wait_restarting() => Ok(()),
            _ = agent.wait_worker_offline() => Ok(()),
        };
        if let Some(workers) = &workers {
            workers.stop_all().await;
        }
        agent.shutdown().await;
        server.stopped().await?;
        interrupted?;
        return Ok(agent_exit_code(&agent));
    }
    match proofkin::trust::upgrade_profile_peer_owners(&profile) {
        Ok(Some((text, peers))) => {
            for peer in peers {
                agent.allow(peer);
            }
            eprintln!("{text}");
        }
        Ok(None) => {}
        Err(e) => eprintln!("could not migrate the peer ownership marks: {e:#}"),
    }
    // Once, after the upgrade that stopped a typed GitHub login making a peer the owner's own
    // (#1325): the peers that keep working by the one mark.
    match proofkin::trust::upgrade_profile_own_marks(&profile) {
        Ok(Some((text, peers))) => {
            for peer in peers {
                agent.allow(peer);
            }
            eprintln!("{text}");
        }
        Ok(None) => {}
        Err(e) => eprintln!("could not mark the peers that are your own: {e:#}"),
    }
    // Once, after the upgrade that made MCP offers per peer: what stopped for other people.
    match proofkin::shares::upgrade_profile_mcp_offers(&profile) {
        Ok(Some(text)) => eprintln!("{text}"),
        Ok(None) => {}
        Err(e) => eprintln!("could not check the MCP offers: {e:#}"),
    }
    let retries = automatic_resumes(&profile, &agent);
    retries.restore();
    start_schedules(&profile, &agent, retries.clone())?;
    // The agent factory's releases waiting for sign-offs, and deployments for their canary.
    if profile.config.owner.is_none() {
        let changed: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(|name: &str| {
            println!("agent factory: {name} changed (proofkin factory show {name})")
        });
        proofkin::factory::signoff::spawn(
            proofkin::factory::FactoryStore::of(&profile),
            agent.clone(),
            changed.clone(),
        );
        if let Some(workers) = &workers {
            let host = Arc::new(proofkin::factory::deploy::Host {
                owner: profile.clone(),
                agent: agent.clone(),
                key: profile.identity()?,
                supervisor: workers.clone(),
                ready_wait: proofkin::factory::runner::READY_WAIT,
            });
            tokio::spawn(proofkin::factory::manage::drive_canaries(
                host.clone(),
                changed.clone(),
            ));
            // Drift incidents reach the owner as monitors' do: here, and peers by chat.
            let (alerts, me) = (agent.clone(), agent.name().to_owned());
            let notify: proofkin::factory::drift::Notify =
                Arc::new(move |e: &proofkin::ops::IncidentEvent| {
                    let line = e.text.lines().next().unwrap_or_default();
                    println!("! [{}] {:?}: {line}", e.monitor, e.kind);
                    alerts.alert(format!(
                        "[{me} alert] {} {}: {line}",
                        e.monitor,
                        format!("{:?}", e.kind).to_lowercase()
                    ));
                });
            tokio::spawn(proofkin::factory::drift::drive(host, changed, notify));
            tokio::spawn(proofkin::factory::telemetry::drive(profile.clone()));
        }
    }

    if let Some(mut activity) = invite_activity {
        tokio::spawn(async move {
            while let Some(event) = activity.recv().await {
                println!("{}", event.text());
            }
        });
    }
    let refusal_profile = profile.clone();
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            match event {
                Event::PeerConnected { name, id } => println!("+ {name} ({})", id.fmt_short()),
                Event::PeerDisconnected { name, id } => println!("- {name} ({})", id.fmt_short()),
                Event::PeerRejected { id, count } => {
                    if refusal_profile
                        .trust()
                        .is_ok_and(|trust| trust.ignored.contains(&id))
                    {
                        continue;
                    }
                    match count {
                        None => println!("! refused connection from {id} (not on the allowlist)"),
                        Some(count) => println!(
                            "! refused {count} connections from {id} in the last hour (not on the allowlist)"
                        ),
                    }
                }
                Event::Chat { from, text, .. } => println!("<{from}> {text}"),
                Event::PrivateChat(_) => {}
                Event::PeerUpgrade(activity) => println!("{}", activity.text),
                Event::PeerControl { warn: _, text } => println!("{text}"),
                Event::PeerReview { warn: _, text } => println!("{text}"),
                Event::PeerAccount { warn: _, text } => println!("{text}"),
                Event::MachineNotice { .. } => {}
                Event::PeerBusy { .. }
                | Event::PeerModels { .. }
                | Event::PeerShares { .. }
                | Event::ModelsChanged => {}
                Event::PauseChanged { paused } => println!(
                    "{}",
                    if paused {
                        "Paused: finishing accepted work and taking no new work from peers"
                    } else {
                        "Resumed: taking new work from peers"
                    }
                ),
                Event::PeerPauseChanged {
                    name,
                    paused,
                    source,
                } => {
                    println!("{}", source.notice(&name, paused));
                }
                Event::Catalog { name, entries, .. } => {
                    if entries > 0 {
                        println!(
                            "catalog: {name} publishes {entries} agent release(s) to you (proofkin factory catalog)"
                        );
                    } else {
                        println!("catalog: {name} publishes nothing to you any more");
                    }
                }
                Event::TaskReceived {
                    from,
                    task_id,
                    provider,
                    origin,
                    team,
                } => {
                    let what = if team {
                        "team step".to_owned()
                    } else {
                        provider.to_string()
                    };
                    match origin
                        .as_ref()
                        .and_then(proofkin::protocol::Origin::describe)
                    {
                        Some(of) => {
                            println!("> task #{task_id} from {from} ({what}, its {of}) started")
                        }
                        None => println!("> task #{task_id} from {from} ({what}) started"),
                    }
                }
                Event::TeamRun {
                    from,
                    task_id,
                    run,
                    steps,
                } => println!(
                    "> task #{task_id} from {from} is a team step: team run {run} ({} step{})",
                    steps.len(),
                    if steps.len() == 1 { "" } else { "s" }
                ),
                Event::TeamStep {
                    task_id,
                    step,
                    state,
                    ..
                } => print_step(&format!("{step} (team run of task #{task_id})"), &state),
                Event::TaskCompleted {
                    from,
                    task_id,
                    outcome,
                    stop,
                } => {
                    let outcome = match outcome {
                        Outcome::Done => "done",
                        Outcome::Cancelled => "cancelled",
                        _ => "failed",
                    };
                    let outcome = stop.as_deref().unwrap_or(outcome);
                    println!("> task #{task_id} from {from} {outcome}")
                }
                Event::TaskRefused {
                    from,
                    task_id,
                    reason,
                } => println!("> task #{task_id} from {from} refused: {reason}"),
                Event::ApprovalRequested { id, from, title } => println!(
                    "? {from} asks you to approve: {title}\n  see it with /approvals, then /approve {id} [note] or /reject {id} <why> (or /changes {id} <what>, where /approvals offers it)"
                ),
                Event::ApprovalDelegated {
                    title,
                    provider,
                    model,
                    output,
                } => println!("[{title} · {provider}, {model}] {output}"),
                Event::DelegateSettingChanged => {}
                Event::ApprovalReviewChanged { id, reason } => {
                    if let Some(reason) = reason {
                        println!("[approval #{id}] Waiting for you: {reason}");
                    }
                }
                Event::ApprovalClosed { .. } => {}
                Event::AutomaticMerge { text } | Event::MergeHold { text } => println!("  {text}"),
                Event::UsageSummary { text } => println!("  {text}"),
                Event::UsageCapReached { text, .. } | Event::GithubRateLow { text } => {
                    println!("! {text}")
                }
                Event::NoticeFailed { title, error } => println!(
                    "! the Microsoft 365 notice of the sign-off \"{title}\" wasn't sent (it isn't sent again; the sign-off still waits): {error}"
                ),
                Event::UnusualDelegation { text, .. } => println!("! unusual delegation: {text}"),
                Event::PeerKey { warn, text } => {
                    println!("{}{text}", if warn { "! " } else { "" })
                }
                Event::ShareSuspended { text } | Event::PeersCountedOwn { text } => {
                    println!("! {text}")
                }
            }
        }
    });

    let tasks = RunningTasks::default();
    let mut m365 = None;
    let mut stdin = owner_input.or_else(|| read_stdin.then(terminal_lines));
    if !read_stdin && !service {
        println!(
            "Restarted without terminal input (process ID {}).",
            std::process::id()
        );
    }
    let interrupt = agent_interrupt(service);
    tokio::pin!(interrupt);
    let stopped = loop {
        let line = tokio::select! {
            stopped = &mut interrupt => break stopped,
            _ = agent.wait_restarting() => break Ok(()),
            _ = agent.wait_worker_offline() => break Ok(()),
            line = async {
                match &mut stdin {
                    Some(lines) => lines.recv().await,
                    None => std::future::pending().await,
                }
            } => match line {
                Some(Ok(line)) => line,
                Some(Err(e)) => break Err(e),
                None if worker_without_terminal && !watch_owner_input => {
                    // A standalone worker can run unattended without a terminal.
                    stdin = None;
                    continue;
                }
                None => break Ok(()),
            },
        };
        let line = line.trim();
        let (command, rest) = line.split_once(' ').unwrap_or((line, ""));
        match command {
            "" => {}
            "/quit" => break Ok(()),
            "/help" => println!("{COMMANDS}"),
            "/tasks" => {
                let running = tasks.list();
                if running.is_empty() {
                    println!("no running tasks");
                }
                for (n, label) in running {
                    println!("  {n}: {label}");
                }
            }
            "/cancel" => match rest.trim().parse::<u64>() {
                Ok(n) => match tasks.cancel(n, agent.name()).await {
                    Ok(Some(label)) => println!("=== {label} cancelled (task {n})"),
                    Ok(None) => eprintln!("no running task {n}; see /tasks"),
                    Err(e) => eprintln!("{e}"),
                },
                Err(_) => eprintln!("usage: /cancel <n> (see /tasks)"),
            },
            "/ticket" => {
                println!(
                    "{}",
                    Ticket {
                        name: profile.name.clone(),
                        addr: agent.addr()
                    }
                    .encode()
                )
            }
            "/pause" | "/resume" => {
                if let Err(error) = agent.set_paused(&profile, command == "/pause") {
                    eprintln!("could not change whether this agent is paused: {error:#}");
                }
            }
            "/peers" => {
                let peers = agent.peers();
                for peer in &peers {
                    let shares: Vec<String> = peer
                        .shares
                        .iter()
                        .map(|s| {
                            format!(
                                "{} ({}{}{})",
                                s.name,
                                s.access,
                                s.repo
                                    .as_ref()
                                    .map(|repo| format!(", {repo}"))
                                    .unwrap_or_default(),
                                if s.mcp.is_empty() {
                                    String::new()
                                } else {
                                    format!("; MCP: {}", s.mcp.join(", "))
                                }
                            )
                        })
                        .collect();
                    println!(
                        "  {} ({}){} serves {:?}{}",
                        peer.name,
                        peer.id.fmt_short(),
                        peer_kind(peer),
                        peer.capabilities,
                        if shares.is_empty() {
                            String::new()
                        } else {
                            format!(", folders shared with you: {}", shares.join(", "))
                        }
                    );
                    if let Some(pause) = peer.pause() {
                        println!("    {}", pause.source.reason());
                    }
                    if let Some(version) = &peer.version {
                        println!(
                            "    Proofkin v{version}{}",
                            if peer.older_than_boss() {
                                " (older than this boss)"
                            } else {
                                ""
                            }
                        );
                    }
                    if let Some(machine) = &peer.machine {
                        let others: Vec<_> = peers
                            .iter()
                            .filter(|p| p.id != peer.id)
                            .filter(|p| p.machine.as_ref().is_some_and(|m| m.id == machine.id))
                            .map(|p| p.name.as_str())
                            .collect();
                        let shared = if others.is_empty() {
                            String::new()
                        } else {
                            format!(" (shared with {})", others.join(", "))
                        };
                        println!(
                            "    Machine {}{shared}: {}",
                            &machine.id[..8],
                            machine.summary()
                        );
                        println!("    Resources: {}", machine.resources_summary());
                    }
                }
            }
            "/squads" => {
                let squads = SquadStore::load(&profile.squads_path()).unwrap_or_default();
                let online: Vec<String> = agent.peers().into_iter().map(|p| p.name).collect();
                let with_state = |m: &String| {
                    let state = if online.contains(m) {
                        "online"
                    } else {
                        "offline"
                    };
                    format!("{m} ({state})")
                };
                if squads.is_any(ANY_SQUAD) {
                    let trusted = agent.trusted();
                    let members: Vec<String> =
                        trusted.peers.iter().map(|p| with_state(&p.name)).collect();
                    println!(
                        "  #{ANY_SQUAD} (built in: every peer on your allowlist): {}",
                        if members.is_empty() {
                            "none yet".to_owned()
                        } else {
                            members.join(", ")
                        }
                    );
                }
                if squads.squads.is_empty() {
                    println!(
                        "no squads of your own; create one with: proofkin squad create <name> --member a,b --profile {}",
                        profile.name
                    );
                }
                for squad in squads.squads {
                    let members: Vec<String> = squad.members.iter().map(with_state).collect();
                    println!("  #{}: {}", squad.name, members.join(", "));
                }
            }
            "/plan" => {
                // As the profile is now: a sign-in made while the agent runs (Work IQ,
                // GitHub) counts.
                let profile = profile.reload().unwrap_or_else(|_| profile.clone());
                let file = rest.trim();
                let text = std::fs::read_to_string(file)
                    .with_context(|| format!("reading plan file {file:?}"));
                let kb = profile.knowledge();
                let skills = profile.skills();
                let squads_now = SquadStore::load(&profile.squads_path()).unwrap_or_default();
                let recipients = proofkin::plan::Recipients::of(&agent, &profile);
                // A peer reconnecting (e.g. both agents dialed at once) is waited for.
                agent.settle_peers().await;
                let parsed = text.and_then(|text| {
                    let plan = Plan::parse(&text)?;
                    proofkin::tracker::check_plan(&profile, &plan)?;
                    let peers = agent.peers();
                    let mut problems = proofkin::plan::preflight(
                        &plan,
                        &peers,
                        &squads_now,
                        &kb,
                        &skills,
                        &recipients,
                    );
                    let track_plan = plan.tracking_repo().is_some()
                        || plan.steps.iter().any(|step| {
                            step.issue.as_ref().and_then(|issue| issue.repo()).is_some()
                        });
                    if track_plan {
                        problems.extend(proofkin::tracker::work_repo_warning(
                            &profile,
                            &plan,
                            &peers,
                            &squads_now,
                        ));
                    }
                    for p in &problems {
                        println!(
                            "  {} {}{}",
                            if p.error { "error:" } else { "warning:" },
                            p.step
                                .as_ref()
                                .map(|s| format!("step {s}: "))
                                .unwrap_or_default(),
                            p.message
                        );
                    }
                    if problems.iter().any(|p| p.error) {
                        bail!("the plan was not started: fix the errors above");
                    }
                    let ready = plan.prepare(&kb, &skills)?;
                    let work = proofkin::plan::work_context(&profile, &plan)?;
                    Ok((text, plan, ready, work, track_plan))
                });
                match parsed {
                    Err(e) => eprintln!("{e:#}"),
                    Ok((text, plan, ready, work, track_plan)) => {
                        let doing_work = match agent.try_work_in_progress() {
                            Ok(guard) => guard,
                            Err(error) => {
                                eprintln!("{error:#}");
                                continue;
                            }
                        };
                        let squads = SquadStore::load(&profile.squads_path()).unwrap_or_default();
                        let agent = agent.clone();
                        let retries = retries.clone();
                        let runs_dir = profile.runs_dir();
                        // Known from the start: each step's peer, and a sign-off's notice,
                        // are told it.
                        let run_id = proofkin::runs::new_run_id();
                        let cancellation = RunCancellation::default();
                        let (saved, wait_for_save) = tokio::sync::oneshot::channel();
                        let n = tasks.spawn(
                            format!("plan {file} ({} steps)", plan.steps.len()),
                            Some(RunningPlan {
                                cancellation: cancellation.clone(),
                                saved: wait_for_save,
                            }),
                            async move {
                                let _work = doing_work;
                                let _awake = agent.plan_in_progress();
                                let started = proofkin::runs::unix_now();
                                // Terminal plans that don't use repository addressing keep
                                // running untracked, as before.
                                let tracking = if track_plan {
                                    let info = proofkin::tracker::PlanInfo {
                                        text: Some(text.clone()),
                                        started: Some(started),
                                        ..proofkin::tracker::PlanInfo::default()
                                    };
                                    match proofkin::tracker::start(
                                        &profile,
                                        &plan,
                                        &run_id,
                                        agent.name(),
                                        &info,
                                    )
                                    .await
                                    {
                                        Ok(tracking) => tracking,
                                        Err(err) => {
                                            eprintln!("The run isn't tracked on GitHub: {err:#}");
                                            None
                                        }
                                    }
                                } else {
                                    None
                                };
                                let ctx = proofkin::plan::RunContext {
                                    run_id: Some(run_id.clone()),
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
                                    notices: proofkin::plan::notices(&profile, &plan),
                                    retro: proofkin::retro::Trace::new(&plan),
                                    owner_profile: Some(profile.clone()),
                                    cancellation,
                                    ..Default::default()
                                };
                                let states =
                                    run_plan_with(&agent, &squads, &ready, &ctx, |step, state| {
                                        print_step(step, state);
                                        if let Some(tracking) = &tracking {
                                            tracking.update(step, state);
                                        }
                                    })
                                    .await;
                                let mut run = proofkin::runs::RunRecord::new(
                                    agent.name(),
                                    &agent.id().to_string(),
                                    &text,
                                    &plan,
                                    &states,
                                    started,
                                );
                                run.id = run_id;
                                run.peer_ids = proofkin::runs::peer_ids(&agent);
                                run.workiq = ctx.work_log.records();
                                if let Some(tracking) = tracking {
                                    let tracked = tracking.finish(&run).await;
                                    for line in tracked.describe() {
                                        println!("  {line}");
                                    }
                                    run.tracked = Some(tracked);
                                }
                                println!("=== plan finished: {} ===", run.verdict_line());
                                for claim in run.claim_results() {
                                    println!(
                                        "  {} {}: {}",
                                        claim.verdict.label(),
                                        claim.claim.id,
                                        claim.claim.text
                                    );
                                }
                                let receipt = run
                                    .save(&runs_dir)
                                    .map(|report| {
                                        println!("  report: {}", report.display());
                                        run.cancelled()
                                    })
                                    .map_err(|e| format!("could not save the run: {e:#}"));
                                if let Err(e) = &receipt
                                    && !run.cancelled()
                                {
                                    eprintln!("{e}");
                                }
                                let knowledge = proofkin::plan::save_knowledge(
                                    &kb,
                                    &proofkin::plan::with_actual_labels(&plan, &ctx.work_log),
                                    &states,
                                    &run.id,
                                );
                                if !knowledge.is_empty() {
                                    println!("  knowledge saved: {}", knowledge.join(", "));
                                }
                                if receipt.is_ok() {
                                    retries.saved(&run);
                                }
                                let _ = saved.send(receipt);
                                proofkin::retro::finish(
                                    agent.local_executor(),
                                    &profile,
                                    &ready,
                                    &ctx.retro,
                                    &mut run,
                                    |line| eprintln!("{line}"),
                                )
                                .await;
                            },
                        );
                        println!("running plan {file} as task {n} (/cancel {n} to stop it)");
                    }
                }
            }
            "/runs" => match proofkin::runs::RunRecord::list(&profile.runs_dir()) {
                Ok(runs) if runs.is_empty() => println!("no evidence runs yet"),
                Ok(runs) => {
                    for run in runs.iter().take(10) {
                        println!(
                            "  {}  {}  {}/{} claims proven",
                            run.id,
                            if run.passed { "PASS" } else { "FAIL" },
                            run.proven,
                            run.claims
                        );
                    }
                }
                Err(e) => eprintln!("{e:#}"),
            },
            "/approvals" => {
                let open = agent.approvals();
                if open.is_empty() {
                    println!("no approval requests");
                }
                for a in open {
                    println!(
                        "=== #{} from {}: {} ===\n{}\n{}=== /approve {} [note]{} or /reject {} <why> ===",
                        a.id,
                        a.from,
                        a.title,
                        a.text,
                        match a.preview {
                            Some("prototype") => {
                                "(it comes with a UX prototype: open it from this request in the web UI, --ui)\n"
                            }
                            Some(_) => {
                                "(it comes with a review pack, decks and design documents: open it from this request in the web UI, --ui)\n"
                            }
                            None => "",
                        },
                        a.id,
                        if a.changes {
                            format!(", /changes {} <what to change>", a.id)
                        } else {
                            String::new()
                        },
                        a.id
                    );
                }
            }
            "/approve" | "/reject" | "/changes" => {
                use proofkin::agent::Answer;
                let (n, note) = rest.trim().split_once(' ').unwrap_or((rest.trim(), ""));
                let answer = match command {
                    "/approve" => Answer::Approve,
                    "/changes" => Answer::Changes,
                    _ => Answer::Reject,
                };
                match n.parse::<u64>() {
                    Err(_) => eprintln!("usage: {command} <n> [note] (see /approvals)"),
                    Ok(_) if answer == Answer::Reject && note.trim().is_empty() => {
                        eprintln!("say why: /reject {n} <why>")
                    }
                    Ok(_) if answer == Answer::Changes && note.trim().is_empty() => {
                        eprintln!("say what to change: /changes {n} <what>")
                    }
                    Ok(id) => match agent.answer(id, answer, note).await {
                        Ok(()) => match answer {
                            Answer::Approve => println!("approved request {id}"),
                            Answer::Reject => println!("rejected request {id}"),
                            Answer::Changes => println!(
                                "asked for changes on request {id}: the work is done again, then you are asked again"
                            ),
                        },
                        Err(e) => eprintln!("{e:#}"),
                    },
                }
            }
            "/ask-m365" => {
                if rest.trim() == "--new" {
                    m365 = None;
                    println!("New Microsoft 365 conversation.");
                } else {
                    match agent.try_work_in_progress() {
                        Ok(_work) => {
                            let _label = agent.name_active_work("Microsoft 365 chat".into());
                            let ask = ask_m365(&profile, &mut m365, rest);
                            if let Err(failure) = agent.while_online(ask).await {
                                eprintln!(
                                    "{}",
                                    proofkin::redact::redact(&format!("{failure:#}")).0
                                );
                            }
                        }
                        Err(error) => eprintln!("{error:#}"),
                    }
                }
            }
            "/ask" => match (parse_task(rest), &executor) {
                (Err(e), _) => eprintln!("{e:#}"),
                (Ok(_), None) => eprintln!("no local providers; start with --providers"),
                (Ok((task, _)), Some(executor)) => {
                    let executor = executor.clone();
                    let label = format!("{} (local)", task.provider);
                    let ctx = local.clone();
                    let work = match agent.try_work_in_progress() {
                        Ok(guard) => guard,
                        Err(error) => {
                            eprintln!("{error:#}");
                            continue;
                        }
                    };
                    let agent = agent.clone();
                    tasks.spawn(label.clone(), None, async move {
                        let _work = work;
                        let _label = agent.name_active_work(label.clone());
                        let ran = agent.while_online(executor.execute(&task, &ctx)).await;
                        print_result(&label, ran);
                    });
                }
            },
            "/delegate" => {
                let squads = SquadStore::load(&profile.squads_path()).unwrap_or_default();
                match parse_task(rest)
                    .and_then(|(task, peer)| pick_peer(&agent, &squads, &task, peer))
                {
                    Err(e) => eprintln!("{e:#}"),
                    Ok((task, choice, squad)) => {
                        let Choice { peer, why, .. } = choice;
                        let agent = agent.clone();
                        let to = squad
                            .as_ref()
                            .map_or(peer.name.clone(), |s| format!("#{s}"));
                        let label = format!("{} on {to}", task.provider);
                        let note = if squad.is_some() {
                            format!(", the least busy member of {to}")
                        } else {
                            String::new()
                        };
                        let (provider, name, short) =
                            (task.provider, peer.name.clone(), peer.id.fmt_short());
                        let n = tasks.spawn(label.clone(), None, async move {
                            let (ran_on, result) =
                                delegate_cli(&agent, &squads, squad.as_deref(), peer, task).await;
                            let label = match ran_on {
                                Some(member) => format!("{provider} on {member} ({to})"),
                                None => label,
                            };
                            print_result(&label, result);
                        });
                        println!(
                            "delegating to {name} ({short}){note} as task {n} (/cancel {n} to stop it)"
                        );
                        if let Some(why) = why {
                            println!("{why}");
                        }
                    }
                }
            }
            "/ask-standin" => {
                if rest.trim().is_empty() {
                    eprintln!("usage: /ask-standin <question>");
                } else if agent.broadcast(line) == 0 {
                    eprintln!("no peers are connected, so no stand-in got the question");
                }
            }
            _ if command.starts_with('/') => eprintln!("unknown command {command}; try /help"),
            _ => {
                agent.broadcast(line);
            }
        }
    };
    tasks.stop_plans(agent.name()).await;
    if let Some(workers) = &workers {
        workers.stop_all().await;
    }
    agent.shutdown().await;
    stopped?;
    Ok(agent_exit_code(&agent))
}

fn agent_exit_code(agent: &Agent) -> ExitCode {
    if agent.service() && agent.restarting() {
        ExitCode::from(proofkin::service::RESTART_EXIT)
    } else {
        ExitCode::SUCCESS
    }
}

async fn agent_interrupt(service: bool) -> std::io::Result<()> {
    if service {
        // The Windows service has no console; its supervisor's job stops it.
        #[cfg(windows)]
        return std::future::pending().await;
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            let mut terminate = signal(SignalKind::terminate())?;
            return tokio::select! {
                result = tokio::signal::ctrl_c() => result,
                _ = terminate.recv() => Ok(()),
            };
        }
    }
    tokio::signal::ctrl_c().await
}

async fn ask_m365(
    profile: &Profile,
    conversation: &mut Option<proofkin::workiq::conversation::Conversation>,
    rest: &str,
) -> Result<()> {
    use proofkin::workiq::conversation::Conversation;

    const USAGE: &str = "usage: /ask-m365 [agent=<id>] <question> (or /ask-m365 --new)";
    let rest = rest.trim();
    let (first, question) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let explicit = first.strip_prefix("agent=").or_else(|| {
        // Brackets also let the optional id be distinct from the first word of the question.
        first.strip_prefix('[')?.strip_suffix(']')
    });
    let question = if explicit.is_some() {
        question.trim()
    } else {
        rest
    };
    if question.is_empty() {
        bail!("{USAGE}");
    }
    let (holder, account) = profile.reload()?.workiq_account()?;
    let agent = explicit.or_else(|| conversation.as_ref().and_then(Conversation::agent_id));
    if !conversation
        .as_ref()
        .is_some_and(|thread| thread.matches(&holder, &account, agent))
    {
        *conversation = Some(Conversation::new(&holder, account, agent)?);
    }
    let thread = conversation.as_mut().expect("there is a conversation");
    let name = thread.agent_id().map_or_else(
        || "Microsoft 365 Copilot (Work IQ)".to_owned(),
        |id| format!("Microsoft 365 agent {id} (Work IQ)"),
    );
    println!("Asking {name}…");
    let answer = thread.ask(&holder, question).await?;
    println!("=== {name} ===");
    if !answer.text.is_empty() {
        println!("{}", answer.text);
    } else if answer.withheld.total() == 0 {
        println!("Work IQ returned no answer to show.");
    }
    if !answer.sources.is_empty() {
        println!("Sources:");
        for source in answer.sources {
            let link = source
                .link
                .map_or_else(String::new, |url| format!(" {url}"));
            println!("  - {}{link}", source.title);
        }
    }
    if let Some(line) = answer.withheld.line() {
        println!("{line}");
    }
    Ok(())
}

/// Parses `<provider>[@peer[:folder]] [--model <name>] [--effort <level>]
/// [--context <window>] <prompt>`.
fn parse_task(rest: &str) -> Result<(LlmTask, Option<String>)> {
    const USAGE: &str = concat!(
        "usage: <provider>[@peer[:folder]] [--model <name>] [--effort <level>] ",
        "[--context max|default] <prompt>"
    );
    let (target, mut prompt) = rest.trim().split_once(' ').context(USAGE)?;
    let (provider, peer) = match target.split_once('@') {
        Some((provider, peer)) => (provider, Some(peer)),
        None => (target, None),
    };
    let (peer, share) = match peer.map(|p| p.split_once(':').unwrap_or((p, ""))) {
        Some((peer, share)) => (Some(peer.to_owned()), Some(share).filter(|s| !s.is_empty())),
        None => (None, None),
    };
    let provider = Provider::from_str(provider, true).map_err(|e| anyhow!("{e}"))?;
    // `--model <name>`, `--effort <level>` and `--context <window>` right after the target
    // pick them.
    let (mut model, mut effort, mut context) = (None, None, None);
    loop {
        let start = prompt.trim_start();
        let (flag, after) = match (
            start.strip_prefix("--model"),
            start.strip_prefix("--effort"),
            start.strip_prefix("--context"),
        ) {
            (Some(after), _, _) => ("--model", after),
            (_, Some(after), _) => ("--effort", after),
            (_, _, Some(after)) => ("--context", after),
            _ => break,
        };
        if !after.starts_with(char::is_whitespace) {
            bail!("{USAGE}");
        }
        let (value, rest) = after.trim_start().split_once(' ').context(USAGE)?;
        match flag {
            "--model" => {
                if model.is_some() {
                    bail!("--model is given twice");
                }
                proofkin::models::check_name(value)?;
                model = Some(value.to_owned());
            }
            "--effort" => {
                if effort.is_some() {
                    bail!("--effort is given twice");
                }
                proofkin::models::check_effort(value)?;
                effort = Some(value.to_ascii_lowercase());
            }
            _ => {
                if context.is_some() {
                    bail!("--context is given twice");
                }
                proofkin::models::check_context(value)?;
                context = Some(value.to_ascii_lowercase());
            }
        }
        prompt = rest;
    }
    if prompt.trim().is_empty() {
        bail!("{USAGE}");
    }
    let mut task = LlmTask::new(provider, prompt.trim());
    task.model = model;
    task.effort = effort;
    task.context_window = context;
    task.title = Some(proofkin::llm::title_of(prompt.trim()));
    if let Some(share) = share {
        task = task.in_share(share);
    }
    Ok((task, peer))
}

/// The peer `/delegate` gives `task` to: the named one, the least busy member that can
/// run it of a squad named `#squad` (and the squad's name), or the first that serves
/// its provider.
fn pick_peer(
    agent: &Agent,
    squads: &SquadStore,
    task: &LlmTask,
    name: Option<String>,
) -> Result<(LlmTask, Choice, Option<String>)> {
    if let Some(squad) = name.as_deref().and_then(|n| n.strip_prefix('#')) {
        let choice = proofkin::plan::squad_choice(agent, squads, squad, task, &Default::default())?;
        return Ok((task.clone(), choice, Some(squad.to_owned())));
    }
    let peer = match name {
        Some(name) => agent
            .peers()
            .into_iter()
            .find(|p| p.name == name)
            .ok_or_else(|| {
                agent
                    .local_peer_pause(&name)
                    .map_or_else(|| anyhow!("no peer named {name}"), anyhow::Error::from)
            })?,
        None => agent
            .find_peer(task.provider)
            .ok_or_else(|| anyhow!("no peer serves {}", task.provider))?,
    };
    if let Some(pause) = peer.pause() {
        return Err(pause.into());
    }
    let choice = Choice {
        peer,
        note: None,
        why: None,
    };
    Ok((task.clone(), choice, None))
}

/// Delegates `task` to `peer`. A squad's task moves on to another member while one
/// turns it down or goes away before running it, as a plan step on the squad does;
/// then it says which member ran it.
async fn delegate_cli(
    agent: &Agent,
    squads: &SquadStore,
    squad: Option<&str>,
    mut peer: proofkin::PeerInfo,
    task: LlmTask,
) -> (Option<String>, Result<proofkin::Ran>) {
    let mut tried = std::collections::HashSet::new();
    loop {
        let delivered = agent.delegate_verified(peer.id, task.clone()).await;
        if let Some(squad) = squad
            && let Some(why) = proofkin::plan::movable(&delivered)
        {
            tried.insert(peer.name.clone());
            if let Ok(next) = proofkin::plan::squad_choice(agent, squads, squad, &task, &tried) {
                println!("task moves from {} to {}: {why}", peer.name, next.peer.name);
                if let Some(why) = next.why {
                    println!("{why}");
                }
                peer = next.peer;
                continue;
            }
        }
        let result = delivered.and_then(|d| {
            if d.ok {
                Ok(proofkin::Ran::new(d.output, d.model))
            } else {
                Err(anyhow!("{}", d.output))
            }
        });
        return (squad.map(|_| peer.name), result);
    }
}

enum TaskControl {
    Standalone(tokio::task::AbortHandle),
    Plan(RunningPlan),
}

struct RunningPlan {
    cancellation: RunCancellation,
    /// Whether the saved run was cancelled, or an answer won the race.
    saved: tokio::sync::oneshot::Receiver<Result<bool, String>>,
}

impl RunningPlan {
    async fn saved(self) -> Result<bool, String> {
        self.saved
            .await
            .map_err(|_| "the plan stopped before its run was saved".to_owned())?
    }
}

/// Last task number, and running tasks by number with their label and cancel handle.
type TaskTable = (u64, std::collections::BTreeMap<u64, (String, TaskControl)>);

/// Tasks started from the prompt, numbered so `/cancel <n>` can stop them.
#[derive(Clone, Default)]
struct RunningTasks {
    inner: Arc<std::sync::Mutex<TaskTable>>,
}

impl RunningTasks {
    fn spawn(
        &self,
        label: String,
        plan: Option<RunningPlan>,
        task: impl std::future::Future<Output = ()> + Send + 'static,
    ) -> u64 {
        let mut guard = self.inner.lock().unwrap();
        guard.0 += 1;
        let n = guard.0;
        let this = self.clone();
        let handle = tokio::spawn(async move {
            task.await;
            this.inner.lock().unwrap().1.remove(&n);
        });
        let control = match plan {
            Some(plan) => TaskControl::Plan(plan),
            None => TaskControl::Standalone(handle.abort_handle()),
        };
        guard.1.insert(n, (label, control));
        n
    }

    fn list(&self) -> Vec<(u64, String)> {
        let guard = self.inner.lock().unwrap();
        guard
            .1
            .iter()
            .map(|(n, (label, _))| (*n, label.clone()))
            .collect()
    }

    /// Stops task `n`, waiting for a plan's final record before returning to the prompt.
    async fn cancel(&self, n: u64, by: &str) -> Result<Option<String>, String> {
        let Some((label, control)) = self.inner.lock().unwrap().1.remove(&n) else {
            return Ok(None);
        };
        match control {
            TaskControl::Standalone(handle) => handle.abort(),
            TaskControl::Plan(plan) => {
                plan.cancellation.request(by);
                if !plan.saved().await? {
                    return Ok(None);
                }
            }
        }
        Ok(Some(label))
    }

    /// Terminal plans aren't journaled. Stop and save them before leaving the prompt.
    async fn stop_plans(&self, by: &str) {
        let running = std::mem::take(&mut self.inner.lock().unwrap().1);
        for (_, control) in running.values() {
            if let TaskControl::Plan(plan) = control {
                plan.cancellation.request(by);
            }
        }
        for (label, control) in running.into_values() {
            if let TaskControl::Plan(plan) = control
                && let Err(e) = plan.saved().await
            {
                eprintln!("{label}: {e}");
            }
        }
    }
}

/// ` [digital worker of alice: role]`-style suffix for a peer.
fn peer_kind(peer: &proofkin::PeerInfo) -> String {
    match (&peer.owner, &peer.role) {
        (Some(owner), Some(role)) => format!(" [digital worker of {owner}: {role}]"),
        (Some(owner), None) => format!(" [digital worker of {owner}]"),
        (None, Some(role)) => format!(" [{role}]"),
        (None, None) => String::new(),
    }
}

fn print_step(id: &str, state: &StepState) {
    match state {
        StepState::Waiting => println!("  step {id}: waiting"),
        StepState::WaitingForPeer { progress } => {
            println!("  step {id}: {}", progress.text);
        }
        StepState::Running {
            peer,
            progress: Some(progress),
        } => {
            let line = progress_line(progress, now_ms());
            if let Some(activity) = &progress.activity {
                println!("  step {id}: {peer}: {line} · {}", activity.describe());
            } else {
                println!("  step {id}: {peer}: {line}");
            }
        }
        StepState::Running { peer, .. } => println!("  step {id}: running on {peer}"),
        StepState::Done {
            peer,
            output,
            evidence,
            verified,
            model,
            note,
            ..
        } => {
            println!(
                "=== step {id} on {peer}{} ===\n{output}\n=== end ===",
                model
                    .as_deref()
                    .map(|m| format!(" · {m}"))
                    .unwrap_or_default()
            );
            print_evidence(evidence.as_ref(), *verified);
            print_note(note.as_deref());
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
            println!(
                "=== step {id}{}{} failed: {error}",
                peer.as_deref()
                    .map(|p| format!(" on {p}"))
                    .unwrap_or_default(),
                model
                    .as_deref()
                    .map(|m| format!(" · {m}"))
                    .unwrap_or_default()
            );
            print_evidence(evidence.as_ref(), *verified);
            print_note(note.as_deref());
        }
        StepState::Skipped { reason } => println!("  step {id}: skipped ({reason})"),
        StepState::Cancelled { by, .. } => println!("  step {id}: cancelled by {by}"),
    }
}

/// What a finished step's result says about where it ran (see `StepState::note`).
fn print_note(note: Option<&str>) {
    if let Some(note) = note {
        println!("  note: {note}");
    }
}

fn print_evidence(evidence: Option<&proofkin::evidence::Evidence>, verified: bool) {
    if let Some(e) = evidence {
        println!(
            "  evidence: signed by {} ({}) {}",
            e.signer,
            e.signer_id.chars().take(10).collect::<String>(),
            if verified {
                "✓ verified"
            } else {
                "✗ NOT valid"
            }
        );
    }
}

fn print_result(label: &str, result: Result<proofkin::Ran>) {
    match result {
        Ok(ran) => println!(
            "=== {label}{} ===\n{}\n=== end ===",
            ran.shown_model()
                .map(|m| format!(" · {m}"))
                .unwrap_or_default(),
            ran.output
        ),
        Err(e) => eprintln!("=== {label} failed: {e:#}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_definition_is_valid() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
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

    #[test]
    fn service_install_accepts_agent_options_after_double_dash_for_its_profile() {
        let cli = Cli::try_parse_from([
            "proofkin",
            "service",
            "install",
            "--profile",
            "worker",
            "--",
            "--ui",
            "--ui-port",
            "7420",
            "--workspace",
            "my workspace",
        ])
        .unwrap();
        let Some(Command::Service(ServiceCommand::Install { profile, args })) = cli.command else {
            panic!("expected a service install");
        };
        assert_eq!(
            args,
            ["--ui", "--ui-port", "7420", "--workspace", "my workspace"]
        );
        let run = service_agent_args(&profile.name, &args).unwrap();
        assert_eq!(run.profile.as_deref(), Some("worker"));
        assert!(run.ui);
        assert_eq!(run.ui_port, Some(7420));
        assert_eq!(run.workspace, PathBuf::from("my workspace"));
        assert!(service_agent_args("worker", &[]).is_ok());
        for invalid in [
            vec!["--profile", "different"],
            vec!["--upgrade"],
            vec!["profile", "delete"],
        ] {
            assert!(
                service_agent_args(
                    "worker",
                    &invalid.into_iter().map(str::to_owned).collect::<Vec<_>>()
                )
                .is_err()
            );
        }
        assert!(
            Cli::try_parse_from([
                "proofkin",
                "service",
                "install",
                "--profile",
                "worker",
                "--ui"
            ])
            .is_err()
        );
    }

    #[test]
    fn delegated_tasks_may_name_their_model_right_after_the_target() {
        let (task, peer) = parse_task("copilot@worker:repo --model gpt-5.5 Fix the build").unwrap();
        assert_eq!(
            (
                task.model.as_deref(),
                peer.as_deref(),
                task.share.as_deref()
            ),
            (Some("gpt-5.5"), Some("worker"), Some("repo"))
        );
        assert_eq!(task.prompt, "Fix the build");
        let (plain, _) = parse_task("claude Explain --model in the README").unwrap();
        assert_eq!(
            (plain.model, plain.prompt.as_str()),
            (None, "Explain --model in the README")
        );
        for bad in [
            "copilot --model",
            "copilot --model gpt-5.5",
            "copilot --model `x` Do it",
            "copilot --modelx Do it",
            "copilot --effort turbo Do it",
            "copilot --effort max --effort low Do it",
            "copilot --effort max",
        ] {
            assert!(parse_task(bad).is_err(), "{bad}");
        }
        // --effort goes with --model, in either order.
        let (task, _) = parse_task("copilot@worker --effort MAX --model gpt-5.5 Fix it").unwrap();
        assert_eq!(
            (
                task.model.as_deref(),
                task.effort.as_deref(),
                task.prompt.as_str()
            ),
            (Some("gpt-5.5"), Some("max"), "Fix it")
        );
        let (task, _) = parse_task("codex --effort low Fix it").unwrap();
        assert_eq!((task.model, task.effort.as_deref()), (None, Some("low")));
    }

    #[test]
    fn ask_and_delegate_take_a_context_window_like_effort() {
        let (task, peer) = parse_task("copilot@w --context MAX --effort low Fix it").unwrap();
        assert_eq!(task.context_window.as_deref(), Some("max"));
        assert_eq!(task.effort.as_deref(), Some("low"));
        assert_eq!(peer.as_deref(), Some("w"));
        assert_eq!(task.prompt, "Fix it");
        let (task, _) = parse_task("claude --context default Explain it").unwrap();
        assert_eq!(task.context_window.as_deref(), Some("default"));
        let (task, _) = parse_task("codex Explain --context in the README").unwrap();
        assert_eq!(task.context_window, None);
        for bad in [
            "copilot --context huge Do it",
            "copilot --context max --context default Do it",
            "copilot --context max",
            "copilot --contextmax Do it",
        ] {
            assert!(parse_task(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn runs_verify_takes_a_folder_alone_or_an_id_with_a_profile() {
        let parse = |args: &[&str]| Cli::try_parse_from([&["proofkin"], args].concat()).is_ok();
        assert!(parse(&["runs", "verify", "--dir", "some/run"]));
        assert!(parse(&[
            "runs",
            "verify",
            "20261115-1",
            "--profile",
            "boss"
        ]));
        assert!(!parse(&["runs", "verify", "20261115-1"]));
        assert!(!parse(&["runs", "verify"]));
    }

    #[test]
    fn the_web_ui_reuses_its_saved_port_unless_it_is_missing_unreadable_or_taken() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui-port");
        assert_eq!(saved_ui_port(&path), 0);
        std::fs::write(&path, "not a port").unwrap();
        assert_eq!(saved_ui_port(&path), 0);
        let taken = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = taken.local_addr().unwrap().port();
        std::fs::write(&path, port.to_string()).unwrap();
        assert_eq!(saved_ui_port(&path), 0);
        drop(taken);
        assert_eq!(saved_ui_port(&path), port);
    }

    #[test]
    fn all_checks_include_the_rehearsal_only_once_there_is_one() {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["design", "review"] {
            std::fs::create_dir(dir.path().join(folder)).unwrap();
        }
        let all = spec_checks("all", dir.path()).unwrap();
        assert!(all.contains(&"review:decks") && !all.contains(&"review:rehearsal"));
        assert!(!all.contains(&"review:findings"));
        std::fs::write(dir.path().join("review/ai-review.md"), "# Review\n").unwrap();
        assert!(
            spec_checks("all", dir.path())
                .unwrap()
                .contains(&"review:findings")
        );
        std::fs::write(dir.path().join("review/rehearsal.md"), "# Rehearsal\n").unwrap();
        assert!(
            spec_checks("all", dir.path())
                .unwrap()
                .contains(&"review:rehearsal")
        );
        assert_eq!(
            spec_checks("rehearsal", dir.path()).unwrap(),
            ["review:rehearsal"]
        );
    }

    #[test]
    fn civil_dates() {
        assert_eq!(civil_date(0), "1970-01-01");
        assert_eq!(civil_date(11_016), "2000-02-29");
        assert_eq!(civil_date(20_772), "2026-11-15");
    }

    #[test]
    fn models_allow_takes_the_models_the_efforts_or_both() {
        let allow = |args: &[&str]| {
            let args = [
                &["proofkin", "models", "allow", "copilot"],
                args,
                &["--profile", "w"],
            ]
            .concat();
            match Cli::try_parse_from(args) {
                Ok(Cli {
                    command:
                        Some(Command::Models(ModelsCommand::Allow {
                            models, efforts, ..
                        })),
                    ..
                }) => Some((models, efforts)),
                _ => None,
            }
        };
        let list = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            allow(&["gpt-5.5,claude-opus-5.5"]),
            Some((list(&["gpt-5.5", "claude-opus-5.5"]), None))
        );
        assert_eq!(
            allow(&["--efforts", "low,medium"]),
            Some((Vec::new(), Some(list(&["low", "medium"]))))
        );
        assert_eq!(
            allow(&["any", "--efforts", "any"]),
            Some((list(&["any"]), Some(list(&["any"]))))
        );
        assert_eq!(allow(&[]), None, "models, efforts or both");
    }

    #[test]
    fn models_default_and_allow_take_context_windows_like_efforts() {
        let parse = |args: &[&str]| {
            let args = [&["proofkin", "models"], args, &["--profile", "w"]].concat();
            match Cli::try_parse_from(args) {
                Ok(Cli {
                    command: Some(Command::Models(command)),
                    ..
                }) => Some(command),
                _ => None,
            }
        };
        let contexts = match parse(&["allow", "claude", "--contexts", "default"]) {
            Some(ModelsCommand::Allow {
                models, contexts, ..
            }) if models.is_empty() => contexts,
            _ => None,
        };
        assert_eq!(contexts, Some(vec!["default".to_owned()]));
        let context = match parse(&["default", "copilot", "m", "--context", "max"]) {
            Some(ModelsCommand::Default { context, .. }) => context,
            _ => None,
        };
        assert_eq!(context.as_deref(), Some("max"));
    }
}
