use super::*;

#[derive(Subcommand)]
pub(super) enum PlanCommand {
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
    /// GitHub's merge API pins only the head, not the base: turn on the base branch's
    /// protection "Require branches to be up to date before merging" so GitHub makes the
    /// base check atomic.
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
    /// After how many minutes a peer's upgrade request hands its pull request rounds (review,
    /// CI-fix, conflict and update) to other members of their squads that can push to their
    /// branches with the repository's own account, or `off` (180 by default).
    UpgradeRoundDrain {
        /// Minutes (1 or more), or `off`.
        setting: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// For how many minutes, after a peer's provider refused a model when a step's session
    /// started there, placement skips that peer for steps that need that model (30 by
    /// default).
    ModelRefusal {
        /// Minutes (1 or more).
        #[arg(value_parser = clap::value_parser!(u32).range(1..))]
        minutes: u32,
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
    /// Fix main first (on by default for an agent that runs plans for its owner: it has squads,
    /// workers it delegates to or plan runs of its own; off for a worker): the boss takes the
    /// open P0 issues of its linked repositories as urgent work, re-runs a failed run once to
    /// tell a flaky test from a real break, and drafts and starts the plan that fixes it; while
    /// main is really failing, it merges only the pull requests that fix it. Off, it does none
    /// of it. One of your agents acts on each issue.
    FixMainFirst {
        /// on or off, whatever the default; without it, shows whether it is on for this agent,
        /// and why.
        #[arg(value_enum)]
        setting: Option<Switch>,
        /// How many minutes after main really broke, with no fix merged, the boss proposes
        /// reverting the pull request that broke it (default 120). It asks you first.
        #[arg(long, value_name = "MINUTES", requires = "setting")]
        revert_after: Option<u32>,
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
pub(super) struct PlanDraftArgs {
    /// What the plan should do, in your words (at most 4000 characters).
    goal: Option<String>,
    /// The issue the plan is for (#N in the tracker or the project, owner/repo#N,
    /// host/owner/repo#N or its address), or a work item in an Azure DevOps project's Azure
    /// Boards (ado:<organization>/<project>#N).
    #[arg(long, value_name = "ISSUE")]
    issue: Option<String>,
    /// The provider whose model writes it (default: the first the profile is signed
    /// in to).
    #[arg(long, value_enum)]
    using: Option<Provider>,
    /// The model that writes it (default: the profile's drafting model, else its default for
    /// the provider).
    #[arg(long, value_name = "NAME")]
    model: Option<String>,
    /// Its reasoning effort (default: the profile's drafting effort, high unless changed).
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

/// `proofkin plans merge`: who merges plan pull requests, or holding every merge.
#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(super) enum MergeSetting {
    /// The boss merges ready plan pull requests.
    Auto,
    /// The owner merges them.
    Owner,
    /// Hold every merge until thawed.
    Freeze,
    /// Release every merge; pull requests held one by one stay held.
    Thaw,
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

pub(super) async fn run_plan_command(command: PlanCommand) -> Result<()> {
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
        PlanCommand::UpgradeRoundDrain { setting, profile } => {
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
            profile.set_upgrade_round_drain(minutes)?;
            match minutes {
                Some(minutes) => println!(
                    "For '{}', the pull request rounds of a peer whose upgrade request waited {minutes} minutes go to other members of their squads that can push with the repository's own account.",
                    profile.name
                ),
                None => println!(
                    "Pull request rounds stay on peers waiting to upgrade for '{}'.",
                    profile.name
                ),
            }
        }
        PlanCommand::ModelRefusal { minutes, profile } => {
            let profile = Profile::open(&profile.name)?;
            profile.set_model_refusal_wait(minutes)?;
            println!(
                "For '{}', a peer whose provider refused a model gets no steps that need it for \
                 {minutes} minutes.",
                profile.name
            );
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
        PlanCommand::FixMainFirst {
            setting: None,
            profile,
            ..
        } => {
            let profile = Profile::open(&profile.name)?;
            println!("{}", fix_main_first_shown(&profile));
        }
        PlanCommand::FixMainFirst {
            setting: Some(setting),
            revert_after,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let on = setting == Switch::On;
            if let Some(mins) = revert_after {
                profile.set_fix_main_revert_after(mins)?;
            }
            profile.set_fix_main_first(on)?;
            if on {
                let after = profile.reload()?.config.fix_main_revert_after().as_secs() / 60;
                println!(
                    "Fix main first is on for '{}': the boss takes the open P0 issues of its \
                     linked repositories, triages them and starts the plans that fix them. While \
                     main is really failing it merges only the fixes, and if none merged within \
                     {after} minutes it asks you to approve reverting what broke main.",
                    profile.name
                );
            } else {
                println!(
                    "Fix main first is off for '{}': the boss takes no P0 issue.",
                    profile.name
                );
            }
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
            // The copy of a work repository is read only on a managed machine.
            super::device::find_out(&profile).await;
            let plan = match &from {
                Some(file) => Some(
                    std::fs::read_to_string(file)
                        .with_context(|| format!("reading {}", file.display()))?,
                ),
                None => None,
            };
            let issue = issue
                .as_deref()
                .map(proofkin::plan_draft::Subject::parse)
                .transpose()?
                .flatten();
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
                images: Vec::new(),
                attachments: Default::default(),
                answers: Vec::new(),
                earlier_answers: Vec::new(),
                for_schedule: false,
                inbox: None,
                fix_main: false,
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
            for question in &drafted.questions {
                eprintln!("question: {question}");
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

/// What `proofkin plans fix-main-first` without on or off says (#2347): whether Fix main first
/// is on for `profile`'s agent, as its owner set it or by default (see
/// [`proofkin::fix_main::on`]), and how to change it.
fn fix_main_first_shown(profile: &Profile) -> String {
    let name = &profile.name;
    let on = proofkin::fix_main::on(profile);
    let why = match profile.config.fix_main_first() {
        Some(_) => "as you set it",
        None if on => {
            "by default: it runs plans for you (it has squads, workers it delegates to or plan \
             runs of its own)"
        }
        None => "by default: it runs no plans for you, so it leaves P0 issues to its boss",
    };
    if on {
        let after = profile.config.fix_main_revert_after().as_secs() / 60;
        format!(
            "Fix main first is on for '{name}', {why}. If no fix merged within {after} minutes \
             of main really breaking, it asks you to approve reverting what broke main. Turn it \
             off with: proofkin plans fix-main-first off --profile {name}"
        )
    } else {
        format!(
            "Fix main first is off for '{name}', {why}. Turn it on with: proofkin plans \
             fix-main-first on --profile {name}"
        )
    }
}
