use super::*;

#[derive(Subcommand)]
// Parsed once per run: boxing `New`'s options would only make them harder to read.
#[allow(clippy::large_enum_variant)]
pub(super) enum IdeaCommand {
    /// Start a flow from an idea: its spec and prototype start now, in the folder you pick.
    New {
        /// The problem the idea solves.
        #[arg(long)]
        problem: String,
        /// Who uses it.
        #[arg(long, default_value = "")]
        users: String,
        /// What it must respect: platforms, deadlines, policies.
        #[arg(long, default_value = "")]
        constraints: String,
        /// The peer whose folder holds the work, or `#squad`.
        #[arg(long)]
        peer: String,
        /// A folder the peer shares with you; its work lands there through pull requests
        /// when the folder takes them.
        #[arg(
            long,
            conflicts_with = "new_repo",
            required_unless_present = "new_repo"
        )]
        folder: Option<String>,
        /// Or a new GitHub repository by this name, made with your account and linked as a
        /// folder of --peer: your digital worker, a connected peer that links it for you, or
        /// each member of the squad that can have it. It says what it will make and asks
        /// first.
        #[arg(long, value_name = "NAME")]
        new_repo: Option<String>,
        /// The new repository's starter (see `proofkin repo create --help`).
        #[arg(long, value_enum, requires = "new_repo")]
        starter: Option<proofkin::repo_new::Starter>,
        /// The new repository is public (default: private).
        #[arg(long, requires = "new_repo")]
        public: bool,
        /// The account or organization that owns the new repository (default: yours).
        #[arg(long, requires = "new_repo")]
        owner: Option<String>,
        /// The new repository's license, by GitHub's key (mit, apache-2.0…).
        #[arg(long, requires = "new_repo")]
        license: Option<String>,
        /// The new repository also gets the spec and design starters.
        #[arg(long, requires = "new_repo")]
        spec: bool,
        /// Don't ask: you confirm the new repository's name, visibility and owner.
        #[arg(long, requires = "new_repo")]
        yes: bool,
        /// The squad that reviews the implementation: one of yours (default: qa if you have
        /// it, else #any).
        #[arg(long)]
        reviewers: Option<String>,
        /// The folder's test check the implementation runs (default: test).
        #[arg(long)]
        test: Option<String>,
        /// The folder's lint check the implementation runs (default: lint).
        #[arg(long)]
        lint: Option<String>,
        /// A knowledge topic the spec, design and implementation steps read (repeat, or
        /// separate with commas; default: none). A Microsoft 365 topic goes only to members
        /// whose grant covers its labels.
        #[arg(long, value_name = "TOPIC", value_delimiter = ',')]
        knowledge: Vec<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// The flows, newest first, with where each is.
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Where a flow is.
    Show {
        /// The flow (idea-N).
        id: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Pause a flow: nothing of it starts and you aren't asked until you resume it; its
    /// running plan pauses too.
    Pause {
        id: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Resume a paused flow where it left off.
    Resume {
        id: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Do a flow's rejected or failed stage again, with what to change.
    Redo {
        id: String,
        /// What to change (default: the note of its rejection).
        #[arg(long, default_value = "")]
        note: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

/// `proofkin idea ...` (#1047): asks the profile's running web UI, which runs the flows.
pub(super) async fn run_idea_command(command: IdeaCommand) -> Result<()> {
    use reqwest::Method;
    let path_of = |id: &str, action: &str| -> Result<String> {
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            bail!("a flow is named idea-N, as `proofkin idea list` shows");
        }
        Ok(format!("/api/ideas/{id}{action}"))
    };
    let (profile, method, path, body) = match command {
        IdeaCommand::New {
            problem,
            users,
            constraints,
            peer,
            folder,
            new_repo,
            starter,
            public,
            owner,
            license,
            spec,
            yes,
            reviewers,
            test,
            lint,
            knowledge,
            profile,
        } => {
            let starter = starter.unwrap_or_default();
            if let Some(name) = &new_repo {
                // Nothing is made before the owner confirms what would be. The running web UI
                // says, as it can ask the peers it is connected to (a worker, or a squad's).
                let me = Profile::open(&profile.name)?;
                let wanted = serde_json::json!({
                    "name": name,
                    "owner": owner,
                    "private": !public,
                    "starter": starter,
                    "license": license,
                    "spec": spec,
                    "folder": name,
                    "peer": peer,
                });
                let Some(planned) =
                    proofkin::ui::idea_in_running_ui(&me, Method::POST, "/api/new-repo", &wanted)
                        .await?
                else {
                    bail!(
                        "the web UI of '{}' isn't running: flows from an idea run there (start \
                         the agent with `--ui --profile {}`)",
                        me.name,
                        me.name
                    );
                };
                println!("{planned}");
                if !confirmed(yes, "Create it and start the flow?")? {
                    println!("Nothing was created.");
                    return Ok(());
                }
            }
            (
                profile,
                Method::POST,
                "/api/ideas".to_owned(),
                serde_json::json!({
                    "problem": problem,
                    "users": users,
                    "constraints": constraints,
                    "peer": peer,
                    "folder": folder,
                    "new_repo": new_repo,
                    "starter": starter,
                    "private": !public,
                    "owner": owner,
                    "license": license,
                    "spec": spec,
                    "confirmed": new_repo.is_some(),
                    "reviewers": reviewers,
                    "test": test,
                    "lint": lint,
                    "knowledge": knowledge,
                }),
            )
        }
        IdeaCommand::List { profile } => (
            profile,
            Method::GET,
            "/api/ideas".to_owned(),
            serde_json::json!({}),
        ),
        IdeaCommand::Show { id, profile } => (
            profile,
            Method::GET,
            path_of(&id, "")?,
            serde_json::json!({}),
        ),
        IdeaCommand::Pause { id, profile } => (
            profile,
            Method::POST,
            path_of(&id, "/pause")?,
            serde_json::json!({}),
        ),
        IdeaCommand::Resume { id, profile } => (
            profile,
            Method::POST,
            path_of(&id, "/resume")?,
            serde_json::json!({}),
        ),
        IdeaCommand::Redo { id, note, profile } => (
            profile,
            Method::POST,
            path_of(&id, "/redo")?,
            serde_json::json!({ "note": note }),
        ),
    };
    let profile = Profile::open(&profile.name)?;
    let Some(message) = proofkin::ui::idea_in_running_ui(&profile, method, &path, &body).await?
    else {
        bail!(
            "the web UI of '{}' isn't running: flows from an idea run there (start the agent \
             with `--ui --profile {}`)",
            profile.name,
            profile.name
        );
    };
    println!("{message}");
    Ok(())
}
