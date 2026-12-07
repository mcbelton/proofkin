use super::*;

#[derive(Subcommand)]
pub(super) enum ScheduleCommand {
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
pub(super) enum MonitorCommand {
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
pub(super) enum OpsCommand {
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

pub(super) fn run_schedule(command: ScheduleCommand) -> Result<()> {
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

pub(super) fn run_ops(command: OpsCommand) -> Result<()> {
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
