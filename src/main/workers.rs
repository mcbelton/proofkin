use super::*;
use proofkin::settings_history::Origin;

#[derive(Subcommand)]
pub(super) enum WorkerCommand {
    /// Create a digital worker owned by --owner.
    #[command(after_help = "\
examples:
  proofkin worker create tester --owner alice --role \"test engineer for the parser\" \\
      --providers copilot --folder app --start-with-owner
  proofkin --name tester --providers copilot --serve        (or run it yourself)
The worker gets its own key, allowlist, shared folders and audit log, but no accounts:
it always uses its owner's. Its owner is allowlisted on it (may give it tasks in its data
folder and the --folder ones, which it shares as its owner does) and it is allowlisted
on its owner (chat only); its owner's running agent lets it in within seconds, and the command
says whether it does. With --start-with-owner, its owner's agent starts it (with
--providers) whenever it starts, and stops it when it stops; the owner's web UI starts,
stops and deletes it too.")]
    Create {
        /// Name of the new worker (also its profile name).
        name: String,
        /// Profile that owns the worker and whose accounts it uses.
        #[arg(long)]
        owner: String,
        /// What the worker is for; shown to peers and given to the model with every task.
        #[arg(long)]
        role: Option<String>,
        /// Providers it runs when its owner's agent starts it (comma-separated); the
        /// owner must be signed in to each.
        #[arg(long, value_enum, value_delimiter = ',')]
        providers: Vec<Provider>,
        /// A folder its owner shares that the worker works in too (repeatable).
        #[arg(long = "folder", value_delimiter = ',')]
        folders: Vec<String>,
        /// Its owner's agent starts it whenever it starts.
        #[arg(long)]
        start_with_owner: bool,
        /// It uses its owner's Work IQ account (Microsoft 365 work context). Without this
        /// flag it can't, even though it runs on its owner's other sign-ins.
        #[arg(long)]
        workiq: bool,
    },
    /// List digital workers (all, or those of --owner).
    List {
        #[arg(long)]
        owner: Option<String>,
    },
    /// Delete a digital worker: its key, allowlist, folder settings and audit log. It
    /// leaves its owner's allowlist and squads, also those its owner's running agent uses (the
    /// command says whether it does); its data folder stays.
    Remove {
        /// Name of the worker.
        name: String,
    },
    /// Show or set a digital worker's memory: the knowledge put in front of every task it
    /// serves, and where what its verified work teaches it goes.
    #[command(after_help = "\
examples:
  proofkin worker memory analyst                    (show it)
  proofkin worker memory analyst --context glossary,q3-results --lessons analyst-lessons
  proofkin worker memory analyst --retention-days 30
  proofkin worker memory analyst --off
The --context topics are copied from its owner's knowledge into the worker's, with their
Microsoft 365 marks. A marked topic goes only into the tasks of requesters who may have its
labels (its owner, or a peer whose grant names them), and the task's signed evidence then
carries the labels, so its result is marked with them. A task whose checks passed adds a
lesson to the --lessons topic; lessons older than --retention-days are removed. Changes
take effect when the worker next starts.")]
    Memory {
        /// Name of the worker.
        name: String,
        /// Its owner's knowledge topics put in front of every task it serves
        /// (comma-separated; replaces the list; \"\" for none).
        #[arg(long, value_delimiter = ',')]
        context: Option<Vec<String>>,
        /// The topic its lessons go to (\"\" for none).
        #[arg(long)]
        lessons: Option<String>,
        /// How many days lessons are kept (default 90).
        #[arg(long)]
        retention_days: Option<u32>,
        /// It remembers nothing: no topics in front of its tasks, no lessons (its
        /// knowledge stays).
        #[arg(long, conflicts_with_all = ["context", "lessons", "retention_days"])]
        off: bool,
    },
}

