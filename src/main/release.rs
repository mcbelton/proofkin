use super::*;
use proofkin::release_publish::Role;
use proofkin::repo_lessons::release_auto::{Change, Shown, Trigger, check_pause, status};
use proofkin::repo_lessons::{By, ReleaseAnswer, pause_release, resume_release};

#[derive(Clone, Copy, ValueEnum)]
pub(super) enum AutoSetting {
    On,
    Off,
    Show,
}

#[derive(ClapArgs)]
pub(super) struct AutoArgs {
    /// Show settings by default. Changing only a trigger or workflows keeps the switch as is.
    #[arg(value_enum)]
    setting: Option<AutoSetting>,
    /// The linked repository: its folder name or owner/name.
    #[arg(long)]
    repo: String,
    /// Start after N merged items (at least one).
    #[arg(long, group = "trigger", value_name = "N")]
    after: Option<std::num::NonZeroU32>,
    /// Start after a set is complete (the default).
    #[arg(long, group = "trigger")]
    after_set: bool,
    /// Start as soon as a P0 or P1 item merges.
    #[arg(long, group = "trigger")]
    urgent: bool,
    /// Start on a plan schedule in the boss's local time, e.g. "weekdays 08:30".
    #[arg(long, group = "trigger", value_name = "WHEN")]
    schedule: Option<String>,
    /// Replace the workflows a release waits for, by name or file name: each has to pass on
    /// the bump's merge commit itself. Repeat for each.
    #[arg(long, value_name = "NAME")]
    workflow: Vec<String>,
    /// Follow the default branch's required workflows again (the default).
    #[arg(long, conflicts_with = "workflow")]
    branch_protection: bool,
    /// With on: let the boss release a protected repository. Needs the admin or maintain role
    /// there and a confirmation typed at a terminal, which no option skips.
    #[arg(long)]
    allow_protected: bool,
    /// Print settings as JSON.
    #[arg(long)]
    json: bool,
    #[command(flatten)]
    profile: ProfileArg,
}

/// Whose prepared notes: a linked repository's, for one version.
#[derive(ClapArgs)]
pub(super) struct PreparedArgs {
    /// The linked repository: its folder name or owner/name.
    #[arg(long)]
    repo: String,
    /// The version they are for: vX.Y.Z.
    #[arg(long, value_name = "VERSION")]
    version: String,
    #[command(flatten)]
    profile: ProfileArg,
}

#[derive(Subcommand)]
pub(super) enum NotesCommand {
    /// Keep a file's text as the notes of a version, in place of any kept before. Only this
    /// boss's owner can, at this machine.
    Set {
        #[command(flatten)]
        of: PreparedArgs,
        /// The notes: a UTF-8 text file, read once.
        #[arg(long, value_name = "FILE")]
        file: PathBuf,
    },
    /// Print the notes kept for a version.
    Show(PreparedArgs),
    /// Remove the notes kept for a version. Only this boss's owner can, at this machine.
    Clear(PreparedArgs),
}

