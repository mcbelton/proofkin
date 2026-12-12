use super::*;
use proofkin::inbox::{
    self, ChannelRef, InboxRepos, RepoChange, Requests, State, WorkItems, digest, repos, view,
};
use proofkin::repo_account::RepoAccounts;

#[derive(Subcommand)]
pub(super) enum InboxCommand {
    /// List the Inbox's requests: those waiting for you first, then those not triaged yet,
    /// then the rest, each asked last first, with its ID, its state, what triage said, when
    /// and where it was last asked, and what it is about. Nothing acts on them.
    #[command(after_help = "\
examples:
  proofkin inbox list --profile alice
  proofkin inbox list --state waiting --profile alice
  proofkin inbox list --all --json --profile alice")]
    List {
        /// Only the requests in this state.
        #[arg(long, value_enum)]
        state: Option<StateArg>,
        /// The ignored requests too.
        #[arg(long)]
        all: bool,
        /// Print the requests, and how often triage was right per kind, as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Show a request: each place it was asked with its link there, what triage said and why,
    /// your grade of it, and its messages.
    Show {
        /// The request's ID, as `proofkin inbox list` shows it.
        id: String,
        /// Print it as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Ignore a request. A later message about it doesn't bring it back; `proofkin inbox
    /// retriage` does.
    Ignore {
        id: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Have a request triaged again, ignored or not: the agent triages it at its next look.
    Retriage {
        id: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// The Inbox's daily digest: what it would hold now, where it goes and where the last one
    /// went; or turn it on or off. It goes each morning through your sign-off notices
    /// (proofkin workiq notices mail|teams): by mail in full, in Teams only its counts.
    #[command(after_help = "\
examples:
  proofkin inbox digest --profile alice
  proofkin inbox digest --daily off --profile alice")]
    Digest {
        /// Turn the daily digest on (the default) or off.
        #[arg(long, value_enum)]
        daily: Option<Switch>,
        /// Print the digest as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Each connected repository's Inbox settings: the Inbox looks only while one is on.
    #[command(subcommand)]
    Repo(InboxRepoCommand),
}

#[derive(Subcommand)]
pub(super) enum InboxRepoCommand {
    /// List each connected repository's Inbox settings.
    List {
        /// Print them as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Change a connected repository's Inbox settings: what you leave out stays as it is.
    #[command(after_help = "\
examples:
  proofkin inbox repo set github.com/contoso-labs/widgets --on --description \"The widget service\" --profile alice
  proofkin inbox repo set github.com/contoso-labs/widgets --keyword widget --keyword gizmo --channel Widgets/General --profile alice
  proofkin inbox repo set https://dev.azure.com/fabrikam-dev/Gadgets/_git/app --boards fabrikam-dev/Gadgets --area-path \"Gadgets\\App\" --work --profile alice
  proofkin inbox repo set github.com/contoso-labs/widgets --off --profile alice
Triage names only the repositories on for the Inbox. It knows each by its description, keywords,
work items and Teams channels. The Inbox reads a channel once the stand-in has looked it up
(proofkin standin channel add <team> <channel>).")]
    Set {
        /// The connected repository: as `proofkin inbox repo list` shows it (host/slug), or
        /// its URL.
        repo: String,
        /// Turn it on for the Inbox.
        #[arg(long, conflicts_with = "off")]
        on: bool,
        /// Turn it off for the Inbox.
        #[arg(long)]
        off: bool,
        /// What it is, in one line, for triage.
        #[arg(long, value_name = "TEXT")]
        description: Option<String>,
        /// A word that names it (repeat for more); replaces its keywords.
        #[arg(long = "keyword", value_name = "WORD")]
        keywords: Vec<String>,
        /// Remove its keywords.
        #[arg(long, conflicts_with = "keywords")]
        no_keywords: bool,
        /// A Teams channel about it, as TEAM/CHANNEL, CHANNEL or the channel's ID (19:...);
        /// repeat for more; replaces its channels.
        #[arg(long = "channel", value_name = "TEAM/CHANNEL")]
        channels: Vec<String>,
        /// Remove its Teams channels.
        #[arg(long, conflicts_with = "channels")]
        no_channels: bool,
        /// Its work items are in this Azure Boards project.
        #[arg(long, value_name = "ORGANIZATION/PROJECT", conflicts_with_all = ["issues", "own_work_items"])]
        boards: Option<String>,
        /// An area path of the --boards project that is its (repeat for more).
        #[arg(long = "area-path", value_name = "PATH", requires = "boards")]
        area_paths: Vec<String>,
        /// Its work items are this GitHub repository's issues (owner/repo).
        #[arg(long, value_name = "OWNER/REPO", conflicts_with = "own_work_items")]
        issues: Option<String>,
        /// Its work items are its own again: its project's on Azure Repos, its issues on GitHub.
        #[arg(long)]
        own_work_items: bool,
        /// It is a work repository.
        #[arg(long, conflicts_with = "not_work")]
        work: bool,
        /// It isn't a work repository.
        #[arg(long)]
        not_work: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

/// A request's state, as `--state` takes it.
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(super) enum StateArg {
    Waiting,
    New,
    Triaged,
    Ignored,
}

impl StateArg {
    fn state(self) -> State {
        match self {
            Self::Waiting => State::Waiting,
            Self::New => State::New,
            Self::Triaged => State::Triaged,
            Self::Ignored => State::Ignored,
        }
    }
}

/// `name`'s profile, refused if it is a digital worker's: the Inbox is its owner's alone.
fn owners_profile(name: &str) -> Result<Profile> {
    let profile = Profile::open(name)?;
    inbox::owners_only(&profile)?;
    Ok(profile)
}

/// The Teams channel `given` names: a channel's ID (`19:...`), `TEAM/CHANNEL`, or a channel's
/// name.
fn channel_of(given: &str) -> ChannelRef {
    let given = given.trim();
    if given.starts_with("19:") {
        return ChannelRef {
            channel_id: Some(given.to_owned()),
            ..ChannelRef::default()
        };
    }
    match given.split_once('/') {
        Some((team, channel)) => ChannelRef {
            team: team.to_owned(),
            channel: channel.to_owned(),
            ..ChannelRef::default()
        },
        None => ChannelRef {
            channel: given.to_owned(),
            ..ChannelRef::default()
        },
    }
}

pub(super) fn run_inbox(command: InboxCommand) -> Result<()> {
    match command {
        InboxCommand::List {
            state,
            all,
            json,
            profile,
        } => {
            let profile = owners_profile(&profile.name)?;
            let requests = Requests::load(&profile)?;
            let listed: Vec<_> = view::sorted(&requests.requests)
                .into_iter()
                .filter(|r| match state {
                    Some(state) => r.state == state.state(),
                    None => all || r.state != State::Ignored,
                })
                .collect();
            if json {
                let listed: Vec<_> = listed
                    .iter()
                    .map(|request| view::request_json(request, false))
                    .collect();
                let tallies = proofkin::inbox::triage::tallies(&requests);
                let out = serde_json::json!({ "requests": listed, "tallies": tallies });
                println!("{}", serde_json::to_string_pretty(&out)?);
                return Ok(());
            }
            if listed.is_empty() {
                let accounts = RepoAccounts::load(&profile.dir)?;
                if InboxRepos::load(&profile)?.on(&accounts).is_empty() {
                    println!(
                        "profile '{}': the Inbox is off: it looks only while a connected repository is on for it (proofkin inbox repo set <repo> --on --profile {})",
                        profile.name, profile.name
                    );
                } else {
                    println!("profile '{}': no requests to show", profile.name);
                }
                return Ok(());
            }
            for request in listed {
                println!("{}", view::line(request, &chrono::Local));
            }
        }
        InboxCommand::Show { id, json, profile } => {
            let profile = owners_profile(&profile.name)?;
            let requests = Requests::load(&profile)?;
            let Some(request) = requests.get(id.trim()) else {
                bail!("there is no request {:?} in the Inbox", id.trim());
            };
            if json {
                let out = view::request_json(request, true);
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                print!("{}", view::describe(request, &chrono::Local));
            }
        }
        InboxCommand::Ignore { id, profile } => {
            let profile = owners_profile(&profile.name)?;
            Requests::update(&profile, |requests| requests.ignore(id.trim()))?;
            println!(
                "request {} is ignored; have it triaged again with: proofkin inbox retriage {} --profile {}",
                id.trim(),
                id.trim(),
                profile.name
            );
        }
        InboxCommand::Retriage { id, profile } => {
            let profile = owners_profile(&profile.name)?;
            Requests::update(&profile, |requests| requests.retriage(id.trim()))?;
            println!(
                "request {} is triaged again at the agent's next look, within {} minutes",
                id.trim(),
                inbox::triage::EVERY.as_secs() / 60
            );
        }
        InboxCommand::Digest {
            daily,
            json,
            profile,
        } => {
            let profile = owners_profile(&profile.name)?;
            if let Some(daily) = daily {
                digest::set_daily(&profile, daily == Switch::On)?;
            }
            let (now, state) = digest::now(&profile)?;
            if json {
                let out = serde_json::json!({
                    "daily": state.daily,
                    "setting": digest::describe_setting(&profile, &state),
                    "last": state.last.as_ref().map(digest::Sent::to_json),
                    "digest": now.to_json(),
                });
                println!("{}", serde_json::to_string_pretty(&out)?);
                return Ok(());
            }
            println!(
                "profile '{}': {}",
                profile.name,
                digest::describe_setting(&profile, &state)
            );
            if daily.is_none() {
                println!();
                print!("{}", now.describe(&profile.name, &chrono::Local));
            }
        }
        InboxCommand::Repo(InboxRepoCommand::List { json, profile }) => {
            let profile = owners_profile(&profile.name)?;
            let settings = InboxRepos::load(&profile)?;
            let accounts = RepoAccounts::load(&profile.dir)?;
            if json {
                let out = view::repos_json(&settings, &accounts);
                println!("{}", serde_json::to_string_pretty(&out)?);
                return Ok(());
            }
            if accounts.accounts.is_empty() && settings.repos.is_empty() {
                println!(
                    "profile '{}' has no connected repository; connect one with: proofkin repo connect <url> --profile {}",
                    profile.name, profile.name
                );
                return Ok(());
            }
            for connected in &accounts.accounts {
                let shown = settings
                    .get(&connected.repo)
                    .cloned()
                    .unwrap_or_else(|| inbox::RepoSettings::new(connected.repo.clone()));
                println!("{}", view::describe_repo(&shown, true));
            }
            for kept in &settings.repos {
                if accounts.get(&kept.repo).is_none() {
                    println!("{}", view::describe_repo(kept, false));
                }
            }
        }
        InboxCommand::Repo(InboxRepoCommand::Set {
            repo,
            on,
            off,
            description,
            keywords,
            no_keywords,
            channels,
            no_channels,
            boards,
            area_paths,
            issues,
            own_work_items,
            work,
            not_work,
            profile,
        }) => {
            let profile = owners_profile(&profile.name)?;
            let accounts = RepoAccounts::load(&profile.dir)?;
            let repo = repos::named(&accounts, &repo)?;
            let work_items = match (boards, issues) {
                (Some(boards), _) => {
                    let Some((organization, project)) = boards.trim().split_once('/') else {
                        bail!("--boards takes ORGANIZATION/PROJECT, not {boards:?}");
                    };
                    Some(Some(WorkItems::AzureBoards {
                        organization: organization.to_owned(),
                        project: project.to_owned(),
                        area_paths,
                    }))
                }
                (None, Some(issues)) => Some(Some(WorkItems::Github { repo: issues })),
                (None, None) => own_work_items.then_some(None),
            };
            let change = RepoChange {
                on: (on || off).then_some(on),
                description,
                work_items,
                channels: if no_channels {
                    Some(Vec::new())
                } else {
                    (!channels.is_empty()).then(|| channels.iter().map(|c| channel_of(c)).collect())
                },
                keywords: if no_keywords {
                    Some(Vec::new())
                } else {
                    (!keywords.is_empty()).then_some(keywords)
                },
                work: (work || not_work).then_some(work),
            };
            let set = repos::set(&profile, &repo, change)?;
            println!(
                "profile '{}': {}",
                profile.name,
                view::describe_repo(&set, true)
            );
        }
    }
    Ok(())
}
