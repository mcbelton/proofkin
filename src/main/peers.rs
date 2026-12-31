use super::*;
use proofkin::settings_history::Origin;

#[derive(Subcommand)]
pub(super) enum PeersCommand {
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
agent's own --access, and at most --tasks-per-hour of them in any hour: 60 for one of your
own peers (--own), 5 for another person's peer, 20 otherwise. A pull request step's review,
CI-fix and conflict rounds count once, as the step's task. Another person's peer
(--other-person) gets least privilege by default: workspace-write access, 5 tasks an hour,
no upgrades and no control; full access for it needs --allow-shell, since it runs shell
commands. A running agent takes the change at once and applies it from the peer's next task;
an agent that can't says the change waits for its restart.")]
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
        /// Maximum tasks this peer may delegate per hour (default: 60 for one of your own
        /// peers, marked with --own; 5 for another person's peer; 20 otherwise).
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
    /// Refuse connections from a peer without a notice. A running agent disconnects it within
    /// seconds, and the command says whether it did.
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
A running agent uses it within seconds, as after the web UI's Change…: in plan checks,
placement, topic sharing and the peer's next task, and the peer sees a folder it gets back.
The command says whether the agent does, or when the change applies instead.")]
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
  proofkin peers machine-readings carol off --profile worker
A running agent uses it within seconds, and the command says whether it does.")]
    MachineReadings {
        /// Peer name or endpoint id.
        peer: String,
        #[arg(value_enum)]
        setting: Switch,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Let this agent start an allowlisted member's Microsoft Dev Box, or stop (default: off).
    /// It starts the Dev Box the member told it it is (`proofkin agent devbox` there) when work
    /// waits for the member while it is away: a plan step it was running or that is pinned to
    /// it, or squad work it could take while the squad's other members that could are full. It
    /// uses your Azure sign-in on this machine and Microsoft's Dev Box MCP server (Node.js 18 or
    /// later), starts it at most once every 15 minutes, and never stops, restarts or hibernates
    /// it.
    #[command(after_help = "\
examples:
  proofkin peers devbox-wake belton-devbox on --profile boss
  proofkin peers devbox-wake belton-devbox off --profile boss")]
    DevboxWake {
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
  proofkin peers github carol --off --profile boss
A running agent uses it within seconds, and the command says whether it does.")]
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
    /// Remove a peer from the allowlist. A running agent disconnects it within seconds, and the
    /// command says whether it did.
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

#[derive(ClapArgs)]
pub(super) struct PeerStateArgs {
    /// The peer's name or endpoint id.
    peer: String,
    /// When taking it offline, stop running work immediately.
    #[arg(long)]
    now: bool,
    #[command(flatten)]
    profile: ProfileArg,
}

async fn change_peer_state(args: PeerStateArgs, state: ControlState) -> Result<()> {
    let profile = Profile::open(&args.profile.name)?;
    if state == ControlState::Paused && !profile.is_running() {
        let name = profile.set_peer_paused_from(&args.peer, true, &Origin::cli())?;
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

pub(super) async fn run_peers(command: PeersCommand) -> Result<()> {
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
                profile.update_trust_from(&Origin::cli(), |trust| {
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
                    // One of the owner's own delegates more an hour (#2205).
                    let tasks_per_hour = tasks_per_hour
                        .unwrap_or(DefaultGrant::for_entry(other, own).tasks_per_hour);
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
            // A running agent takes it now, from the peer's next task (#2205).
            if profile.is_running() {
                match Agent::request_running_allowlist(&profile, ticket.addr.id).await {
                    Ok(_) => println!(
                        "The running agent applies it from {name}'s next task, and tells {name} \
                         its hourly limit now."
                    ),
                    Err(error) => println!(
                        "The running agent couldn't take it now ({error:#}): the change waits \
                         for the agent's restart."
                    ),
                }
            }
        }
        PeersCommand::Ignore { id, profile } => {
            let id = id
                .parse::<iroh::EndpointId>()
                .map_err(|_| anyhow::anyhow!("not a full endpoint id: {id}"))?;
            let profile = Profile::open(&profile.name)?;
            profile.update_trust_from(&Origin::cli(), |trust| {
                trust.ignore(id);
                Ok(())
            })?;
            println!("profile '{}': ignored {id}", profile.name);
            let asked = Agent::request_running_allowlist(&profile, id);
            let used = "The running agent uses it now: it closed the peer's connections and \
                        refuses new ones.";
            super::squads::say_when_used(&profile, asked, used).await;
        }
        PeersCommand::List { profile } => {
            let profile = Profile::open(&profile.name)?;
            let advertised = profile.peer_pause_reports()?;
            let trust = profile.trust()?;
            let owners = proofkin::trust::Own::of(&profile);
            // What a restart its owner asked for waits for, while its agent runs (#1800).
            if let Some(wait) = proofkin::agent::RestartWait::read(&profile) {
                println!("profile '{}': {}", profile.name, wait.text());
            }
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
                let wake = if trust.devbox_wake.contains(&p.id) {
                    "; may start its Dev Box"
                } else {
                    ""
                };
                println!(
                    "  {:<16} {}  {rights}; upgrades {upgrades}; control {control}{m365}{proven}{typed}{agents}{own}{pause}{held}{person}{wake}",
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
            let name =
                Profile::open(&profile.name)?.set_peer_paused_from(&peer, false, &Origin::cli())?;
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
            let (name, _) = profile.update_trust_from(&Origin::cli(), |trust| {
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
            let (name, _) = profile.update_trust_from(&Origin::cli(), |trust| {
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
            let ((id, name), _) = profile.update_trust_from(&Origin::cli(), |trust| {
                let id = trust
                    .peers
                    .iter()
                    .find(|p| p.name == peer || p.id.to_string() == peer)
                    .map(|p| p.id);
                id.and_then(|id| Some((id, trust.set_own(&id, own)?)))
                    .with_context(|| {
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
            let used = format!(
                "The running agent uses it now, in plan checks, placement, topic sharing and \
                 {name}'s next task; {name}, if connected, sees the folders it may use now."
            );
            let asked = Agent::request_running_allowlist(&profile, id);
            super::squads::say_when_used(&profile, asked, &used).await;
        }
        PeersCommand::MachineReadings {
            peer,
            setting,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let share = setting == Switch::On;
            let ((id, name), _) = profile.update_trust_from(&Origin::cli(), |trust| {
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
                Ok((id, name))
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
            let asked = Agent::request_running_allowlist(&profile, id);
            let used = format!("The running agent uses it now, in what it sends {name}.");
            super::squads::say_when_used(&profile, asked, &used).await;
        }
        PeersCommand::DevboxWake {
            peer,
            setting,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let on = setting == Switch::On;
            let said = proofkin::devbox_wake::set_waking_from(&profile, &peer, on, &Origin::cli())?;
            println!("profile '{}': {said}", profile.name);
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
            let ((id, name), _) = profile.update_trust_from(&Origin::cli(), |trust| {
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
                Ok((id, entry.name.clone()))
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
            let asked = Agent::request_running_allowlist(&profile, id);
            let used = format!("The running agent uses it now, in what it shows of {name}.");
            super::squads::say_when_used(&profile, asked, &used).await;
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
            let (removed, _) = profile.update_trust_from(&Origin::cli(), |trust| {
                let ids: Vec<iroh::EndpointId> = trust
                    .peers
                    .iter()
                    .filter(|p| p.name == peer || p.id.to_string() == peer)
                    .map(|p| p.id)
                    .collect();
                if !trust.remove(&peer) {
                    bail!("no allowlisted peer {peer} in profile '{}'", profile.name);
                }
                Ok(ids)
            })?;
            println!("profile '{}': removed {peer}", profile.name);
            let asked = async {
                for id in removed {
                    Agent::request_running_allowlist(&profile, id).await?;
                }
                Ok(())
            };
            let used = "The running agent uses it now: it closed the peer's connections, and the \
                        tasks it gave the peer stop.";
            super::squads::say_when_used(&profile, asked, used).await;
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
                let (_, trust) = profile.update_trust_from(&Origin::cli(), |trust| {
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
            let (entry, _) = profile.update_trust_from(&Origin::cli(), |trust| {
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
                Err(error) => {
                    println!(
                        "Couldn't tell {} that you dropped it ({error:#}).",
                        entry.name
                    );
                    // The running agent may have dropped it without reaching it, or not have
                    // answered at all.
                    let asked = Agent::request_running_allowlist(&profile, entry.id);
                    let used = "The running agent uses it now: it closed the peer's connections \
                                and refuses new ones.";
                    super::squads::say_when_used(&profile, asked, used).await;
                }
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
