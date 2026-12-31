use super::*;
use proofkin::backlog::{Action, Backlogs, Change, Order, ReadyPlan, Settings, Status, Wait};
use proofkin::plan::NamedIssue;
use proofkin::tracker::{Slot, TrackerConfig};

#[derive(ClapArgs)]
pub(crate) struct Board {
    /// owner/repo on the profile's GitHub host (default: the linked tracker).
    #[arg(long)]
    repo: Option<String>,
    #[command(flatten)]
    profile: ProfileArg,
}

impl Board {
    fn open(&self) -> Result<(Profile, TrackerConfig)> {
        let profile = Profile::open(&self.profile.name)?;
        let repo = self.repo.as_deref().map(str::trim);
        let config = TrackerConfig::for_board(&profile, repo, Slot::Main)?;
        Ok((profile, config))
    }

    fn change(&self, change: Change) -> Result<()> {
        let (profile, config) = self.open()?;
        let settings = change.save(&profile, &config)?;
        print_settings(&config.repo, &settings);
        Ok(())
    }
}

#[derive(Subcommand)]
pub(crate) enum Command {
    /// Turn on the backlog or change its settings. Omitted settings stay as they were.
    On {
        #[arg(long, value_enum)]
        order: Option<Order>,
        /// Hand order: comma-separated issue numbers, or none to clear.
        #[arg(long)]
        manual: Option<String>,
        /// Move these issues to the front, comma-separated, or none to clear.
        #[arg(long)]
        next: Option<String>,
        /// Items in a set (1 to 10, default 5).
        #[arg(long)]
        set_size: Option<usize>,
        /// Seconds between starts (default 60).
        #[arg(long)]
        gap_secs: Option<u64>,
        /// Wait for the whole set and its release before starting another.
        #[arg(long, value_enum)]
        wait_for_release: Option<Switch>,
        /// Seconds to wait for a person's plan (default 2700, or 45 minutes).
        #[arg(long)]
        grace_secs: Option<u64>,
        /// Draft a plan when that wait ends (default on).
        #[arg(long, value_enum)]
        auto_draft: Option<Switch>,
        #[command(flatten)]
        board: Board,
    },
    /// Turn the backlog off, keeping settings and plans.
    Off(Board),
    /// Stop new starts without clearing the current set.
    Pause(Board),
    /// Let a paused backlog start items again.
    Resume(Board),
    /// Show the current set, what's next and why other items wait.
    Status(Board),
    /// Add a GitHub prerequisite, or remove it with --remove.
    BlockedBy {
        #[arg(value_parser = issue)]
        number: u64,
        /// The blocking issue: 12, #12 or owner/repo#12.
        blocker: String,
        #[arg(long)]
        remove: bool,
        #[command(flatten)]
        board: Board,
    },
    /// Show the saved plan and check, or save a new or edited plan from a file.
    Plan {
        #[arg(value_parser = issue)]
        number: u64,
        /// Check and save this text, clearing any previous approval.
        file: Option<PathBuf>,
        #[command(flatten)]
        board: Board,
    },
    /// Approve a checked plan, only if it still matches the file you reviewed.
    Approve {
        #[arg(value_parser = issue)]
        number: u64,
        file: PathBuf,
        #[command(flatten)]
        board: Board,
    },
}

fn issue(text: &str) -> Result<u64, String> {
    proofkin::plan::issue_number(text)
        .ok_or_else(|| format!("expected an issue number, got {text:?}"))
}

fn issues(list: String) -> Result<Vec<u64>> {
    if list == "none" {
        return Ok(Vec::new());
    }
    list.split(',')
        .map(|n| issue(n.trim()).map_err(anyhow::Error::msg))
        .collect()
}

fn read(file: &std::path::Path) -> Result<String> {
    std::fs::read_to_string(file).with_context(|| format!("reading plan {}", file.display()))
}

async fn check(profile: &Profile, text: String) -> Result<ReadyPlan> {
    if let Some(plan) = proofkin::ui::backlog_plan_in_running_ui(profile, &text).await? {
        return Ok(plan);
    }
    crate::device::find_out(profile).await;
    let (peers, recipients) =
        proofkin::plan_draft::connected(profile, Duration::from_secs(10), Network::Internet)
            .await?;
    let squads = SquadStore::load(&profile.squads_path())?;
    let clones = proofkin::github::clones::Clones::of(profile);
    let project = Plan::parse(&text)
        .ok()
        .and_then(|plan| proofkin::project::named_by(profile, &plan));
    let mut available = proofkin::plan_draft::Available::of(
        profile,
        peers,
        squads,
        recipients,
        &clones,
        project.as_ref(),
    )
    .await;
    available.read_overlaps(Vec::new()).await;
    ReadyPlan::check(text, &available)
}

