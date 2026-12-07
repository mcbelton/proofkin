use super::*;

#[derive(Subcommand)]
pub(super) enum SquadCommand {
    /// Create or replace a squad of allowlisted peers.
    #[command(after_help = "\
examples:
  proofkin squad create qa --member alice,tester --profile boss
In a plan, `#qa` runs a step on the least busy online member of squad qa. `#any` is built in:
every peer on your allowlist, so no squad is needed for a step any peer can do (`any` can't
name a squad of yours).")]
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
    /// Remove a squad.
    Remove {
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
pub(super) enum ProjectCommand {
    /// Create or replace a project of several linked repositories.
    #[command(after_help = "\
examples:
  proofkin project create shop --repo acme/web --repo acme/api --repo acme/infra --order acme/infra,acme/api
A plan with `project: shop` is tracked in the project's tracker (by default its first --repo),
and its pull requests merge in the project's order: here acme/infra's first, then acme/api's,
then acme/web's. Draft one with proofkin plan draft --project shop.")]
    Create {
        name: String,
        /// A repository it links, in the order their changes land unless --order says
        /// (repeatable, or comma-separated): at least two.
        #[arg(
            long,
            value_delimiter = ',',
            required = true,
            value_name = "OWNER/REPO"
        )]
        repo: Vec<String>,
        /// The repositories whose changes land first, in order (comma-separated); the
        /// others follow in the order --repo gives them.
        #[arg(long, value_delimiter = ',', value_name = "OWNER/REPO")]
        order: Vec<String>,
        /// The repository its plans' runs are tracked in (default: the first --repo).
        #[arg(long, value_name = "OWNER/REPO")]
        tracker: Option<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// List projects, with their repositories in the order their changes land.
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

pub(super) fn run_squad(command: SquadCommand) -> Result<()> {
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
            let mut squads = SquadStore::load(&profile.squads_path())?;
            squads.set(&name, member)?;
            squads.save(&profile.squads_path())?;
            let squad = squads.get(&name).expect("just set");
            println!(
                "profile '{}': squad {name} = {}",
                profile.name,
                squad.members.join(", ")
            );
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
            let mut squads = SquadStore::load(&profile.squads_path())?;
            if !squads.remove(&name) {
                bail!("profile '{}' has no squad {name}", profile.name);
            }
            squads.save(&profile.squads_path())?;
            println!("profile '{}': removed squad {name}", profile.name);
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
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let project = Project::new(&name, &repo, &order, tracker.as_deref())?;
            ProjectStore::update(&profile.projects_path(), |store| {
                store.set(project.clone());
                Ok(())
            })?;
            println!(
                "profile '{}': project {} = {}, in the order their changes land; tracked in {}",
                profile.name,
                project.name,
                project.repos.join(", "),
                project.tracker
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
                    "  {:<12} {}; tracked in {}",
                    project.name,
                    project.repos.join(", "),
                    project.tracker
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
