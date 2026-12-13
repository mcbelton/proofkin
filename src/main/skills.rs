use super::*;

#[derive(Subcommand)]
pub(super) enum SkillCommand {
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
pub(super) enum AgentCommand {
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
    /// set each. And how long it keeps what its tasks leave (the model's session logs, ended
    /// tasks' branches, idle worktrees' build caches) and how large it lets a worktree's build
    /// caches grow, and whose plans' priority starts their tasks ahead of other bosses', which
    /// only you set. A running agent applies them within a second, and those of what it keeps
    /// at its next cleanup (hourly, and when one of its tasks ends).
    #[command(after_help = "\
examples:
  proofkin agent limits --profile boss
  proofkin agent limits --memory-floor 4GiB --disk-floor 20GiB --cpu-ceiling 85 --machine-tasks 3 --profile boss
  proofkin agent limits --tasks 3 --queue 10 --tasks-max 4 --queue-max 30 --profile worker
  proofkin agent limits --keep-session-logs 3 --keep-task-branches 30 --cache-cap 60GiB --profile worker
  proofkin agent limits --honor-priority all --profile worker
  proofkin agent limits --reset-boss --profile worker
  proofkin agent limits --reset --profile boss")]
    Limits {
        #[command(flatten)]
        limits: LimitsArgs,
        #[command(flatten)]
        ranges: LimitRangeArgs,
        #[command(flatten)]
        housekeeping: HousekeepingArgs,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Show or set whether this machine is company-managed, as this agent tells its bosses when
    /// it connects: managed when it is Entra joined, domain joined or enrolled in mobile device
    /// management, which the agent finds out as it starts on Windows (dsregcmd /status) and
    /// macOS (profiles status -type enrollment); elsewhere it is unknown. What you set wins over
    /// what it finds out, for this profile's digital workers too; --clear goes back to it. A
    /// running agent tells its bosses when it starts again.
    #[command(after_help = "\
examples:
  proofkin agent device --profile alice
  proofkin agent device personal --profile alice
  proofkin agent device managed --profile alice
  proofkin agent device --clear --profile alice")]
    Device {
        /// managed or personal.
        #[arg(value_enum, conflicts_with = "clear")]
        setting: Option<proofkin::device::Management>,
        /// Forget your setting: the agent finds it out again.
        #[arg(long)]
        clear: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Show or set the Microsoft Dev Box this machine is, as this agent tells its bosses when it
    /// connects: its dev center, its project and its name. A Dev Box doesn't say on the machine
    /// which one it is, so only what you set names it, for this profile's digital workers too;
    /// --clear forgets it. Your own bosses learn it, and another person's only when you share
    /// this machine's readings with it (proofkin peers machine-readings). A running agent tells
    /// its bosses when it starts again.
    #[command(after_help = "\
examples:
  proofkin agent devbox --profile alice
  proofkin agent devbox --dev-center contoso-dc --project proofkin --name alice-box-1 --profile alice
  proofkin agent devbox --clear --profile alice")]
    Devbox {
        /// The dev center the Dev Box is in.
        #[arg(long, value_name = "NAME", requires_all = ["project", "name"], conflicts_with = "clear")]
        dev_center: Option<String>,
        /// The project it is in, in that dev center.
        #[arg(long, value_name = "NAME", requires_all = ["dev_center", "name"], conflicts_with = "clear")]
        project: Option<String>,
        /// The Dev Box's own name.
        #[arg(long, requires_all = ["dev_center", "project"], conflicts_with = "clear")]
        name: Option<String>,
        /// Forget the Dev Box: the agent tells its bosses of none.
        #[arg(long)]
        clear: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
pub(super) enum PlaybookCommand {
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

pub(super) fn run_skill(command: SkillCommand) -> Result<()> {
    match command {
        SkillCommand::List { profile } => {
            for s in Profile::open(&profile.name)?.skills().list() {
                // A description over several lines (a YAML block) on its one line.
                let description = s.description.split_whitespace().collect::<Vec<_>>();
                println!("  {:<22} {:<9} {}", s.name, s.source, description.join(" "));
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

pub(super) async fn run_agent_command(command: AgentCommand) -> Result<()> {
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
                let description = a.description.split_whitespace().collect::<Vec<_>>();
                let description = description.join(" ");
                println!("  {:<22} {:<width$} {description}", a.name, from(a));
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
            if !a.description.trim().is_empty() {
                println!("  {}", a.description.trim());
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
            housekeeping,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let change = limits.change();
            let range_change = ranges.change();
            let keep = housekeeping.change();
            // An invalid one changes nothing, the other limits included.
            keep.validate()?;
            let audit = proofkin::audit::AuditLog::new(profile.audit_path());
            if !change.is_empty() || limits.reset {
                profile.update_limits(&change, limits.reset)?;
            }
            if !range_change.is_empty() || ranges.reset_ranges {
                profile.update_limit_ranges(&range_change, ranges.reset_ranges)?;
            }
            if !keep.is_empty() || limits.reset {
                profile.update_housekeeping(&keep, limits.reset)?;
            }
            if limits.honor_priority.is_some() || limits.reset {
                profile.update_honor_priority(limits.honor_priority, limits.reset)?;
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
            println!("  housekeeping: {}", config.housekeeping.summary());
            println!("  priority: {}", config.honor_priority.summary());
        }
        AgentCommand::Device {
            setting,
            clear,
            profile,
        } => super::device::run_device(setting, clear, &profile).await?,
        AgentCommand::Devbox {
            dev_center,
            project,
            name,
            clear,
            profile,
        } => {
            let devbox = match (dev_center, project, name) {
                (Some(dev_center), Some(project), Some(name)) => {
                    Some(proofkin::device::DevBox::new(&dev_center, &project, &name)?)
                }
                _ => None,
            };
            super::device::run_devbox(devbox, clear, &profile)?
        }
    }
    Ok(())
}

pub(super) fn run_playbook(command: PlaybookCommand) -> Result<()> {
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