pub(super) async fn run_worker(command: WorkerCommand) -> Result<()> {
    use proofkin::workers;
    match command {
        WorkerCommand::Create {
            name,
            owner,
            role,
            providers,
            folders,
            start_with_owner,
            workiq,
        } => {
            let owner = Profile::open(&owner)?;
            let addr = proofkin::EndpointAddr::new(owner.identity()?.public());
            let trust = owner.trust()?;
            let spec = workers::WorkerSpec {
                name,
                role,
                providers,
                folders,
                start_with_owner,
                workiq,
                mcp: Vec::new(),
                skills: Vec::new(),
            };
            let created = workers::create(&owner, addr, &trust, &spec)?;
            owner.update_trust_from(&Origin::cli(), |trust| {
                trust.allow(created.entry);
                Ok(())
            })?;
            let worker = &created.worker;
            println!(
                "digital worker '{}' created for '{}' (endpoint id {}); it runs on '{}''s accounts",
                worker.name, owner.name, created.id, owner.name
            );
            let mut works_in = vec!["its data folder".to_owned()];
            works_in.extend(workers::folders(worker));
            println!("works in: {}", works_in.join(", "));
            if worker.config.workiq_from_owner {
                println!("it uses '{}''s Work IQ account", owner.name);
            }
            let providers: Vec<String> = worker
                .config
                .providers
                .iter()
                .map(Provider::to_string)
                .collect();
            if worker.config.start_with_owner {
                println!(
                    "'{}''s agent starts it (running {}) whenever it starts",
                    owner.name,
                    providers.join(", ")
                );
            } else {
                println!(
                    "start it:  proofkin --name {} --providers {} --serve",
                    worker.name,
                    if providers.is_empty() {
                        "copilot".to_owned()
                    } else {
                        providers.join(",")
                    }
                );
            }
            println!(
                "share its ticket with peers:  proofkin peers id --profile {}",
                worker.name
            );
            let used = format!(
                "The running agent uses it now: '{}' lets the worker in.",
                owner.name
            );
            let asked = Agent::request_running_allowlist(&owner, created.id);
            super::squads::say_when_used(&owner, asked, &used).await;
        }
        WorkerCommand::List { owner } => {
            for name in Profile::list()? {
                let profile = Profile::open(&name)?;
                let Some(of) = &profile.config.owner else {
                    continue;
                };
                if owner.as_ref().is_some_and(|o| o != of) {
                    continue;
                }
                println!(
                    "  {name:<16} owner {of:<12} {}{}",
                    profile.config.role.as_deref().unwrap_or(""),
                    if profile.config.start_with_owner {
                        "  [starts with its owner]"
                    } else {
                        ""
                    }
                );
            }
        }
        WorkerCommand::Remove { name } => remove_worker(&name).await?,
        WorkerCommand::Memory {
            name,
            context,
            lessons,
            retention_days,
            off,
        } => {
            use proofkin::factory::memory;
            let mut worker = Profile::open(&name)?;
            let mut settings = worker.config.memory.clone();
            let changed = off || context.is_some() || lessons.is_some() || retention_days.is_some();
            if off {
                settings = memory::Memory::default();
            }
            if let Some(context) = context {
                settings.context = context
                    .into_iter()
                    .map(|t| t.trim().to_owned())
                    .filter(|t| !t.is_empty())
                    .collect();
            }
            if let Some(lessons) = lessons {
                settings.lessons = Some(lessons.trim().to_owned()).filter(|t| !t.is_empty());
            }
            if retention_days.is_some() {
                settings.retention_days = retention_days;
            }
            if changed {
                let copied = memory::configure(&mut worker, settings)?;
                if !copied.is_empty() {
                    println!(
                        "copied from '{}''s knowledge, with their marks: {}",
                        worker.config.owner.as_deref().unwrap_or_default(),
                        copied.join(", ")
                    );
                }
            }
            let settings = &worker.config.memory;
            println!("memory of '{name}':");
            println!(
                "  in front of every task: {}",
                if settings.context.is_empty() {
                    "no knowledge".to_owned()
                } else {
                    settings.context.join(", ")
                }
            );
            match &settings.lessons {
                Some(topic) => println!(
                    "  lessons: topic '{topic}', kept {} days",
                    settings
                        .retention_days
                        .unwrap_or(memory::DEFAULT_RETENTION_DAYS)
                ),
                None => println!("  lessons: none"),
            }
            if changed {
                println!("it takes effect when '{name}' next starts");
            }
        }
    }
    Ok(())
}

/// Deletes digital worker `name` (ending a factory agent's deployment on it) and takes it
/// off its owner's allowlist and squads, also those its owner's running agent uses.
pub(super) async fn remove_worker(name: &str) -> Result<()> {
    use proofkin::workers;
    let worker = Profile::open(name)?;
    let Some(owner) = worker.config.owner.clone() else {
        bail!(
            "'{name}' isn't a digital worker; delete a profile with: proofkin profile delete --profile {name}"
        );
    };
    let owner = Profile::open(&owner)?;
    // Read before they go: its owner's running agent knows it by its key.
    let mut ids: Vec<_> = worker
        .identity()
        .map(|key| key.public())
        .into_iter()
        .collect();
    ids.extend(owner.trust()?.get_by_name(name).map(|entry| entry.id));
    ids.sort();
    ids.dedup();
    let ended = workers::delete(&owner, name)?;
    let squads = workers::forget(&owner, name)?;
    println!(
        "digital worker '{name}' deleted; it left '{}''s allowlist{}",
        owner.name,
        if squads.is_empty() {
            String::new()
        } else {
            format!(" and squads {}", squads.join(", "))
        }
    );
    if !ended.is_empty() {
        println!("its deployment of factory agent {} ended", ended.join(", "));
    }
    println!("its data folder stays: {}", worker.data_folder().display());
    // Without a saved squads file there is nothing for it to take.
    let has_squads = owner.squads_path().is_file();
    let asked = async {
        for id in ids {
            Agent::request_running_allowlist(&owner, id).await?;
        }
        if has_squads {
            Agent::request_running_squads(&owner, false).await?;
        }
        Ok(())
    };
    let used = format!(
        "The running agent uses it now: the worker left '{}''s allowlist{}.",
        owner.name,
        if has_squads { " and squads" } else { "" }
    );
    super::squads::say_when_used(&owner, asked, &used).await;
    Ok(())
}
