use super::*;

/// In WSL, the link to the Windows that hosts this agent, `endpoint`, whose machine ID bosses
/// count it with (#2268); none elsewhere. When it can't read it, it says why, and bosses
/// count it as a machine of its own.
fn wsl_host(endpoint: &iroh::EndpointId) -> Option<proofkin::machine_link::HostLink> {
    let facts = proofkin::work_folders::SystemFacts;
    let own_home = proofkin::profile::home_is_the_accounts();
    proofkin::machine_link::host_of(&facts, endpoint, own_home).unwrap_or_else(|why| {
        eprintln!(
            "This agent runs in WSL, but bosses count it as a machine of its own, apart from its \
             Windows host's agents and their task budget: {why}. It reads its host again when \
             it starts."
        );
        None
    })
}

fn automatic_resumes(profile: &Profile, agent: &Agent) -> proofkin::resume::automatic::Retrier {
    let work_agent = agent.clone();
    let owner = profile.clone();
    proofkin::resume::automatic::Retrier::new(
        agent.clone(),
        profile.clone(),
        move |retries, ready| {
            // Without the web UI nothing could release what it carries over (#2454).
            if let Some(held) = ready.carried.needs_web_ui() {
                anyhow::bail!(
                    "it would hold {held}, which only the web UI releases: resume it there"
                );
            }
            let agent = work_agent.clone();
            let owner = owner.clone();
            tokio::spawn(async move {
                let earlier = ready.resumed.earlier.id.clone();
                let run = match ready.run(&agent, print_step).await {
                    Ok(run) => run,
                    Err(e) => {
                        eprintln!(
                            "run {earlier} needs the owner: could not resume automatically: {e:#}"
                        );
                        return;
                    }
                };
                println!("Evidence run {}: {}", run.id, run.verdict_line());
                if owner.runs_dir().join(&run.id).join("run.json").is_file() {
                    retries.saved(&run);
                    proofkin::tracker::close_what_ended(&owner, &run).await;
                }
            });
            Ok(())
        },
        |line| eprintln!("{line}"),
    )
}

