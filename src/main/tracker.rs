use super::*;

#[path = "backlog.rs"]
mod backlog;

#[derive(Clone, Copy, ValueEnum)]
enum TrackerFor {
    Tasks,
}

#[derive(ClapArgs)]
pub(super) struct TrackerArgs {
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
pub(super) enum TrackerCommand {
    /// Track the profile's plan runs as issues of a repository and, with --project, on
    /// a GitHub Project's board (with the profile's GitHub account); or, with
    /// ado:<organization>/<project>, as work items of an Azure DevOps project's Azure Boards
    /// (with the account of a repository connected in that project). With --repo, map one
    /// repository to a tracker instead: own, a shared one on any host, Azure Boards, or off.
    #[command(after_help = "\
examples:
  proofkin github login --gh-user alice --profile boss
  proofkin tracker link acme/shop --project https://github.com/users/alice/projects/4 --profile boss
Then every plan run gets an issue and each step a sub-issue; in plan text, track: #12
works on issue 12, track: off doesn't track the run and issue=#15 makes a step work
on issue 15. The board needs the account's project scope:
  gh auth refresh --hostname github.com --scopes project
  proofkin tracker link ado:acme/shop --profile boss
Then every plan run gets a work item of the project's backlog type (or --work-item-type)
and each step a Task under it, with the account of a repository of acme/shop that
proofkin repo connect connected; it needs Work Items (Read & write) there. In plan text,
track: ado:acme/shop#42 puts the Tasks under work item 42 instead.

With --repo, it maps one repository to a tracker instead, which its runs use when their
plan names none: own (its own issues, on its host, with its account), a repository's
issues on any host you have an account on (shared by the repositories you map to it),
ado:<organization>/<project>, or off:
  proofkin tracker link own --repo corp.ghe.com/acme/app --profile boss
  proofkin tracker link corp.ghe.com/acme/tracking --project acme/3 --account bob --repo app --profile boss
  proofkin tracker link off --repo acme/scratch --profile boss
A repository on another host than the profile's tracker, with no mapping, isn't tracked.")]
    Link {
        /// owner/repo (or its URL) the issues go to, or ado:<organization>/<project> for an
        /// Azure DevOps project's Azure Boards. With --repo, also host/owner/repo, own or off.
        repo: String,
        /// Map this repository to the tracker instead of linking the profile's: a linked
        /// repository's folder, or host/owner/repo.
        #[arg(long = "repo", value_name = "REPOSITORY")]
        map: Option<String>,
        /// With --repo: the gh auth login on the tracker's host that its repository's issues
        /// are made with, checked and kept as that repository's account. Without it, the
        /// account connected to that repository, or on the profile's host, its GitHub account.
        #[arg(long, requires = "map")]
        account: Option<String>,
        /// The GitHub Project's URL (or owner/number).
        #[arg(long)]
        project: Option<String>,
        /// For an Azure DevOps project: the type of a run's work item (by default its
        /// process's backlog type: User Story, Product Backlog Item, Issue or Requirement).
        #[arg(long)]
        work_item_type: Option<String>,
        /// Whether a run's plan record on GitHub shows each step's instructions and the
        /// plan's text (on, the default); off leaves its table and statuses. Kept when
        /// not given.
        #[arg(long, value_enum)]
        plan_details: Option<Switch>,
        /// Which issues filed in the repository go on the board as to do each time the
        /// tracker looks (tracker sync, and the agent every 10 minutes), of those filed by
        /// its account or someone who can push to the repository: all (the default),
        /// label:<name> for those with that label, or off. Kept when not given.
        #[arg(long, value_name = "all|label:NAME|off", value_parser = parse_new_issues)]
        new_issues: Option<proofkin::tracker::NewIssueFilter>,
        #[command(flatten)]
        tracker: TrackerArgs,
    },
    /// Show the tracker and whether its board works.
    Status {
        #[command(flatten)]
        tracker: TrackerArgs,
    },
    /// List each tracker with the repositories mapped to it, and each repository's tracker
    /// and account.
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// The board's items (without a board, the repository's open issues).
    Items {
        #[command(flatten)]
        tracker: TrackerArgs,
    },
    /// Run Board items in sets, manage prerequisites and prepare checked plans.
    #[command(subcommand)]
    Backlog(backlog::Command),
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
    /// Close the run issues whose sub-issues are all closed (their pull requests merged), and
    /// put the issues filed since the last look on the board as to do.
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

/// An Azure Boards link, and why its account can't reach it (`problem`), if it can't.
fn print_boards(info: &proofkin::tracker::BoardsInfo, problem: Option<&str>) {
    println!(
        "work items: Azure DevOps project {} ({}){}",
        info.repo,
        info.repo_url,
        info.login
            .as_deref()
            .map(|login| format!(", as {login}"))
            .unwrap_or_default()
    );
    println!(
        "a run's work item: {}, with a Task per step",
        match (&info.work_item_type, info.process_type) {
            (Some(kind), true) => format!("{kind} (the process's backlog type)"),
            (Some(kind), false) => kind.clone(),
            (None, _) => "the process's backlog type".to_owned(),
        }
    );
    println!(
        "plan details: {}",
        if info.hide_plan_details {
            "steps' instructions kept off Azure Boards"
        } else {
            "steps' instructions on their Tasks"
        }
    );
    if let Some(problem) = problem {
        println!("problem: {problem}");
    }
}

/// Fails when `slot` of `profile` links an Azure DevOps project: what a GitHub board does
/// isn't for its Azure Boards.
fn github_only(profile: &Profile, slot: proofkin::tracker::Slot) -> Result<()> {
    if let Some(link) = proofkin::tracker::boards_link(profile, slot)? {
        bail!(
            "profile '{}''s {} is Azure DevOps project {}: see its work items in Azure Boards ({})",
            profile.name,
            slot.label(),
            link.project,
            link.project.url()
        );
    }
    Ok(())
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

pub(super) async fn run_tracker(command: TrackerCommand) -> Result<()> {
    use proofkin::tracker::{self, Slot};
    match command {
        TrackerCommand::Link {
            repo,
            map,
            account,
            project,
            work_item_type,
            plan_details,
            new_issues,
            tracker,
        } => {
            let (profile, slot) = tracker.open()?;
            if let Some(map) = map {
                if slot != Slot::Main
                    || work_item_type.is_some()
                    || plan_details.is_some()
                    || new_issues.is_some()
                {
                    bail!(
                        "--repo maps one repository to a tracker: --for, --work-item-type, \
                         --plan-details and --new-issues are for the profile's tracker link"
                    );
                }
                let linked = tracker::link_repo(
                    &profile,
                    &repo,
                    &map,
                    project.as_deref(),
                    account.as_deref(),
                )
                .await?;
                println!(
                    "profile '{}' tracks the runs of {} in: {}",
                    profile.name, linked.repo, linked.tracker
                );
                if let Some(github) = &linked.github {
                    print_tracker(&github.info(), &[]);
                }
                if let Some(boards) = &linked.boards {
                    print_boards(&boards.info, None);
                }
                return Ok(());
            }
            let plan_details = plan_details.map(|switch| switch == Switch::On);
            let what = if slot == Slot::Tasks {
                "task plans"
            } else {
                "plan runs"
            };
            if tracker::names_boards(&repo) {
                if project.is_some() {
                    bail!(
                        "--project names a GitHub Project's board: an Azure DevOps project's \
                         Azure Boards need none"
                    );
                }
                if new_issues.is_some() {
                    bail!("--new-issues is for a GitHub Project's board");
                }
                let mut linked =
                    tracker::prepare_boards_link(&profile, &repo, work_item_type.as_deref())
                        .await?;
                linked.save(&profile, slot, plan_details)?;
                println!(
                    "profile '{}' tracks its {what} in Azure Boards",
                    profile.name
                );
                print_boards(&linked.info, None);
                return Ok(());
            }
            if work_item_type.is_some() {
                bail!(
                    "--work-item-type is for an Azure DevOps project: link \
                     ado:<organization>/<project>"
                );
            }
            let mut tracker =
                tracker::link(&profile, slot, &repo, project.as_deref(), plan_details).await?;
            if let Some(add) = new_issues {
                tracker.config.new_issues = tracker::set_new_issues(&profile, slot, add)?;
            }
            println!("profile '{}' tracks its {what} on GitHub", profile.name);
            let waiting = tracker.waiting().await?;
            print_tracker(&tracker.info(), &waiting);
            print_new_issues(&tracker.config);
        }
        TrackerCommand::Status { tracker } => {
            let (profile, slot) = tracker.open()?;
            if let Some((info, problem)) = tracker::boards_status(&profile, slot).await? {
                print_boards(&info, problem.as_deref());
            } else {
                match tracker::open(&profile, slot).await? {
                    Some(tracker) => {
                        let waiting = tracker.waiting().await?;
                        print_tracker(&tracker.info(), &waiting);
                        print_new_issues(&tracker.config);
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
        TrackerCommand::List { profile } => {
            let profile = Profile::open(&profile.name)?;
            let listed = tracker::list(&profile)?;
            if listed.trackers.is_empty() {
                println!(
                    "profile '{}' has no tracker; link one with: proofkin tracker link \
                     <owner/repo> --profile {}",
                    profile.name, profile.name
                );
            }
            for t in &listed.trackers {
                let mut extra = Vec::new();
                if let Some(link) = t.link {
                    extra.push(format!("the profile's {link}"));
                }
                if let Some(board) = &t.board {
                    extra.push(format!("board {board}"));
                }
                if let Some(account) = &t.account {
                    extra.push(format!("as {account}"));
                }
                println!(
                    "{}{}",
                    t.tracker,
                    if extra.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", extra.join(", "))
                    }
                );
                for repo in &t.repos {
                    println!("  {repo}");
                }
            }
            if !listed.repos.is_empty() {
                println!("repositories:");
            }
            for r in &listed.repos {
                println!(
                    "  {}: tracker {}{}, account {}",
                    r.repo,
                    r.tracker,
                    if r.mapped {
                        ""
                    } else {
                        " (no mapping of its own)"
                    },
                    r.account.as_deref().unwrap_or("none")
                );
            }
        }
        TrackerCommand::Backlog(command) => backlog::run(command).await?,
        TrackerCommand::Items { tracker } => {
            let (profile, slot) = tracker.open()?;
            github_only(&profile, slot)?;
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
            github_only(&profile, slot)?;
            let tracker = tracker::open(&profile, slot)
                .await?
                .with_context(|| format!("profile '{}' has no {}", profile.name, slot.label()))?;
            let result = tracker
                .add_to_board(&proofkin::tracker::AddItems {
                    numbers,
                    open,
                    closed,
                    ..Default::default()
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
            if let Some(cleaned) = &synced.cleanup {
                if let Some(summary) = cleaned.summary() {
                    println!("{summary}");
                }
                for problem in &cleaned.problems {
                    eprintln!("tracker cleanup (tried again on the next sync): {problem}");
                }
            }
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
            let left = if tracker::boards_link(&profile, slot)?.is_some() {
                "its work items stay in Azure Boards"
            } else {
                "its issues stay on GitHub"
            };
            if tracker::unlink(&profile, slot)? {
                println!(
                    "profile '{}' unlinked its {} ({left})",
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

fn print_synced(synced: &proofkin::tracker::Synced) {
    if synced.closed.is_empty() {
        println!("no run issue to close");
    }
    for num in &synced.closed {
        println!("closed run issue #{num}: all its sub-issues are closed");
    }
    for added in &synced.added {
        println!(
            "put new issue #{} on the board as {}: {}",
            added.number,
            added.status.as_deref().unwrap_or("it is"),
            added.title
        );
    }
    for problem in &synced.problems {
        println!("problem: {problem}");
    }
    print_waiting(&synced.waiting);
}

/// Which new issues the tracker puts on its board, if it has one.
fn print_new_issues(config: &proofkin::tracker::TrackerConfig) {
    if config.project.is_some() {
        println!("new issues: {}", config.new_issues.add.describe());
    }
}

fn parse_new_issues(text: &str) -> Result<proofkin::tracker::NewIssueFilter, String> {
    proofkin::tracker::NewIssueFilter::parse(text).map_err(|err| err.to_string())
}
