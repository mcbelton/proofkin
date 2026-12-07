use super::*;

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

pub(super) async fn run_tracker(command: TrackerCommand) -> Result<()> {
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

fn print_synced(synced: &proofkin::tracker::Synced) {
    if synced.closed.is_empty() {
        println!("no run issue to close");
    }
    for num in &synced.closed {
        println!("closed run issue #{num}: all its sub-issues are closed");
    }
    print_waiting(&synced.waiting);
}