pub(super) async fn run_join(args: proofkin::join::JoinArgs) -> Result<()> {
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

pub(super) async fn run_agent(args: RunArgs) -> Result<ExitCode> {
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
    // The run of a digital worker that its owner's agent started: once that agent stopped it,
    // none of its processes takes the profile again, whenever it comes to it.
    let run = proofkin::workers::supervised_run(&profile);
    let stopped = || -> Result<bool> {
        let permitted = run.as_deref().map(|run| profile.permits_run(run));
        Ok(!permitted.transpose()?.unwrap_or(true))
    };
    // One agent per profile: two would share one identity.
    if proofkin::upgrade::restarting_profile(&profile.name) {
        // The replacement is spawned before the old process releases its ports and lock.
        let closed = tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                // An owner's agent of an older version names no run: its input closing tells.
                // Before the first look too: time for the input's thread to see that it closed.
                tokio::time::sleep(Duration::from_millis(100)).await;
                if owner_input.as_ref().is_some_and(|input| input.is_closed()) || stopped()? {
                    return anyhow::Ok(true);
                }
                if !profile.is_running() {
                    return Ok(false);
                }
            }
        })
        .await
        .context("the old agent did not finish shutting down after the upgrade")??;
        // Its owner's agent stopped this worker during the upgrade, and may have said so by now:
        // it doesn't take the profile again.
        if closed {
            println!("Stopped by its owner's agent before it started again after the upgrade.");
            return Ok(ExitCode::SUCCESS);
        }
    }
    let already_stopped = "Stopped by its owner's agent before it started.";
    if stopped()? {
        println!("{already_stopped}");
        return Ok(ExitCode::SUCCESS);
    }
    let _instance = profile.lock_instance_for(run.as_deref())?;
    // Again, now that it has the lock: the owner's agent looks at the lock only after it took
    // the permit back, so a stop that missed this process is seen here.
    if stopped()? {
        println!("{already_stopped}");
        return Ok(ExitCode::SUCCESS);
    }
    // Its tasks never start in a work folder that is gone (#2268): it makes it, or says why it
    // can't and how to fix it. Without the drive it is on, it starts and takes no work (#5056).
    let mut drive = proofkin::agent::WorkDrive::of(&profile)?;
    drive.start(service).await?;
    // Before anything starts: a profile in use refuses to start under a new identity.
    let key = profile.identity()?;
    // Whether this machine is company-managed, and the Dev Box it is, which its hello tells its
    // bosses (#2311, #886): found out while the rest starts.
    let machine_facts = tokio::spawn(device::machine_facts(profile.clone()));
    // The owner-pause listing belongs to this agent's connections, not an earlier run.
    if let Err(error) = std::fs::remove_file(profile.peer_pause_reports_path())
        && error.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!("could not clear the old peer pause reports: {error}");
    }
    let executor: Option<Arc<SdkExecutor>> = if args.providers.is_empty() {
        None
    } else {
        Some(loop {
            let started = SdkExecutor::start(ExecutorConfig {
                providers: args.providers.clone(),
                bridge_script: args.bridge.path(),
                profile: profile.clone(),
            });
            match started.await {
                Ok(executor) => break executor,
                // Claude and Codex run in Node.js, which went with the drive.
                Err(error) if drive.took_node() => {
                    eprintln!("its models can't start without the work drive: {error:#}");
                    drive.until_back().await?;
                }
                Err(error) => return Err(error),
            }
        })
    };
    let local = TaskContext::new(args.access, std::path::absolute(&args.workspace)?);
    // A digital worker takes no task with more access in a folder than its owner allows there
    // now (#4327), however it is started.
    let lowered = proofkin::workers::follow::at_start(&profile)
        .context("could not check this digital worker's shared folders against its owner's")?;
    let shares = profile.shares()?;
    // Test only: the UX check's stand-in peers (e2e/), allowlisted before the agent loads its
    // allowlist. Only a build with the test-peers feature has them.
    #[cfg(feature = "test-peers")]
    let test_peers = proofkin::test_peers::TestPeers::from_env()?;
    #[cfg(feature = "test-peers")]
    if let Some(peers) = &test_peers {
        peers.allow(&profile)?;
        if args.ui
            && args.network == Network::Local
            && args.listen.is_some_and(|a| a.ip().is_loopback())
            && args.ui_listen.is_none_or(|ip| ip.is_loopback())
            && let Some(ms) = std::env::var_os("PROOFKIN_TEST_NOW")
        {
            let ms: u64 = ms.to_string_lossy().parse().context("PROOFKIN_TEST_NOW")?;
            anyhow::ensure!(
                chrono::DateTime::from_timestamp_millis(i64::try_from(ms)?).is_some(),
                "PROOFKIN_TEST_NOW is outside the supported range"
            );
            anyhow::ensure!(
                proofkin::test_peers::FIXTURE_MS.set(ms).is_ok(),
                "the fixture clock is already set"
            );
        }
    }
    #[cfg(not(feature = "test-peers"))]
    if std::env::var_os("PROOFKIN_TEST_PEERS").is_some_and(|path| !path.is_empty()) {
        eprintln!(
            "PROOFKIN_TEST_PEERS is ignored: only a build with the test-peers feature has it"
        );
    }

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
        // In WSL, its tasks count with its Windows host's agents' (#2268).
        config.machine_host = wsl_host(&config.secret_key.public());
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
            config.offers_profile = Some(profile.clone());
        }
        config.role = profile.config.role.clone();
        config.display_name = profile.chosen_name();
        config.device = machine_facts.await?;
        // It wakes its members' Dev Boxes when work waits for them, where its owner turned
        // that on for a member (#886).
        config.devbox_waker = Some(Arc::new(proofkin::devbox_wake::Waker::new()?));
        config.models = profile.models();
        config.worktrees_dir = profile.worktrees_dir();
        config.work_drive = Some(drive);
        // It cleans what its tasks leave by itself, by its owner's limits (#1614).
        config.housekeeping = Some(profile.clone());
        // It tells its workers what its runs still need of their steps' branches (#4182).
        config.branch_needs = Some(profile.clone());
        // Task ids go on after a restart (a plan run resumed waits for its old ones).
        config.task_ids = Some(profile.task_ids_path());
        // The steps its kept plan runs wait for at peers, which the web UI's runs go on with:
        // named to each peer as it connects, so the peer keeps them until the runs send them
        // again, however long the restart takes (#1991). So are the lessons repair rounds its
        // lessons pull requests wait for, until the boss rejoins them (#2848).
        if args.ui {
            config.kept_steps = proofkin::ui::kept_plan_steps(&profile.runs_in_progress_dir());
            config.kept_repairs = proofkin::ui::kept_lessons_repairs(&profile);
        }
        config.pull_retries = Some(profile.clone());
        // Its forward of each repository its pull request steps on peers need listens for them,
        // and it sends them their events, so they start no forward of their own (#2803).
        config.github_events = Some(proofkin::github_events::hub().clone());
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
            // And the tools its models' shell needs, as they start in the sandbox of the Copilot
            // CLI's (#4895). On Windows it looks often whether there is a PowerShell 7 at all.
            if args.providers.contains(&Provider::Copilot) {
                config.tool_check = Some(Arc::new(proofkin::tool_check::InSandbox::default()));
            }
            if cfg!(windows) {
                config.shell_tools = Some(Arc::new(|| look(&Search::here())));
            }
            // And what GitHub answers about its linked repositories: access, single sign-on,
            // IP allow list and enterprise boundary (#1205).
            config.github_policy = Some(Arc::new(proofkin::github_policy::ProfilePolicy(
                profile.clone(),
            )));
            // A peer it lets control it can have a new repository it made linked here.
            config.repo_link_profile = Some(profile.clone());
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
    for note in lowered {
        agent.report_worker_control(note.warn, note.text);
    }
    // What the factory publishes can change (the web UI, the command line): peers hear of it.
    agent.watch_catalog(Duration::from_secs(3));
    // So does which repositories' development lessons it tends (#4732).
    agent.watch_lessons_tended(&profile, Duration::from_secs(3));
    // Model settings changed while it runs (the CLI, the owner's) apply right away; so does
    // forbidding automatic approvals (the profile's or the enterprise's, #1209).
    agent.watch_models(
        profile.clone(),
        executor.clone().map(|e| e as Arc<dyn Executor>),
        Duration::from_secs(2),
    );
    // It brings the tools its models' shells need that its machine lacks (#4895), once what is on
    // its work drive is there to be found.
    if args.serve {
        let (agent, profile) = (agent.clone(), profile.clone());
        tokio::spawn(async move {
            agent.work_drive_there().await;
            proofkin::workers::tools::spawn(agent, profile);
        });
    }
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
        // Cargo can't start in its models' sandboxed shells where a toolchain home is a link
        // the sandbox can't follow (#3343).
        for home in proofkin::llm::policy::RustToolchain::unreachable_from_env() {
            eprintln!("warning: {}", home.warning());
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
    // The stand-in topics' links and Microsoft 365 searches the owner turned weekly refresh on
    // for are read again each week while the stand-in is on, on its own Work IQ budget.
    proofkin::standin::sources::spawn(&profile, Arc::new(|line: &str| println!("{line}")));
    // When a stand-in topic changes, the eval cases of the places that use it run again, and a
    // live place whose cases pass under the bar goes back to practice.
    proofkin::standin::going_live::spawn(
        &profile,
        executor.clone().map(|e| e as Arc<dyn Executor>),
        args.bridge.path(),
        Arc::new(|line: &str| println!("{line}")),
    );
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
    // The Inbox's requests are kept no longer than the stand-in log's retention period.
    tokio::spawn(proofkin::inbox::keep_pruned(profile.clone()));
    // A request deleted from the Inbox goes for good once its time to undo ends.
    tokio::spawn(proofkin::inbox::keep_deletes_purged(profile.clone()));
    // Every part of the agent that holds a repository's GitHub event subscription starts it
    // (#2522), a plan's pull request step, Fix main first, the tracker and merge rules as the
    // Inbox does, with the account the profile reaches the repository with.
    proofkin::github_events::hub().run_with(Arc::new(proofkin::github_events::Reached::new(
        profile.clone(),
        proofkin::repo_account::Cli::gh(),
    )));
    // The GitHub event subscriptions of the repositories the agent's parts hold are kept in the
    // profile for `proofkin doctor`, which runs in a process of its own.
    tokio::spawn(proofkin::github_events::keep(profile.clone()));
    // The Inbox's sources look for what people ask the owner for while a connected repository
    // is on for it; the agent's log says only how many requests they found.
    proofkin::inbox::sources::spawn(&profile, Arc::new(|line: &str| println!("{line}")));
    // The Inbox's triage sorts each request once, and again when it changes: cheap rules,
    // then the owner's model. Nothing acts on it; the agent's log says only how many.
    proofkin::inbox::triage::spawn(
        &profile,
        executor.clone().map(|e| e as Arc<dyn Executor>),
        args.bridge.path(),
        Arc::new(|line: &str| println!("{line}")),
    );
    // The owner's Inbox handlers run on the triaged requests of their kind, by Proofkin's
    // rules, and their model proposes what they may do; each proposal goes by its policy, with
    // the approvals rule and the away rule, and its action makes the change when the policy
    // lets it. The agent's log says only how many runs they made and what became of their
    // proposals.
    proofkin::inbox::actions::spawn(
        &profile,
        executor.clone().map(|e| e as Arc<dyn Executor>),
        args.bridge.path(),
        Arc::new(|line: &str| println!("{line}")),
    );
    // Each morning, the Inbox's digest of what waits for the owner goes through the profile's
    // sign-off notices: by mail in full, in Teams only its counts.
    proofkin::inbox::digest::spawn(&profile, Arc::new(|line: &str| println!("{line}")));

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
    #[cfg(feature = "test-peers")]
    if let Some(peers) = &test_peers {
        peers.connect(&agent).await?;
    }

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
    if profile.config.owner.is_none() {
        agent.watch_worker_folders(profile.clone(), Duration::from_secs(2));
    }
    if let Some(workers) = &workers {
        for (name, started) in workers.start_all().await {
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
            _ = agent.wait_worker_offline() => {
                proofkin::workers::end_if_stuck_offline(&agent);
                Ok(())
            }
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
    // The linked repositories' clones every 10 minutes, as the web UI keeps them current
    // (#1576): each read as it is is said once.
    let (reload, notices) = (
        profile.clone(),
        proofkin::github::clones::Notices::default(),
    );
    proofkin::github::clones::keep_current(
        &agent,
        move || Some(reload.reload().unwrap_or_else(|_| reload.clone())),
        move |updated| {
            let now = proofkin::runs::unix_now();
            for kept in notices.news(updated) {
                println!("! {}", kept.text(now));
            }
        },
    );
    // The agent factory's releases waiting for sign-offs, deployments for their canary, and
    // watched agents for their failures.
    if profile.config.owner.is_none() {
        if let Err(e) = proofkin::factory::FactoryStore::of(&profile)
            .recover_drafts(|name, reason| eprintln!("agent factory: {name}: {reason}"))
        {
            eprintln!("could not recover factory drafts: {e:#}");
        }
        if let Err(e) = proofkin::factory::FactoryStore::of(&profile).recover_web_work(
            &profile,
            |name, status| eprintln!("agent factory: {name}: {status:?}"),
            |e| eprintln!("agent factory: {}: {}", e.id, e.state),
        ) {
            eprintln!("could not recover factory work: {e:#}");
        }
        let changed: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(|name: &str| {
            println!("agent factory: {name} changed (proofkin factory show {name})")
        });
        proofkin::factory::signoff::spawn(
            proofkin::factory::FactoryStore::of(&profile),
            agent.clone(),
            changed.clone(),
        );
        // Agents deleted from the web UI go for good once their Undo time ends, though it
        // isn't shown this time.
        tokio::spawn(proofkin::factory::lifecycle::purge_trash(
            proofkin::factory::FactoryStore::of(&profile),
        ));
        // Failure observation reads records only: it needs no worker supervisor.
        tokio::spawn(proofkin::factory::observe::drive(
            profile.clone(),
            changed.clone(),
        ));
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
                Event::RestartWait {
                    wait: Some(wait),
                    begun: true,
                } => println!("{}", wait.text()),
                Event::RestartWait { .. } => {}
                Event::PeerControl { warn: _, text } => println!("{text}"),
                Event::PeerReview { warn: _, text } => println!("{text}"),
                Event::PeerAccount { warn: _, text } => println!("{text}"),
                Event::MachineNotice { .. } => {}
                Event::PeerBusy { .. }
                | Event::PeerModels { .. }
                | Event::PeerName { .. }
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
                Event::UsageCapReached { text, .. }
                | Event::GithubRateLow { text }
                | Event::PullRequestNotice { text } => {
                    println!("! {text}")
                }
                Event::LostStep { warn, text } => {
                    println!("{}{text}", if warn { "! " } else { "  " })
                }
                Event::NoticeFailed { title, error } => println!(
                    "! the Microsoft 365 notice of the sign-off \"{title}\" wasn't sent (it isn't sent again; the sign-off still waits): {error}"
                ),
                Event::UnusualDelegation { text, .. } => println!("! unusual delegation: {text}"),
                Event::PeerKey { warn, text } => {
                    println!("{}{text}", if warn { "! " } else { "" })
                }
                Event::ShareSuspended { text }
                | Event::PeersCountedOwn { text }
                | Event::PeerSignIn { text } => {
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
            _ = agent.wait_worker_offline() => {
                proofkin::workers::end_if_stuck_offline(&agent);
                break Ok(());
            }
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
            "/cancel" => {
                let rest = rest.trim();
                let (id, why) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
                let Ok(n) = id.parse::<u64>() else {
                    eprintln!("usage: /cancel <n> [why] (see /tasks)");
                    continue;
                };
                match tasks.cancel(n, agent.name(), why).await {
                    Ok(Some(label)) => println!("=== {label} cancelled (task {n})"),
                    Ok(None) => eprintln!("no running task {n}; see /tasks"),
                    Err(e) => eprintln!("{e}"),
                }
            }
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
                if let Some(wait) = agent.restart_wait() {
                    println!("  This agent: {}", wait.text());
                }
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
                let squads = agent.squads(&profile);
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
                let squads_now = agent.squads(&profile);
                let recipients = proofkin::plan::Recipients::of(&agent, &profile);
                // A peer reconnecting (e.g. both agents dialed at once) is waited for.
                agent.settle_peers().await;
                // The clones of its folders' repositories first: their plan conventions and
                // skills are read below, as the repositories have them now (#1576).
                let clones = match text.as_deref().map(Plan::parse) {
                    Ok(Ok(plan)) => {
                        let busy = agent.clone();
                        proofkin::github::clones::Clones::of(&profile)
                            .sparing(move |path| busy.works_in(path))
                            .update_plan(&plan, &agent.peers(), &squads_now)
                            .await
                    }
                    _ => Default::default(),
                };
                // The privacy guard's errors, with who can read the tracker and the
                // repositories its run works in read now (#2197).
                let guarded = match text.as_deref().map(Plan::parse) {
                    Ok(Ok(plan)) => {
                        proofkin::tracker::guard_problems(
                            &profile,
                            &plan,
                            &agent.peers(),
                            &squads_now,
                        )
                        .await
                    }
                    _ => Vec::new(),
                };
                let parsed = text.and_then(|text| {
                    let plan = Plan::parse(&text)?;
                    let peers = agent.peers();
                    let repos =
                        proofkin::tracker::work_repositories(&profile, &plan, &peers, &squads_now);
                    proofkin::tracker::check_plan(&profile, &plan, &repos)?;
                    let mut problems = proofkin::plan::preflight(
                        &plan,
                        &peers,
                        &squads_now,
                        &kb,
                        &skills,
                        &recipients,
                    );
                    let track_plan = tracks_plan(&plan);
                    if track_plan {
                        problems.extend(guarded);
                        problems.extend(proofkin::tracker::work_repo_warning(
                            &profile,
                            &plan,
                            &peers,
                            &squads_now,
                        ));
                    }
                    let conventions = proofkin::plan::conventions::Linked::of_plan(&profile, &plan);
                    problems.extend(conventions.check(
                        &text,
                        &peers,
                        &squads_now,
                        &skills,
                        &|folder| profile.config.plan_checks_in(folder),
                        None,
                    ));
                    problems.extend(conventions.unread_notes());
                    problems.extend(clones.problems());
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
                        for detail in &p.details {
                            println!("      {detail}");
                        }
                    }
                    // Each model step's model, effort and premium requests, and the plan's
                    // (#2269).
                    let estimate = proofkin::plan::estimate(&plan, &peers, &squads_now, &skills);
                    for step in &estimate.steps {
                        println!("  model step {}", step.text);
                    }
                    if !estimate.text.is_empty() {
                        println!("  {}", estimate.text);
                    }
                    if problems.iter().any(|p| p.error) {
                        bail!("the plan was not started: fix the errors above");
                    }
                    let ready = plan.prepare(&kb, &skills)?;
                    let work = proofkin::plan::work_context(&profile, &plan)?;
                    Ok((text, plan, ready, work, track_plan, repos))
                });
                match parsed {
                    Err(e) => eprintln!("{e:#}"),
                    Ok((text, plan, ready, work, track_plan, repos)) => {
                        let doing_work = match agent.try_work(proofkin::agent::WorkKind::PlanRun) {
                            Ok(guard) => guard,
                            Err(error) => {
                                eprintln!("{error:#}");
                                continue;
                            }
                        };
                        let squads = agent.squads(&profile);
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
                                // Terminal plans that name no tracker, project or repository's
                                // issue keep running untracked, as before.
                                let tracking = if track_plan {
                                    let info = proofkin::tracker::PlanInfo {
                                        text: Some(text.clone()),
                                        started: Some(started),
                                        repos: repos.clone(),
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
                                        // The privacy guard refused it: none of its steps runs.
                                        Err(err) if proofkin::tracker::refused(&err).is_some() => {
                                            eprintln!("The run was refused: {err:#}");
                                            cancellation.request(proofkin::tracker::REFUSED_BY);
                                            None
                                        }
                                        Err(err) => {
                                            eprintln!("The run isn't tracked: {err:#}");
                                            None
                                        }
                                    }
                                } else {
                                    None
                                };
                                let ctx = proofkin::plan::RunContext {
                                    run_id: Some(run_id.clone()),
                                    repos,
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
                                    // Where its steps' time, tokens and retries go, kept
                                    // beside its record (#2267).
                                    ledger: proofkin::run_ledger::Ledger::open(
                                        &runs_dir, &run_id, None,
                                    ),
                                    owner_profile: Some(profile.clone()),
                                    cancellation,
                                    // Its tasks wait in their members' queues at its
                                    // priority (#1839).
                                    order: proofkin::plan::RunOrder::new(
                                        None,
                                        plan.priority(),
                                        started.saturating_mul(1000),
                                        proofkin::plan::Order::default(),
                                    ),
                                    ..Default::default()
                                };
                                if let Some(tracking) = &tracking {
                                    ctx.ledger.tracked(&tracking.tracked);
                                }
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
                                run.holds = Some(proofkin::plan::RunHolds::of(&ctx.pauses.now()));
                                let snapshot = ctx.retries.now();
                                run.keep_retries(&snapshot);
                                run.retries = snapshot;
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
                                ctx.ledger.finish(&run);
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
                                proofkin::tracker::close_what_ended(&profile, &run).await;
                                proofkin::retro::finish(
                                    agent.local_executor(),
                                    &profile,
                                    &ready,
                                    &ctx.retro,
                                    &mut run,
                                    |line| eprintln!("{line}"),
                                )
                                .await;
                                proofkin::repo_lessons::finish(
                                    agent.local_executor(),
                                    &profile,
                                    &ready,
                                    &ctx.lessons,
                                    &run,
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
                    match agent.try_new_work(proofkin::agent::WorkKind::ChatQuestion) {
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
                    let work = match agent.try_new_work(proofkin::agent::WorkKind::Task) {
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
                let squads = agent.squads(&profile);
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
/// its provider. A work repository's folder goes only to a member on a company-managed
/// machine (#2311): a named one that isn't is refused, saying why, and the first that serves
/// is one that is.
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
    let refused = |peer: &proofkin::PeerInfo| {
        proofkin::plan::hand_refusal(agent, task.share.as_deref(), peer)
    };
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
        None => {
            let serving: Vec<proofkin::PeerInfo> = agent
                .peers()
                .into_iter()
                .filter(|p| p.capabilities.contains(&task.provider))
                .collect();
            serving
                .iter()
                .filter(|p| refused(p).is_none())
                // One without a PowerShell 7 for its model's shell would refuse it (#4895).
                .min_by_key(|p| (p.pause().is_some(), p.lacks_shell_for(task)))
                .cloned()
                .ok_or_else(|| match serving.first().and_then(refused) {
                    Some(why) => anyhow!("{why}"),
                    None => anyhow!("no peer serves {}", task.provider),
                })?
        }
    };
    if let Some(pause) = peer.pause() {
        return Err(pause.into());
    }
    if let Some(why) = refused(&peer) {
        bail!("{why}");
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
    async fn cancel(&self, n: u64, by: &str, why: &str) -> Result<Option<String>, String> {
        let why = proofkin::plan::control_reason(Some(why))?;
        let Some((label, control)) = self.inner.lock().unwrap().1.remove(&n) else {
            return Ok(None);
        };
        match control {
            TaskControl::Standalone(handle) => handle.abort(),
            TaskControl::Plan(plan) => {
                plan.cancellation.request_with_reason(by, why.as_deref());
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

pub(super) fn print_step(id: &str, state: &StepState) {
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
            judged: _,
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

/// Whether the run of a plan started at the terminal is tracked: the plan names a tracker, the
/// project whose tracker it is in, or a repository's issue.
fn tracks_plan(plan: &Plan) -> bool {
    plan.tracking_repo().is_some()
        || plan.boards_tracker().is_some()
        || plan.project.is_some()
        || plan
            .steps
            .iter()
            .any(|step| step.issue.as_ref().and_then(|issue| issue.repo()).is_some())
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

    /// `/delegate` without a name, as [`Agent::find_peer`], passes over a peer that says it has
    /// no PowerShell 7 for its models' shell (#4895), which would refuse the task.
    #[tokio::test]
    async fn delegate_without_a_name_prefers_a_peer_whose_model_gets_its_shell() {
        use proofkin::llm::{Access, LlmTask, Provider};
        use proofkin::shares::{DATA_SHARE, ShareStore};
        use proofkin::{AgentConfig, TrustedPeer};

        struct Serves;
        #[async_trait::async_trait]
        impl proofkin::llm::Executor for Serves {
            fn providers(&self) -> Vec<Provider> {
                vec![Provider::Copilot]
            }

            async fn execute(
                &self,
                _: &LlmTask,
                _: &proofkin::llm::TaskContext,
            ) -> Result<proofkin::llm::Ran> {
                unreachable!("no task runs")
            }
        }

        let data = tempfile::tempdir().unwrap();
        let config = |name: &str| {
            let mut config = AgentConfig::new(name, iroh::SecretKey::generate());
            config.network = proofkin::agent::Network::Local;
            config.bind = Some("127.0.0.1:0".parse().unwrap());
            config
        };
        let trusted = |name: &str, id: iroh::EndpointId| -> TrustedPeer {
            serde_json::from_value(serde_json::json!({
                "name": name, "id": id, "can_delegate": true,
                "access": "full", "shares": [DATA_SHARE],
            }))
            .unwrap()
        };
        let boss = config("boss");
        let boss_id = boss.secret_key.public();
        let (boss, _events) = Agent::bind(boss).await.unwrap();
        let mut workers = Vec::new();
        for (name, has_it) in [("a-lacking", false), ("b-has-it", true)] {
            let mut worker = config(name);
            worker.shares = ShareStore::with_data(data.path().to_path_buf());
            worker.shares.shares[0].max_access = Access::Full;
            worker.trust.allow(trusted("boss", boss_id));
            worker.executor = Some(Arc::new(Serves));
            worker.shell_tools = Some(Arc::new(move || {
                Some(vec![proofkin::protocol::ToolReport {
                    name: "PowerShell 7".into(),
                    ok: has_it,
                    ..Default::default()
                }])
            }));
            let (worker, events) = Agent::bind(worker).await.unwrap();
            boss.allow(trusted(name, worker.id()));
            boss.connect(worker.addr()).await.unwrap();
            workers.push((worker, events));
        }
        let task = LlmTask::new(Provider::Copilot, "Fix it");
        let told = async {
            while boss.peers().len() < 2 || !boss.peers().iter().any(|p| p.lacks_shell_for(&task)) {
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
        };
        let told = tokio::time::timeout(std::time::Duration::from_secs(30), told).await;
        told.expect("the boss learns it");

        let (_, choice, _) = pick_peer(&boss, &SquadStore::default(), &task, None).unwrap();
        assert_eq!(choice.peer.name, "b-has-it");
        assert_eq!(boss.find_peer(Provider::Copilot).unwrap().name, "b-has-it");
        boss.shutdown().await;
        for (worker, _) in workers {
            worker.shutdown().await;
        }
    }

    #[test]
    fn a_terminal_plan_in_a_project_is_tracked() {
        let tracked = |header: &str| {
            let text = format!("{header}work @worker:app Fix the build\n");
            tracks_plan(&Plan::parse(&text).unwrap())
        };
        assert!(tracked("project: shop\n"));
        assert!(tracked("tracker: acme/planning\n"));
        assert!(!tracked(""));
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
}
