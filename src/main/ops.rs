use super::*;

#[derive(Subcommand)]
pub(super) enum ScheduleCommand {
    /// Run a plan file or a playbook at set times (replaces a schedule of that name).
    #[command(after_help = "\
when (agent's local time): 'every 30m', 'every 2h', 'daily 09:00', 'weekdays 08:30', 'mon,fri 17:00'
examples:
  proofkin schedule add nightly-learn --when \"daily 02:00\" --playbook learn --set peer=alice --set folder=app --confirm-waits --profile boss
  proofkin schedule add smoke --when \"every 1h\" --plan smoke.plan --profile boss
The plan is checked before saving and again before each run. Unknown peers are
refused; an offline peer on the allowlist gives a warning. Without a running web
UI the check uses the saved profile. A run that can't start retries for an hour.
A plan with a step that waits for a person, like the sign-off learn ends with, needs
--confirm-waits, unless the profile delegates that sign-off to the boss's model.
If the clock skips a time, it runs at the first valid minute after the gap.
A repeated time runs only at its first occurrence.
Schedules run while the profile's agent runs (with or without --ui). Each run is saved
as an evidence run. Slots due while the previous run is still going are skipped.
The next run is at the first scheduled slot after it ends. A late start doesn't shift
the slots. If the agent missed one or more slots while off, it runs the schedule once
at startup.")]
    Add {
        /// Name for the schedule.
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
        /// Schedule a plan even though a step waits for a person in each run, such as a
        /// sign-off or a merge left to you. The schedule skips its slots meanwhile.
        #[arg(long)]
        confirm_waits: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// List a profile's schedules, their next run, recent results and any skipped slot.
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Stop running a schedule until resumed.
    Pause {
        /// Name of the schedule to pause.
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Run a paused schedule again (its next run counts from now).
    Resume {
        /// Name of the schedule to resume.
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Delete a schedule.
    Remove {
        /// Name of the schedule to delete.
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
pub(super) enum MonitorCommand {
    /// Add or replace a monitor (runs in this profile's agent while it is running).
    #[command(after_help = "\
example:
  proofkin share add app D:\\src\\app --access full --check health=\"curl -fsS http://localhost:8080/health\" --check restart=\"pwsh -File restart.ps1\" --profile alice
  proofkin monitor add api --share app --check health --every 60 --slo 99.5 --profile alice")]
    Add {
        /// Name for the monitor.
        name: String,
        /// Shared folder whose check to run (fixes run there too).
        #[arg(long)]
        share: String,
        /// Name of a folder check defined with proofkin share add ... --check NAME=COMMAND.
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
    /// List this profile's monitors, the checks they run and how often.
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Remove a monitor and close its open incidents.
    Remove {
        /// Name of the monitor to remove.
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
pub(super) enum OpsCommand {
    /// Health against SLOs, incidents, peer tasks and evidence runs (Markdown).
    Report {
        /// Number of hours to look back.
        #[arg(long, default_value_t = 24)]
        hours: u64,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Incident events, oldest first.
    Incidents {
        /// Number of hours to look back.
        #[arg(long, default_value_t = 24)]
        hours: u64,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

/// Runs the profile's scheduled plans in the background while the agent runs (the
/// web UI runs its own, so their steps show up there).
pub(super) fn start_schedules(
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
        let ready = proofkin::plan::ReadyRun::for_schedule(&agent, &owner, &s)?;
        let agent = agent.clone();
        let retries = retries.clone();
        let owner = owner.clone();
        let runs = owner.runs_dir();
        Ok(Box::pin(async move {
            println!("=== scheduled plan '{}' started ({}) ===", s.name, s.when);
            let run = ready.run(&agent, print_step).await;
            let mut outcome = Outcome::from_run(&run);
            let evidence = if runs.join(&run.id).join("run.json").is_file() {
                retries.saved(&run);
                proofkin::tracker::close_what_ended(&owner, &run).await;
                format!("runs show {}", run.id)
            } else {
                outcome.run_id = None;
                "evidence not saved".into()
            };
            println!(
                "=== scheduled plan '{}' finished: {} ({evidence}) ===",
                s.name, outcome.verdict
            );
            outcome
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
pub(super) fn start_monitors(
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
pub(super) fn ops_report(profile: &Profile, hours: u64) -> Result<String> {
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

pub(super) async fn run_schedule(command: ScheduleCommand) -> Result<()> {
    use proofkin::schedule::{Schedule, ScheduleStore};
    match command {
        ScheduleCommand::Add {
            name,
            when: at,
            plan,
            playbook,
            set,
            confirm_waits,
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
            let mut schedule = Schedule::new(&name, &at, &text, &source)?;
            // The check of a project's plan may read the copy of a work repository, which it
            // does only on a managed machine.
            if Plan::parse(&schedule.plan).is_ok_and(|plan| plan.project.is_some()) {
                super::device::find_out(&profile).await;
            }
            let messages = proofkin::ui::check_schedule_plan(&profile, &schedule).await?;
            for warning in messages.warnings {
                eprintln!("Warning: {warning}");
            }
            for note in messages.notes {
                eprintln!("Note: {note}");
            }
            if let Some(error) = messages.error {
                bail!("{error}");
            }
            let found = proofkin::schedule::person_waits(
                &Plan::parse(&schedule.plan)?,
                &profile.reload()?.config,
            );
            for wait in found.waits.iter().chain(&found.delegated) {
                eprintln!("Warning: {}", wait.warning);
            }
            if !found.waits.is_empty() && !confirm_waits {
                let steps: Vec<&str> = found.waits.iter().map(|w| w.step.as_str()).collect();
                bail!(
                    "not scheduled: the plan waits for a person ({}). Add --confirm-waits to schedule it anyway.",
                    steps.join(", ")
                );
            }
            let next = if let Some(start) = messages.start {
                schedule.created_unix = start.created_unix;
                start.next
            } else {
                schedule.created_unix = chrono::Local::now().timestamp();
                let next = schedule.next_run().context("invalid first run time")?;
                format!(
                    "{} in this shell's time zone, as no web UI told the agent's",
                    next.format(proofkin::schedule::DISPLAY_TIME)
                )
            };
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
            let list = proofkin::ui::schedule_listing(&profile).await?;
            println!("{}", schedule_header(&profile.name, &list)?);
            for s in &list.schedules {
                let next = s.next_unix.map(|t| list.time(t)).transpose()?;
                println!(
                    "  {:<14} {:<20} next: {} {}",
                    s.name,
                    s.when,
                    next.as_deref().unwrap_or("paused"),
                    s.source
                );
                if let Some(skip) = &s.last_skip {
                    println!(
                        "  {:<14} last: Skipped {}: {}",
                        "",
                        list.time(skip.due_unix)?,
                        skip.reason
                    );
                }
                if let Some(result) = s.result() {
                    let label = if s.last_skip.is_some() { "run" } else { "last" };
                    println!("  {:<14} {label}: {result}", "");
                }
                let earlier = s.earlier_results();
                if !earlier.is_empty() {
                    println!(
                        "  {:<14} earlier (newest first): {}",
                        "",
                        earlier.join(", ")
                    );
                }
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

fn schedule_header(profile: &str, list: &proofkin::ui::ScheduleListing) -> Result<String> {
    if list.schedules.is_empty() {
        Ok(format!(
            "profile '{profile}' has no schedules. Add one with `proofkin schedule add`."
        ))
    } else {
        Ok(format!("Agent time: {}", list.zone()?))
    }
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

pub(super) fn run_monitor(command: MonitorCommand) -> Result<()> {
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
            list_monitors(&Profile::open(&profile.name)?, std::io::stdout())?;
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

fn list_monitors(profile: &Profile, mut out: impl std::io::Write) -> Result<()> {
    let monitors = proofkin::ops::MonitorStore::load(&profile.monitors_path())?.monitors;
    if monitors.is_empty() {
        writeln!(
            out,
            "profile '{}' has no monitors. Add one with `proofkin monitor add`.",
            profile.name
        )?;
    }
    for m in monitors {
        writeln!(
            out,
            "  {:<12} {}:{} every {}s, incident after {} failures, SLO {}%",
            m.name, m.share, m.check, m.every_secs, m.fail_after, m.slo
        )?;
    }
    Ok(())
}

pub(super) fn run_ops(command: OpsCommand) -> Result<()> {
    match command {
        OpsCommand::Report { hours, profile } => {
            print!("{}", ops_report(&Profile::open(&profile.name)?, hours)?)
        }
        OpsCommand::Incidents { hours, profile } => {
            list_incidents(&Profile::open(&profile.name)?, hours, std::io::stdout())?;
        }
    }
    Ok(())
}

fn list_incidents(profile: &Profile, hours: u64, mut out: impl std::io::Write) -> Result<()> {
    let since = proofkin::runs::unix_now().saturating_sub(hours * 3600);
    let incidents = profile.ops_store().incidents(since);
    if incidents.is_empty() {
        let unit = if hours == 1 { "hour" } else { "hours" };
        writeln!(
            out,
            "profile '{}' has no incidents in the last {hours} {unit}. Use --hours to look further back.",
            profile.name
        )?;
    }
    for e in incidents {
        writeln!(
            out,
            "{}  {:<10} {:<10} {}",
            proofkin::runs::utc(e.ts),
            e.monitor,
            format!("{:?}", e.kind).to_lowercase(),
            e.text.lines().next().unwrap_or_default()
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn empty_schedule_list_names_the_profile_and_how_to_add_a_schedule() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let profile = Profile::open_in(dir.path(), "boss")?;
        let list = proofkin::ui::schedule_listing(&profile).await?;
        assert_eq!(
            schedule_header(&profile.name, &list)?,
            "profile 'boss' has no schedules. Add one with `proofkin schedule add`."
        );
        Ok(())
    }

    #[test]
    fn empty_monitor_list_names_the_profile_and_how_to_add_a_monitor() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let profile = Profile::open_in(dir.path(), "alice")?;
        let mut out = Vec::new();
        list_monitors(&profile, &mut out)?;
        assert_eq!(
            String::from_utf8(out)?,
            "profile 'alice' has no monitors. Add one with `proofkin monitor add`.\n"
        );
        Ok(())
    }

    #[test]
    fn empty_incident_list_names_the_profile_and_requested_time_window() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let profile = Profile::open_in(dir.path(), "alice")?;
        for (hours, window) in [(1, "1 hour"), (48, "48 hours")] {
            let mut out = Vec::new();
            list_incidents(&profile, hours, &mut out)?;
            assert_eq!(
                String::from_utf8(out)?,
                format!(
                    "profile 'alice' has no incidents in the last {window}. Use --hours to look further back.\n"
                )
            );
        }
        Ok(())
    }

    #[test]
    fn monitor_help_explains_list_remove_and_the_folder_check_name() {
        use clap::CommandFactory;

        let cli = Cli::command();
        for group in ["monitor", "schedule", "ops"] {
            for command in cli.find_subcommand(group).unwrap().get_subcommands() {
                let name = command.get_name();
                assert!(command.get_about().is_some(), "{group} {name}");
                for arg in command.get_arguments() {
                    assert!(arg.get_help().is_some(), "{group} {name} {}", arg.get_id());
                }
            }
        }
        let help = |args: &[&str]| {
            let reply = Cli::try_parse_from(args).err().unwrap();
            assert_eq!(reply.kind(), clap::error::ErrorKind::DisplayHelp);
            reply.to_string()
        };
        let monitor = help(&["proofkin", "monitor", "--help"]);
        assert!(monitor.contains("List this profile's monitors"));
        assert!(monitor.contains("Remove a monitor and close its open incidents"));
        let add = help(&["proofkin", "monitor", "add", "--help"]);
        assert!(add.contains("Name of a folder check defined with proofkin share add"));
        assert!(add.contains("--check NAME=COMMAND"));
    }
}
