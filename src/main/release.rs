use super::*;

#[derive(Subcommand)]
pub(super) enum ReleaseCommand {
    /// Release notes: the pull requests merged into the default branch since the last
    /// release, each with its author and the issues it closed, grouped by the issues' kind
    /// labels (feature, enhancement, bug, documentation, task; else Other). Read with the
    /// profile's GitHub account.
    #[command(after_help = "\
examples:
  proofkin release notes --profile boss                       the tracked repository, since its latest release
  proofkin release notes --repo acme/shop --since v1.2.0 --profile boss
  proofkin release notes --json --profile boss > notes.json")]
    Notes {
        /// owner/repo (or its URL); default: the repository the profile's tracker uses.
        #[arg(long)]
        repo: Option<String>,
        /// The last release's tag; default: the repository's latest published release.
        #[arg(long, value_name = "TAG")]
        since: Option<String>,
        /// Print JSON instead of Markdown.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Publishes a release after its version bump merged: refuses when the tag exists, the
    /// default branch's CI isn't green on the commit, or the commit has the UX check
    /// (.github/workflows/ux.yml) and its latest run there is missing or didn't pass; else
    /// tags that commit (an
    /// annotated tag made through GitHub's API with the profile's GitHub account), waits for
    /// the workflows the tag starts, checks every asset against the release's SHA256SUMS
    /// when it has one, and sets the release's title ("<Repository name> vX.Y.Z"), notes
    /// and Latest.
    #[command(after_help = "\
examples:
  proofkin release publish v0.52.0 --notes notes.md --profile boss    the tracked repository's default branch head
  proofkin release publish v1.3.0 --notes notes.md --repo acme/shop --sha 1a2b3c4 --profile boss")]
    Publish {
        /// The version, which is the tag: vX.Y.Z.
        version: String,
        /// The release's notes (Markdown); - reads them from standard input.
        #[arg(long, value_name = "FILE")]
        notes: PathBuf,
        /// owner/repo (or its URL); default: the repository the profile's tracker uses.
        #[arg(long)]
        repo: Option<String>,
        /// The commit to tag, on the default branch; default: the default branch's head
        /// (the bump's merge commit).
        #[arg(long)]
        sha: Option<String>,
        /// Minutes the workflows the tag starts may take.
        #[arg(long, value_name = "MINUTES", default_value_t = 90)]
        wait: u64,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

pub(super) async fn run_release(command: ReleaseCommand) -> Result<()> {
    match command {
        ReleaseCommand::Notes {
            repo,
            since,
            json,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let notes =
                proofkin::release_notes::for_profile(&profile, repo.as_deref(), since.as_deref())
                    .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&notes)?);
            } else {
                print!("{}", notes.markdown());
            }
        }
        ReleaseCommand::Publish {
            version,
            notes,
            repo,
            sha,
            wait,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let request = proofkin::release_publish::Publish {
                version,
                notes: read_input(&notes)?,
                sha,
                wait: std::time::Duration::from_secs(wait.saturating_mul(60)),
                poll: proofkin::release_publish::POLL,
            };
            let published = proofkin::release_publish::for_profile(
                &profile,
                repo.as_deref(),
                &request,
                &mut |line| eprintln!("{line}"),
            )
            .await?;
            println!(
                "published {} ({} at commit {}): {}",
                published.title, published.repo, published.commit, published.url
            );
        }
    }
    Ok(())
}
