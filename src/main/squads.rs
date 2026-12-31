use super::*;
use proofkin::owner_keeps::KeepsChange;

#[derive(Subcommand)]
pub(super) enum SquadCommand {
    /// Create or replace a squad of allowlisted peers.
    #[command(after_help = "\
examples:
  proofkin squad create qa --member alice,tester --profile boss
In a plan, `#qa` runs a step on the least busy online member of squad qa. `#any` is built in:
every peer on your allowlist, so no squad is needed for a step any peer can do (`any` can't
name a squad of yours). A running agent uses the squad within seconds, and the command says
whether it does.")]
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
    /// Remove a squad. A running agent stops using it within seconds, and the command says
    /// whether it did.
    Remove {
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
pub(super) enum ProjectCommand {
    /// Create or replace a project of one or more linked repositories.
    #[command(after_help = "\
examples:
  proofkin project create shop --repo acme/web --repo acme/api --repo acme/infra --order acme/infra,acme/api
  proofkin project create shop --repo acme.ghe.com/acme/web --repo https://dev.azure.com/acme/shop/_git/api --tracker ado:acme/shop
A repository without a host (acme/web) is the one of that name on any host its folders are on.
A plan with `project: shop` is tracked in the project's tracker (by default its first --repo),
and its pull requests merge in the project's order: in the first example acme/infra's first,
then acme/api's, then acme/web's. Draft one with proofkin plan draft --project shop.
With --merge owner its pull requests are the owner's to merge, and with --delegate off its
sign-offs the owner's to answer, whatever the boss's setting; `default` goes back to that
setting. Replacing the project without them keeps what it had.")]
    Create {
        name: String,
        /// A repository it links: owner/repo (on any host), host/owner/repo or an Azure Repos
        /// URL. Their changes land in this order unless --order says (repeatable, or
        /// comma-separated).
        #[arg(
            long,
            value_delimiter = ',',
            required = true,
            value_name = "REPOSITORY"
        )]
        repo: Vec<String>,
        /// The repositories whose changes land first, in order, each as --repo names it
        /// (comma-separated); the others follow in the order --repo gives them.
        #[arg(long, value_delimiter = ',', value_name = "REPOSITORY")]
        order: Vec<String>,
        /// Where its plans' runs are tracked: owner/repo (on the profile's GitHub host),
        /// host/owner/repo, or ado:<organization>/<project> for Azure Boards (default: the
        /// first --repo).
        #[arg(long, value_name = "TRACKER")]
        tracker: Option<String>,
        #[command(flatten)]
        keeps: KeepsChange,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// List projects, with their repositories in the order their changes land, and whether
    /// merges and sign-offs stay with their owner.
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

/// Says whether the agent running for `profile` uses a change this command saved: `asked` is
/// what it answered when asked to take it, which isn't awaited when no agent runs.
pub(super) async fn say_when_used<T>(
    profile: &Profile,
    asked: impl Future<Output = Result<T>>,
    used: &str,
) {
    // Asked after the change is saved: an agent locks its profile before it reads it, so one
    // that isn't running yet starts with the change.
    if !profile.is_running() {
        println!(
            "No agent is running for profile '{}': the change applies when it next starts.",
            profile.name
        );
        return;
    }
    match asked.await {
        Ok(_) => println!("{used}"),
        Err(error) => println!(
            "The running agent didn't confirm that it uses the change ({error:#}): restart it to \
             apply it."
        ),
    }
}

const SQUADS_USED: &str = "The running agent uses it now, in plan checks, placement and topic \
                           sharing.";

pub(super) async fn run_squad(command: SquadCommand) -> Result<()> {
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
            let (_, squads) =
                SquadStore::update(&profile.squads_path(), |squads| squads.set(&name, member))?;
            let squad = squads.get(&name).expect("just set");
            println!(
                "profile '{}': squad {name} = {}",
                profile.name,
                squad.members.join(", ")
            );
            let asked = Agent::request_running_squads(&profile, None);
            say_when_used(&profile, asked, SQUADS_USED).await;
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
            SquadStore::update(&profile.squads_path(), |squads| {
                if !squads.remove(&name) {
                    bail!("profile '{}' has no squad {name}", profile.name);
                }
                Ok(())
            })?;
            println!("profile '{}': removed squad {name}", profile.name);
            let asked = Agent::request_running_squads(&profile, None);
            say_when_used(&profile, asked, SQUADS_USED).await;
        }
    }
    Ok(())
}

pub(super) fn run_project(command: ProjectCommand) -> Result<()> {
    use proofkin::project::{Project, ProjectStore};
    match command {
        ProjectCommand::Create {
            name,
            repo,
            order,
            tracker,
            keeps,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let project = Project::new(&name, &repo, &order, tracker.as_deref())?;
            let project = ProjectStore::update(&profile.projects_path(), |store| {
                Ok(store.replace(project, keeps))
            })?;
            println!(
                "profile '{}': project {} = {}, in the order their changes land; tracked in {}; {}",
                profile.name,
                project.name,
                project.repos.join(", "),
                proofkin::tracker::project_tracked_in(&profile, &project, &[]),
                project.keeps.describe()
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
                    "  {:<12} {}; tracked in {}; {}",
                    project.name,
                    project.repos.join(", "),
                    proofkin::tracker::project_tracked_in(&profile, &project, &[]),
                    project.keeps.describe()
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