pub(super) async fn run(command: Command) -> Result<()> {
    match command {
        Command::On {
            order,
            manual,
            next,
            set_size,
            gap_secs,
            wait_for_release,
            grace_secs,
            auto_draft,
            board,
        } => board.change(Change {
            enabled: Some(true),
            paused: None,
            order,
            manual: manual.map(issues).transpose()?,
            next: next.map(issues).transpose()?,
            set_size,
            gap_secs,
            wait_for_release: wait_for_release.map(|s| s == Switch::On),
            grace_secs,
            auto_draft: auto_draft.map(|s| s == Switch::On),
        })?,
        Command::Off(board) => board.change(Change {
            enabled: Some(false),
            ..Default::default()
        })?,
        Command::Pause(board) => board.change(Change {
            paused: Some(true),
            ..Default::default()
        })?,
        Command::Resume(board) => board.change(Change {
            paused: Some(false),
            ..Default::default()
        })?,
        Command::Status(board) => {
            let (profile, config) = board.open()?;
            let repo = config.repo.clone();
            let status = match proofkin::ui::backlog_status_in_running_ui(&profile, &repo).await? {
                Some(status) => status,
                None => {
                    config
                        .connect(&profile)
                        .await?
                        .backlog_status(&profile, &[], proofkin::runs::unix_now())
                        .await?
                }
            };
            print_status(&repo, status);
        }
        Command::BlockedBy {
            number,
            blocker,
            remove,
            board,
        } => {
            let blocker = NamedIssue::parse(&blocker)
                .with_context(|| format!("expected a blocking issue, got {blocker:?}"))?;
            let (profile, config) = board.open()?;
            let tracker = config.connect(&profile).await?;
            tracker.set_blocked_by(number, &blocker, !remove).await?;
            let action = if remove { "removed" } else { "added" };
            println!(
                "{}#{number}: {action} prerequisite {blocker}",
                tracker.config.repo
            );
        }
        Command::Plan {
            number,
            file,
            board,
        } => {
            let (profile, config) = board.open()?;
            let plan = if let Some(file) = file {
                let text = profile.shown_names()?.real_targets(&read(&file)?);
                let plan = check(&profile, text).await?;
                Backlogs::update(&profile, &config, |run| {
                    run.save_plan(number, plan.clone(), false);
                    Ok(())
                })?;
                println!("Saved the plan for {}#{number}", config.repo);
                plan
            } else {
                let runs = Backlogs::load(&profile)?;
                let plan = runs
                    .get(&config)
                    .and_then(|run| run.plan(number))
                    .with_context(|| format!("no plan for {}#{number}", config.repo))?;
                println!("{}", plan.text);
                plan.clone()
            };
            println!(
                "{}",
                if plan.approved {
                    "Approved"
                } else {
                    "Not approved"
                }
            );
            for finding in plan.check {
                let kind = if finding.error { "error" } else { "note" };
                println!("  {kind}: {}", finding.message);
            }
        }
        Command::Approve {
            number,
            file,
            board,
        } => {
            let (profile, config) = board.open()?;
            let (text, names) = (read(&file)?, profile.shown_names()?);
            Backlogs::update(&profile, &config, |run| {
                run.approve_shown(number, &text, &names)
            })?;
            println!("Approved the plan for {}#{number}", config.repo);
        }
    }
    Ok(())
}

fn numbers(list: &[u64]) -> String {
    list.iter()
        .map(|n| format!("#{n}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn print_settings(repo: &str, settings: &Settings) {
    let state = if !settings.enabled {
        "off"
    } else if settings.paused {
        "paused"
    } else {
        "on"
    };
    let switch = |on| if on { "on" } else { "off" };
    println!(
        "{repo} backlog: {state}, order {:?}, set size {}, gap {}s, wait for release {}, grace {}s, auto draft {}",
        settings.order,
        settings.set_size,
        settings.gap_secs,
        switch(settings.wait_for_release),
        settings.grace_secs,
        switch(settings.auto_draft)
    );
    if !settings.manual.is_empty() {
        println!("Hand order: {}", numbers(&settings.manual));
    }
    if !settings.next.is_empty() {
        println!("Next list: {}", numbers(&settings.next));
    }
}

fn print_status(repo: &str, status: Status) {
    print_settings(repo, &status.settings);
    if status.current.is_empty()
        && status.next.is_empty()
        && status.waiting.is_empty()
        && status.needs_you.is_empty()
    {
        println!("No backlog items to show.");
    }
    if !status.current.is_empty() {
        println!("Current set: {}", numbers(&status.current));
    }
    if status.awaiting_release {
        println!("Waiting for the set's release.");
    }
    if let Some(last) = status.last_released {
        println!(
            "Last released set: {}, in v{}",
            numbers(&last.items),
            last.version
        );
    }
    for (number, why) in status.needs_you {
        println!("Needs you: #{number}: {why}");
    }
    for next in status.next {
        let action = match next.action {
            Action::Start => "start",
            Action::Draft => "draft",
        };
        println!("Next: {action} #{} {}", next.number, next.title);
    }
    for item in status.waiting {
        let why = match item.reason {
            Wait::Off => "backlog off".into(),
            Wait::Paused => "paused".into(),
            Wait::BlockedBy { issues } => {
                let blockers = issues
                    .iter()
                    .map(|i| format!("{}#{}", i.repo.as_deref().unwrap_or_default(), i.number))
                    .collect::<Vec<_>>();
                format!("blocked by {}", blockers.join(", "))
            }
            Wait::Person {
                until_unix: Some(t),
            } => format!("waiting for a plan until {}", when(t)),
            Wait::Person { until_unix: None } => {
                "waiting for a plan; automatic drafting off".into()
            }
            Wait::Approval => "waiting for approval of the saved plan".into(),
            Wait::Drafting => "drafting a plan now".into(),
            Wait::DraftRefused { why } => format!("draft refused: {why}"),
            Wait::Set => "waiting for a place in the set".into(),
            Wait::Combined { items } => format!("combined plan needs {items} places in the set"),
            Wait::Release => "waiting for release".into(),
            Wait::Gap { until_unix } => format!("gap between starts until {}", when(until_unix)),
        };
        println!("Waiting: #{} {}: {why}", item.number, item.title);
    }
}

fn when(unix: u64) -> String {
    i64::try_from(unix)
        .ok()
        .and_then(|secs| chrono::DateTime::from_timestamp(secs, 0))
        .map_or_else(|| format!("Unix time {unix}"), |time| time.to_string())
}