#[derive(Subcommand)]
pub(super) enum ReleaseCommand {
    /// Show or change a linked repository's automatic release settings (off by default).
    #[command(after_help = "\
examples:
  proofkin release auto --repo shop --profile boss
  proofkin release auto on --after 5 --workflow ci --workflow ux --repo acme/shop --profile boss
  proofkin release auto on --repo OWNER/REPO --allow-protected --profile boss
  proofkin release auto off --repo shop --profile boss")]
    Auto(AutoArgs),
    /// Pause a linked repository's automatic release, at any stage before its tag. The boss
    /// does nothing more for it until you resume it.
    #[command(after_help = "\
examples:
  proofkin release pause --repo acme/shop --profile boss")]
    Pause {
        /// The linked repository: its folder name or owner/name.
        #[arg(long)]
        repo: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Resume a paused automatic release. If it is paused while something is being fixed, this
    /// says what isn't fixed yet and asks first; the failed check must then run again.
    #[command(after_help = "\
examples:
  proofkin release resume --repo acme/shop --profile boss
  proofkin release resume --repo acme/shop --yes --profile boss")]
    Resume {
        /// The linked repository: its folder name or owner/name.
        #[arg(long)]
        repo: String,
        /// Don't ask: go on without a fix that isn't in yet.
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Release notes: the pull requests merged into the default branch since the last
    /// release, each with its author and the issues it closed, grouped by the issues' kind
    /// labels (feature, enhancement, bug, documentation, task; else Other). Read with the
    /// profile's GitHub account. set, show and clear are for the notes you prepare for a
    /// version: its automatic release publishes them as written, then the merged pull requests
    /// they don't name.
    #[command(args_conflicts_with_subcommands = true, subcommand_negates_reqs = true)]
    #[command(after_help = "\
examples:
  proofkin release notes --profile boss                       the tracked repository, since its latest release
  proofkin release notes --repo acme/shop --since v1.2.0 --profile boss
  proofkin release notes --json --profile boss > notes.json
  proofkin release notes set --repo acme/shop --version v1.2.4 --file notes.md --profile boss
  proofkin release notes show --repo acme/shop --version v1.2.4 --profile boss
  proofkin release notes clear --repo acme/shop --version v1.2.4 --profile boss")]
    Notes {
        #[command(subcommand)]
        prepared: Option<NotesCommand>,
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
        profile: Option<ProfileArg>,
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
        ReleaseCommand::Auto(args) => auto(args).await?,
        ReleaseCommand::Pause { repo, profile } => {
            let profile = Profile::open(&profile.name)?;
            let repo = repo::linked_repo(&profile, &repo)?;
            check_pause(&profile, &repo, "pause")?;
            match pause_release(&profile, &repo, &owner(&profile)?, FROM)? {
                ReleaseAnswer::Done(said) => println!("{said}"),
                ReleaseAnswer::Refused(why) => bail!("nothing changed: {why}"),
                ReleaseAnswer::Confirm(confirm) => bail!("nothing changed: {}", confirm.text),
            }
        }
        ReleaseCommand::Resume { repo, yes, profile } => {
            let profile = Profile::open(&profile.name)?;
            let repo = repo::linked_repo(&profile, &repo)?;
            check_pause(&profile, &repo, "resume")?;
            resume(&profile, &repo, yes)?;
        }
        ReleaseCommand::Notes {
            prepared: Some(command),
            ..
        } => prepared_notes(command)?,
        ReleaseCommand::Notes {
            prepared: None,
            repo,
            since,
            json,
            profile,
        } => {
            let profile = profile.context("name the profile with --profile")?;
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

const FROM: &str = "the command line";

fn owner(profile: &Profile) -> Result<By> {
    Ok(By {
        name: profile.name.clone(),
        id: profile.identity()?.public().to_string(),
    })
}

fn resume(profile: &Profile, repo: &proofkin::github::Repo, yes: bool) -> Result<()> {
    let by = owner(profile)?;
    let mut token: Option<String> = None;
    // Asks again if what isn't fixed changed after the question.
    loop {
        match resume_release(profile, repo, &by, FROM, token.as_deref())? {
            ReleaseAnswer::Done(said) => {
                println!("{said}");
                return Ok(());
            }
            ReleaseAnswer::Refused(why) => bail!("nothing changed: {why}"),
            ReleaseAnswer::Confirm(confirm) => {
                println!("{}", confirm.text);
                if !yes && !std::io::stdin().is_terminal() {
                    bail!(
                        "nothing changed: there is no terminal to ask on; run the same command \
                         with --yes to confirm"
                    );
                }
                if !confirmed(yes, "Resume it without the fix?")? {
                    bail!("nothing changed: the release stays paused");
                }
                token = Some(confirm.token);
            }
        }
    }
}

fn prepared_notes(command: NotesCommand) -> Result<()> {
    use proofkin::release_notes;

    let (NotesCommand::Set { of, .. } | NotesCommand::Show(of) | NotesCommand::Clear(of)) =
        &command;
    let profile = Profile::open(&of.profile.name)?;
    let repo = repo::linked_repo(&profile, &of.repo)?;
    let tag = release_notes::version_tag(&of.version)?;
    let none = || format!("no notes are kept for {tag} of {}", repo.slug);
    match &command {
        NotesCommand::Set { file, .. } => {
            let replaced = release_notes::set(&profile, &repo, &tag, file)?;
            let did = if replaced { "replaced" } else { "kept" };
            println!(
                "{did} the notes for {tag} of {}: its automatic release publishes them, then \
                 the merged pull requests they don't name",
                repo.slug
            );
        }
        NotesCommand::Show(_) => {
            let notes = release_notes::kept(&profile.dir, &repo, &tag)?;
            print!("{}", notes.with_context(none)?);
        }
        NotesCommand::Clear(_) => {
            if !release_notes::clear(&profile, &repo, &tag)? {
                bail!(none());
            }
            println!("removed the notes kept for {tag} of {}", repo.slug);
        }
    }
    Ok(())
}

/// Asks before the boss may release a protected repository, on standard error so `--json`'s
/// output stays JSON.
fn confirm_protected(
    repo: &str,
    terminal: bool,
    input: &mut impl std::io::BufRead,
    out: &mut impl std::io::Write,
) -> Result<()> {
    if !terminal {
        bail!(
            "nothing was changed: {repo} is protected, and there is no terminal to confirm on. \
             Run this command yourself in a terminal"
        );
    }
    write!(
        out,
        "{repo} is protected. If you allow its releases, this boss will tag, publish and deploy \
         {repo} by itself.\nType {repo} to confirm: "
    )?;
    out.flush()?;
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    if !answer.trim().eq_ignore_ascii_case(repo) {
        bail!("nothing was changed: you didn't type {repo}");
    }
    Ok(())
}

/// The role `read` answers, once `confirm` took it and `read` still answers the same: the
/// account may lose it, or the repository its name, while the owner types.
async fn confirm_role(
    read: impl AsyncFn() -> Result<Option<Role>>,
    confirm: impl FnOnce(&Role) -> Result<()>,
) -> Result<Option<Role>> {
    let Some(role) = read().await? else {
        return Ok(None);
    };
    confirm(&role)?;
    let now = read()
        .await
        .context("nothing was changed: GitHub was asked again after you confirmed")?;
    if now.as_ref() != Some(&role) {
        bail!(
            "nothing was changed: what GitHub says of {} changed while you confirmed. Run this \
             command again",
            role.repo
        );
    }
    Ok(now)
}

async fn auto(args: AutoArgs) -> Result<()> {
    let change = Change {
        enabled: match args.setting {
            Some(AutoSetting::On) => Some(true),
            Some(AutoSetting::Off) => Some(false),
            _ => None,
        },
        trigger: if args.after_set {
            Some(Trigger::AfterSet)
        } else if args.urgent {
            Some(Trigger::Urgent)
        } else if let Some(n) = args.after {
            Some(Trigger::After(n))
        } else {
            args.schedule.map(Trigger::Schedule)
        },
        workflows: (args.branch_protection || !args.workflow.is_empty()).then_some(args.workflow),
        allow_protected: args.allow_protected.then_some(true),
    };
    let profile = Profile::open(&args.profile.name)?;
    let repo = repo::linked_repo(&profile, &args.repo)?;
    if change != Change::default() {
        if matches!(args.setting, Some(AutoSetting::Show)) {
            bail!("show cannot change the settings");
        }
        let by = owner(&profile)?;
        let typed = |role: &Role| {
            let stdin = std::io::stdin();
            let terminal = stdin.is_terminal() && std::io::stderr().is_terminal();
            confirm_protected(
                &role.repo,
                terminal,
                &mut stdin.lock(),
                &mut std::io::stderr(),
            )
        };
        let role = confirm_role(async || change.role(&profile, &repo).await, typed).await?;
        change.save_with(role.as_ref(), &profile, &repo, &by, FROM)?;
    }
    let shown = Shown::read(&profile, &repo)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&shown)?);
    } else {
        let settings = shown.settings;
        let state = if settings.enabled { "on" } else { "off" };
        let trigger = match settings.trigger {
            Trigger::After(n) => format!("after {n} merged items"),
            Trigger::AfterSet => "after a set".into(),
            Trigger::Urgent => "as soon as a P0 or P1 item merges".into(),
            Trigger::Schedule(when) => format!("{when} (local time)"),
        };
        let workflows = if settings.workflows.is_empty() {
            "required by branch protection".into()
        } else {
            settings.workflows.join(", ")
        };
        println!("automatic releases of {}: {state}", repo.slug);
        println!("  start: {trigger}");
        println!("  default branch workflows: {workflows}");
        if let Some(release) = status(&profile, &repo)? {
            println!("  release: {release}");
        }
        if let (Some(by), Some(at)) = (shown.protected_by, shown.protected_at) {
            let at = std::time::UNIX_EPOCH + std::time::Duration::from_millis(at);
            let at = chrono::DateTime::<chrono::Local>::from(at).format("%Y-%m-%d %H:%M");
            println!("  protected: releases allowed by {by} on {at}");
        } else if shown.protected {
            println!("  protected: releases refused (on --allow-protected allows them)");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_protected_release_is_confirmed_only_by_its_name_typed_at_a_terminal() {
        let asked = |terminal: bool, typed: &str| {
            let (mut input, mut out) = (typed.as_bytes(), Vec::new());
            let answer = confirm_protected("acme/shop", terminal, &mut input, &mut out);
            (
                answer.map_err(|e| e.to_string()),
                String::from_utf8(out).unwrap(),
            )
        };
        let (confirmed, question) = asked(true, " Acme/Shop\n");
        assert_eq!(confirmed, Ok(()));
        assert!(
            question.contains("will tag, publish and deploy acme/shop by itself"),
            "{question}"
        );
        for typed in ["", "\n", "y\n", "yes\n", "acme/other\n"] {
            let refused = asked(true, typed).0.unwrap_err();
            assert!(refused.contains("nothing was changed"), "{refused}");
        }
        let (refused, question) = asked(false, "acme/shop\n");
        assert!(refused.unwrap_err().contains("no terminal"));
        assert_eq!(question, "");
    }

    #[tokio::test]
    async fn a_role_that_changed_while_its_owner_confirmed_allows_nothing() {
        use std::cell::Cell;

        let role = |id: u64, repo: &str| Role {
            id,
            repo: repo.into(),
            allowed: true,
        };
        let first = role(42, "acme/shop");
        for (after, kept) in [
            (Ok(first.clone()), true),
            (Ok(role(43, "acme/shop")), false),
            (Ok(role(42, "acme/renamed")), false),
            (Err("the account has no such role"), false),
        ] {
            let confirmed = Cell::new(false);
            let read = async || {
                if !confirmed.get() {
                    return Ok(Some(first.clone()));
                }
                after.clone().map(Some).map_err(anyhow::Error::msg)
            };
            let answer = confirm_role(read, |asked| {
                assert_eq!(asked, &first);
                confirmed.set(true);
                Ok(())
            });
            match answer.await {
                Ok(role) => assert!(kept && role.as_ref() == Some(&first)),
                Err(error) => {
                    assert!(!kept && error.to_string().contains("nothing was changed"))
                }
            }
        }
        let refused = confirm_role(async || Ok(Some(first.clone())), |_| bail!("not typed")).await;
        assert_eq!(refused.unwrap_err().to_string(), "not typed");
    }
}
