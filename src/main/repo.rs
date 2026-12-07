use super::*;

#[derive(Subcommand)]
pub(super) enum RepoCommand {
    /// Clone a repository with the profile's GitHub account and share it with peers
    /// (a git worktree per task).
    #[command(after_help = "\
examples:
  proofkin github login --gh-user alice --profile alice
  proofkin repo link acme/shop --access full --check test=\"npm test\" --check lint=\"npm run lint\" --profile alice
  proofkin repo link acme/shop --access full --detect-checks --try --profile alice
  proofkin peers allow <boss-ticket> --profile alice --delegate --access full --share data,shop
Agents' tasks commit on p2p/... branches; review them with repo branches and open a
pull request with repo pr.
--detect-checks proposes checks from the repository's files (package.json scripts, run with
the package manager its lockfile names; pyproject.toml, tox.ini or requirements with pytest;
go.mod; a .NET solution or project; pom.xml or build.gradle; Cargo.toml; a Makefile's test
and lint targets; the run: steps of .github/workflows/*.yml). It prints each with where it
came from and asks whether to keep it, edit it or drop it: nothing runs before you keep it.
--try then runs the kept ones once on the default branch, in a clean checkout, and leaves
out each that fails unless you keep it anyway.")]
    Link {
        /// owner/repo, host/owner/repo or an https URL.
        repo: String,
        /// Folder name peers use (default: the repository name).
        #[arg(long = "as")]
        name: Option<String>,
        #[arg(long, value_enum, default_value_t = Access::WorkspaceWrite)]
        access: Access,
        #[arg(long = "check", value_name = "NAME=COMMAND")]
        checks: Vec<String>,
        /// Propose checks from the repository's files and ask which to keep.
        #[arg(long)]
        detect_checks: bool,
        /// Run the checks you keep once on the default branch before adding them.
        #[arg(long = "try", requires = "detect_checks")]
        try_checks: bool,
        /// Keep every proposed check without asking (with --try, but for those that fail).
        #[arg(long, requires = "detect_checks")]
        yes: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Create a GitHub repository with the profile's account, seed its first commit from a
    /// starter, and link it as a folder with the starter's checks. It says what it will make
    /// and asks before making anything (--yes answers for you).
    #[command(after_help = "\
starters:
  empty    a README, a .gitignore and the --license you pick (no checks)
  node     a Node and TypeScript service
  python   a Python service
  go       a Go service
  dotnet   a .NET API
  static   a static web app
Each stack starter has the checks test and lint, and a CI workflow that runs them.

examples:
  proofkin repo create shop --starter node --profile alice
  proofkin repo create site --public --owner acme --starter static --license mit --profile alice
  proofkin repo create wishlist --starter python --spec --worker builder --profile alice")]
    Create {
        /// The repository's name on GitHub.
        name: String,
        /// Only its owner and those they invite see it (the default).
        #[arg(long, conflicts_with = "public")]
        private: bool,
        /// Anyone can see it.
        #[arg(long)]
        public: bool,
        /// The account or organization that owns it (default: the profile's account).
        #[arg(long)]
        owner: Option<String>,
        #[arg(long, value_enum, default_value_t = proofkin::repo_new::Starter::Empty)]
        starter: proofkin::repo_new::Starter,
        /// A license GitHub knows, by its key: mit, apache-2.0, gpl-3.0…
        #[arg(long)]
        license: Option<String>,
        /// Also Proofkin's spec and design starters.
        #[arg(long)]
        spec: bool,
        /// Folder name peers use (default: the repository name).
        #[arg(long = "as")]
        folder: Option<String>,
        #[arg(long, value_enum, default_value_t = Access::WorkspaceWrite)]
        access: Access,
        /// Link it on this digital worker of the profile instead, with full access for you
        /// and pull request steps, for a flow from an idea.
        #[arg(long, conflicts_with = "access")]
        worker: Option<String>,
        /// Don't ask: you confirm the name, the visibility and the owner.
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Fetch and fast-forward the clone.
    Sync {
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Branches agents' tasks committed to, newest first.
    Branches {
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Push a task branch and open a pull request into the repository's branch. Its
    /// description closes the issues the branch's commit is for (its `Refs:` lines)
    /// and ends with the proof the commit carries: the record its agent signed (who
    /// made it, the checks that ran on it) and the claims of your evidence run that
    /// has it.
    Pr {
        name: String,
        branch: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long, default_value = "")]
        body: String,
        /// Leave the proof out of the description.
        #[arg(long)]
        no_proof: bool,
        /// Don't close the issues the commit is for.
        #[arg(long)]
        no_close: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Add CI to a repository without a GitHub Actions workflow: open a pull request that adds
    /// .github/workflows/proofkin-checks.yml, which runs the folder's checks, a job each, on
    /// pull requests and on pushes to the default branch, on the OS and with the toolchains of
    /// its stack. It shows the workflow and asks before pushing anything (--yes answers for
    /// you).
    #[command(after_help = "\
Once it has merged, the boss merges a plan's pull request there once CI has run on its head,
as in any repository with CI. Pushing a workflow needs the GitHub account's workflow scope.
Without CI, the boss can instead merge on the checks the step's worker ran and signed:
proofkin share pull-requests <folder> --merge-without-ci.

examples:
  proofkin repo add-ci shop --profile alice
  proofkin repo add-ci shop --yes --profile alice")]
    AddCi {
        name: String,
        /// Don't ask: you confirm the workflow.
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Stop sharing a repository and forget it (--delete also removes the clone).
    Unlink {
        name: String,
        #[arg(long)]
        delete: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

/// Shared folder `name` of `profile`, for its checks.
fn shared_folder(profile: &Profile, name: &str) -> Result<proofkin::shares::Share> {
    profile
        .shares()?
        .get(name)
        .cloned()
        .ok_or_else(|| anyhow!("profile '{}' shares no folder named '{name}'", profile.name))
}

/// After a folder is shared without `--detect`: the checks its files propose, if any, and how
/// to add them.
pub(super) fn hint_detected_checks(profile: &Profile, name: &str) -> Result<()> {
    let share = shared_folder(profile, name)?;
    let proposals =
        proofkin::check_detect::new_to(&share.checks, proofkin::check_detect::detect(&share.path));
    if !proposals.is_empty() {
        let names: Vec<&str> = proposals.iter().map(|p| p.name.as_str()).collect();
        println!(
            "its files propose the checks {}: see them and pick which to keep with \
             proofkin share checks {name} --detect --try --profile {}",
            names.join(", "),
            profile.name
        );
    }
    Ok(())
}

/// What Try checks did, a line for each check, with the end of a failing one's output.
fn print_tried(tried: &proofkin::check_detect::Tried) {
    println!("tried on {}:", tried.on);
    for r in &tried.results {
        let result = if r.passed { "passed" } else { "FAILED" };
        println!("  {result} {}: {} ({})", r.name, r.outcome(), r.command);
        if !r.passed {
            let lines: Vec<&str> = r.output.lines().collect();
            for line in &lines[lines.len().saturating_sub(8)..] {
                println!("      {line}");
            }
        }
    }
}

/// Proposes checks for shared folder `name` from its files (#1152) and adds those its owner
/// keeps: each printed with where it came from, then asked about on the terminal, to keep,
/// edit or drop (`yes` keeps them all; without a terminal, it only prints them). With
/// `try_them`, the kept ones run once on the default branch first, and each that fails is
/// left out unless the owner keeps it anyway (never with `yes`).
pub(super) async fn add_detected_checks(
    profile: &Profile,
    name: &str,
    try_them: bool,
    yes: bool,
) -> Result<()> {
    use proofkin::check_detect::{detect, kept_after_try, new_to, try_checks};
    let share = shared_folder(profile, name)?;
    let proposals = new_to(&share.checks, detect(&share.path));
    if proposals.is_empty() {
        println!("'{name}': its files propose no checks it doesn't have");
        return Ok(());
    }
    println!("'{name}': its files propose these checks:");
    for p in &proposals {
        println!("  {}: {}\n      from {}", p.name, p.command, p.source);
    }
    if !yes && !std::io::stdin().is_terminal() {
        println!(
            "No checks were added: there is no terminal to ask on; add --yes to keep them all"
        );
        return Ok(());
    }
    let mut accepted = std::collections::BTreeMap::new();
    for p in proposals {
        let answer = if yes {
            "y".to_owned()
        } else {
            answer_to(&format!("keep {}: {}? [y/N, e to edit]", p.name, p.command))?
        };
        match answer.to_ascii_lowercase().as_str() {
            "y" | "yes" => {
                accepted.insert(p.name, p.command);
            }
            "e" | "edit" => {
                let command = answer_to(&format!("command for {} [{}]:", p.name, p.command))?;
                let command = if command.is_empty() {
                    p.command
                } else {
                    command
                };
                accepted.insert(p.name, command);
            }
            _ => {}
        }
    }
    if try_them && !accepted.is_empty() {
        let root = profile.worktrees_dir().join(name);
        let timeout = proofkin::evidence::CHECK_TIMEOUT;
        let tried = try_checks(&share.path, &root, &accepted, timeout).await?;
        print_tried(&tried);
        let mut keep_failing = Vec::new();
        for r in tried.results.iter().filter(|r| !r.passed) {
            let question = format!("{} failed on the default branch. Keep it anyway?", r.name);
            if !yes && confirmed(false, &question)? {
                keep_failing.push(r.name.clone());
            }
        }
        let (kept, left_out) = kept_after_try(&accepted, &tried.results, &keep_failing);
        if !left_out.is_empty() {
            println!(
                "left out, as it failed on the default branch: {} (fix it, or keep it anyway \
                 with proofkin share checks {name} --detect)",
                left_out.join(", ")
            );
        }
        accepted = kept;
    }
    if accepted.is_empty() {
        println!("'{name}': no checks were added");
        return Ok(());
    }
    let added: Vec<String> = accepted.keys().cloned().collect();
    let (checks, _) = profile.update_shares(|shares| {
        let mut checks = shares
            .get(name)
            .map(|s| s.checks.clone())
            .unwrap_or_default();
        checks.extend(accepted);
        shares.set_checks(name, checks)?;
        Ok(shares
            .get(name)
            .map(|s| s.checks.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default())
    })?;
    println!(
        "profile '{}': '{name}' adds the checks {}; its checks: {}",
        profile.name,
        added.join(", "),
        checks.join(", ")
    );
    Ok(())
}

/// Try checks for a shared folder's own checks: runs each once on the default branch and
/// says how each did, changing nothing. Fails if one of them did.
pub(super) async fn try_folder_checks(profile: &Profile, name: &str) -> Result<()> {
    let share = shared_folder(profile, name)?;
    if share.checks.is_empty() {
        bail!(
            "'{name}' has no checks to try; propose some from its files with: proofkin share \
             checks {name} --detect"
        );
    }
    let root = profile.worktrees_dir().join(name);
    let tried = proofkin::check_detect::try_checks(
        &share.path,
        &root,
        &share.checks,
        proofkin::evidence::CHECK_TIMEOUT,
    )
    .await?;
    print_tried(&tried);
    let failed: Vec<&str> = tried
        .results
        .iter()
        .filter(|r| !r.passed)
        .map(|r| r.name.as_str())
        .collect();
    if !failed.is_empty() {
        bail!(
            "'{name}': {} failed on the default branch, so a plan step that runs it fails too",
            failed.join(", ")
        );
    }
    Ok(())
}

pub(super) async fn run_repo(command: RepoCommand) -> Result<()> {
    use proofkin::github::{RepoStore, link, task_branches, unlink};
    match command {
        RepoCommand::Link {
            repo,
            name,
            access,
            checks,
            detect_checks,
            try_checks,
            yes,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let checks = proofkin::shares::parse_checks(&checks)?;
            let (repo, _) = link(&profile, &repo, name.as_deref(), access, checks).await?;
            println!(
                "profile '{}': linked {} ({}) as folder '{}' at {} (at most {access}, a worktree per task)",
                profile.name,
                repo.slug,
                repo.branch,
                repo.name,
                repo.path.display()
            );
            if detect_checks {
                add_detected_checks(&profile, &repo.name, try_checks, yes).await?;
            } else {
                hint_detected_checks(&profile, &repo.name)?;
            }
            println!(
                "grant it to a peer: proofkin peers allow <peer> --profile {} --delegate --access {access} --share data,{}",
                profile.name, repo.name
            );
        }
        RepoCommand::List { profile } => {
            for r in RepoStore::load(&Profile::open(&profile.name)?.repos_path())?.repos {
                println!(
                    "  {:<14} {}/{} ({})  {}",
                    r.name,
                    r.host,
                    r.slug,
                    r.branch,
                    r.path.display()
                );
            }
        }
        RepoCommand::Create {
            name,
            private: _,
            public,
            owner,
            starter,
            license,
            spec,
            folder,
            access,
            worker,
            yes,
            profile,
        } => {
            use proofkin::repo_new::{self, NewRepo};
            let me = Profile::open(&profile.name)?;
            let new = NewRepo {
                name,
                owner,
                private: !public,
                starter,
                license,
                spec,
                folder,
            };
            let target = match &worker {
                Some(worker) => proofkin::workers::worker_of(&me, worker)?,
                None => me.clone(),
            };
            let planned = repo_new::plan(&target, &new).await?;
            println!("{}", planned.summary);
            println!("  first commit: {}", planned.files.join(", "));
            for (check, command) in &planned.checks {
                println!("  check {check}: {command}");
            }
            if !confirmed(yes, "Create it?")? {
                println!("Nothing was created.");
                return Ok(());
            }
            let (made, on) = match &worker {
                Some(worker) => {
                    let owner_id = me.identity()?.public();
                    let (_, made) =
                        repo_new::create_for_worker(&me, owner_id, worker, &new).await?;
                    (made, worker.clone())
                }
                None => (
                    repo_new::create(&me, &new, access, None).await?,
                    format!("profile '{}'", me.name),
                ),
            };
            println!("{}", repo_new::made_text(&made, &on));
            println!("  clone: {} ({})", made.path.display(), made.branch);
            match &worker {
                Some(worker) => println!(
                    "next: restart {worker} if it runs, then start a flow on it: proofkin idea \
                     new --peer {worker} --folder {} --problem \"...\" --profile {}",
                    made.folder, me.name
                ),
                None => println!(
                    "next: open Develop in the web UI on folder {}, or grant it to a peer: \
                     proofkin peers allow <peer> --profile {} --delegate --access {access} \
                     --share data,{}",
                    made.folder, me.name, made.folder
                ),
            }
        }
        RepoCommand::Sync { name, profile } => {
            let profile = Profile::open(&profile.name)?;
            let repo = RepoStore::load(&profile.repos_path())?.get(&name)?.clone();
            let head = profile.github()?.sync(&repo).await?;
            println!("{name}: {} at {head}", repo.branch);
        }
        RepoCommand::Branches { name, profile } => {
            let profile = Profile::open(&profile.name)?;
            let repo = RepoStore::load(&profile.repos_path())?.get(&name)?.clone();
            for b in task_branches(&repo).await? {
                println!(
                    "  {:<36} {}  {}",
                    b.name,
                    proofkin::runs::utc(b.unix),
                    b.subject
                );
            }
        }
        RepoCommand::Pr {
            name,
            branch,
            title,
            mut body,
            no_proof,
            no_close,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let repo = RepoStore::load(&profile.repos_path())?.get(&name)?.clone();
            let creds = profile.github()?;
            let found = task_branches(&repo)
                .await?
                .into_iter()
                .find(|b| b.name == branch);
            let title = match title {
                Some(t) => t,
                None => found.as_ref().map(|b| b.subject.clone()).with_context(|| {
                    format!("{name} has no branch {branch} (see repo branches)")
                })?,
            };
            if !no_close && let Some(b) = &found {
                let closes = proofkin::tracker::closing_lines(&b.issues, &repo.slug);
                if !closes.is_empty() {
                    println!("closes: {}", b.issues.join(", "));
                    body = format!("{closes}\n{body}");
                }
            }
            creds.push(&repo, &branch).await?;
            if !no_proof {
                match creds.pr_proof(&repo, &branch, &profile).await {
                    Ok(Some(proof)) => {
                        println!("with its proof: {}", proof.summary);
                        body += &proof.markdown;
                    }
                    Ok(None) => println!("without proof: its commit has no signed record"),
                    Err(e) => println!("without proof: {e:#}"),
                }
            }
            println!("{}", creds.create_pr(&repo, &branch, &title, &body).await?);
        }
        RepoCommand::AddCi { name, yes, profile } => {
            use proofkin::add_ci;
            let profile = Profile::open(&profile.name)?;
            let Some(offer) = add_ci::offer_for(&profile, &name)? else {
                println!(
                    "'{name}' has a CI workflow already: the boss merges a pull request there \
                     once CI has run on its head"
                );
                return Ok(());
            };
            println!("{}", offer.summary(&name));
            println!("{}:\n{}", offer.path, offer.workflow);
            if !confirmed(yes, "Open the pull request?")? {
                println!("Nothing was pushed.");
                return Ok(());
            }
            let (_, url) = add_ci::open_pull_request(&profile, &name).await?;
            println!("opened: {url}");
        }
        RepoCommand::Unlink {
            name,
            delete,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            unlink(&profile, &name, delete)?;
            println!("profile '{}': unlinked {name}", profile.name);
        }
    }
    Ok(())
}
