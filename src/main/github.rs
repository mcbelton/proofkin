use super::*;

#[derive(Subcommand)]
pub(super) enum GithubCommand {
    /// Use a GitHub CLI account (see `gh auth status`) for this profile's repositories,
    /// or sign in another one in the browser with --new.
    Login {
        #[arg(long, required_unless_present = "new", conflicts_with = "new")]
        gh_user: Option<String>,
        /// Sign in another account with the GitHub CLI's device flow and use it; gh's
        /// active account is switched back afterwards.
        #[arg(long)]
        new: bool,
        /// With --new: scopes for the new account's token besides gh's own.
        #[arg(
            long = "scope",
            value_delimiter = ',',
            default_value = "project,workflow"
        )]
        scopes: Vec<String>,
        #[arg(long, default_value = DEFAULT_GITHUB_HOST)]
        host: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Give the profile's GitHub account more scopes, e.g. `project` for the tracker's
    /// board: gh is switched to it for the refresh and back afterwards.
    Grant {
        #[arg(value_delimiter = ',', required = true)]
        scopes: Vec<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Show the profile's GitHub account and the GitHub CLI accounts on this machine.
    Status {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Mark a GitHub account as a work account, or with --off unmark it; without a login, list
    /// the accounts marked. A repository reached with a work account (connected to it, or
    /// connected to none and reached with the profile's own account) is a work repository, as
    /// those on GitHub Enterprise hosts and Azure Repos are: its folders stay on
    /// company-managed machines, never on a personal one or one not known to be managed
    /// (proofkin agent device). A digital worker uses its owner's.
    #[command(after_help = "\
examples:
  proofkin github work --profile alice
  proofkin github work alice-contoso --profile alice
  proofkin github work alice-contoso --off --profile alice
  proofkin github work alice --host github.com --profile alice")]
    Work {
        /// The account's GitHub login.
        login: Option<String>,
        /// Its GitHub host (default: the profile's GitHub host, else github.com).
        #[arg(long, requires = "login")]
        host: Option<String>,
        /// Unmark it: it isn't a work account.
        #[arg(long, requires = "login")]
        off: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Show the SSH signing key this profile's agent proves its GitHub account to peers with
    /// (made on first use), to register to the account as a signing key; --add registers it.
    #[command(after_help = "\
examples:
  proofkin github signing-key --profile alice
  proofkin github signing-key --add --profile alice
--add needs the admin:ssh_signing_key scope (proofkin github grant admin:ssh_signing_key).
No token goes to peers: they check the signature against the signing keys GitHub lists for
the account.")]
    SigningKey {
        /// Register the key to the profile's GitHub account.
        #[arg(long)]
        add: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Ask Copilot to review pull requests this profile's plans open, on any of its owner's
    /// peers (default: off).
    CopilotReview {
        #[arg(value_parser = ["on", "off"])]
        setting: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    Logout {
        #[command(flatten)]
        profile: ProfileArg,
    },
}

/// Signs `profile` in to GitHub with GitHub CLI account `user@host`; returns the
/// verified login.
fn github_login(profile: &mut Profile, user: &str, host: &str) -> Result<String> {
    profile.github_login(user, host)
}

/// Runs a GitHub CLI device flow in the terminal: shows the code, waits for the user to
/// enter it on GitHub (Ctrl-C cancels), and returns how it ended.
async fn device_flow(
    kind: proofkin::gh_auth::Kind,
    host: &str,
    what: &str,
) -> Result<proofkin::gh_auth::Flow> {
    use proofkin::gh_auth::{Flows, GhCli};
    let flows = Flows::new(std::sync::Arc::new(GhCli::new()));
    let flow = flows.start(kind, host, |_| {}).await?;
    println!("Enter the code {} at {} to {what}.", flow.code, flow.url);
    if let (Some(before), Some(login)) = (&flow.active_before, &flow.login)
        && !before.eq_ignore_ascii_case(login)
    {
        println!(
            "The GitHub CLI's active account is {login} until you finish, then {before} again."
        );
    }
    println!("Waiting (Ctrl-C cancels)...");
    let ended = tokio::select! {
        ended = flows.ended() => ended,
        _ = tokio::signal::ctrl_c() => {
            flows.cancel();
            flows.ended().await
        }
    };
    let ended = ended.context("the sign-in ended without a result")?;
    if let Some(note) = &ended.note {
        eprintln!("{note}");
    }
    Ok(ended)
}

pub(super) async fn run_github(command: GithubCommand) -> Result<()> {
    use proofkin::gh_auth::{Kind, State, check_scopes};
    match command {
        GithubCommand::Login {
            gh_user: Some(gh_user),
            host,
            profile,
            ..
        } => {
            let mut profile = Profile::open(&profile.name)?;
            let login = github_login(&mut profile, &gh_user, &host)?;
            println!(
                "profile '{}': GitHub repositories as {login}@{host}",
                profile.name
            );
        }
        GithubCommand::Login {
            scopes,
            host,
            profile,
            ..
        } => {
            let mut profile = Profile::open(&profile.name)?;
            if profile.config.owner.is_some() {
                bail!("digital workers use their owner's GitHub account");
            }
            // `--scope ""`: only the GitHub CLI's own scopes.
            let scopes: Vec<String> = scopes.into_iter().filter(|s| !s.is_empty()).collect();
            check_scopes(&scopes)?;
            let ended = device_flow(Kind::SignIn { scopes }, &host, "sign in to GitHub").await?;
            match ended.state {
                State::Done { login } => {
                    let login = github_login(&mut profile, &login, &host)?;
                    println!(
                        "profile '{}': GitHub repositories as {login}@{host}",
                        profile.name
                    );
                }
                State::Failed { reason } => bail!("the sign-in failed: {reason}"),
                State::Cancelled | State::Waiting => bail!("the sign-in was cancelled"),
            }
        }
        GithubCommand::Grant { scopes, profile } => {
            let profile = Profile::open(&profile.name)?;
            if profile.config.owner.is_some() {
                bail!(
                    "a digital worker uses its owner's GitHub account: grant the scope to the owner's profile"
                );
            }
            let Some(proofkin::profile::GithubAuth::Gh { user, host }) =
                profile.config.github.clone()
            else {
                bail!(
                    "profile '{}' isn't signed in to GitHub; run: proofkin github login --gh-user <login> --profile {}",
                    profile.name,
                    profile.name
                );
            };
            check_scopes(&scopes)?;
            let what = format!("approve the {} scope for {user}", scopes.join(", "));
            let ended = device_flow(
                Kind::Grant {
                    login: user,
                    scopes: scopes.clone(),
                },
                &host,
                &what,
            )
            .await?;
            match ended.state {
                State::Done { login } => {
                    println!("{login}'s token now has the {} scope", scopes.join(", "))
                }
                State::Failed { reason } => bail!("the grant failed: {reason}"),
                State::Cancelled | State::Waiting => bail!("the grant was cancelled"),
            }
        }
        GithubCommand::Status { profile } => {
            let profile = Profile::open(&profile.name)?;
            let account = match profile.github() {
                Ok(account) => account.with_token().await,
                Err(e) => Err(e),
            };
            match account {
                Ok(c) => println!(
                    "profile '{}': GitHub as {}@{}",
                    profile.name, c.user, c.host
                ),
                Err(e) => println!("{e:#}"),
            }
            let work = profile.work_accounts()?;
            println!("GitHub CLI accounts on this machine:");
            for a in proofkin::github::gh_accounts() {
                println!(
                    "  {}@{}{}{} (scopes: {})",
                    a.login,
                    a.host,
                    if a.active { ", active" } else { "" },
                    if work.iter().any(|w| w.is(&a.host, &a.login)) {
                        ", work account"
                    } else {
                        ""
                    },
                    a.scopes.join(", ")
                );
            }
        }
        GithubCommand::Work {
            login,
            host,
            off,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let name = &profile.name;
            let Some(login) = login else {
                let work = profile.work_accounts()?;
                if work.is_empty() {
                    println!(
                        "profile '{name}': no GitHub account is marked as a work account; \
                         repositories on GitHub Enterprise hosts and Azure Repos are work \
                         repositories all the same"
                    );
                } else {
                    let work: Vec<String> = work.iter().map(ToString::to_string).collect();
                    println!("profile '{name}': work accounts: {}", work.join(", "));
                }
                return Ok(());
            };
            let host = host
                .or_else(|| profile.github_host())
                .unwrap_or_else(|| DEFAULT_GITHUB_HOST.to_owned());
            let account = proofkin::repo_account::WorkAccount::new(&host, &login)?;
            let changed = profile.mark_work_account(&account, !off)?;
            let said = match (off, changed) {
                (false, true) => format!(
                    "{account} is a work account: the repositories reached with it stay on \
                     company-managed machines"
                ),
                (false, false) => format!("{account} was a work account already"),
                (true, true) => format!("{account} isn't a work account"),
                (true, false) => format!("{account} wasn't a work account"),
            };
            println!("profile '{name}': {said}");
        }
        GithubCommand::CopilotReview { setting, profile } => {
            let profile = Profile::open(&profile.name)?;
            profile.set_copilot_review(setting == "on")?;
            println!(
                "profile '{}': automatic Copilot pull request review is {setting}",
                profile.name
            );
        }
        GithubCommand::SigningKey { add, profile } => {
            use proofkin::account_proof::{Registered, register_signing_key, sshsig};
            let profile = Profile::open(&profile.name)?;
            if profile.config.owner.is_some() {
                bail!(
                    "a digital worker proves its owner's GitHub account: run this with the owner's profile"
                );
            }
            let Some(proofkin::profile::GithubAuth::Gh { user, host }) =
                profile.config.github.clone()
            else {
                bail!(
                    "profile '{}' isn't signed in to GitHub; run: proofkin github login --gh-user <login> --profile {}",
                    profile.name,
                    profile.name
                );
            };
            let key = profile.account_signing_key()?;
            let title = format!("proofkin {}", profile.name);
            println!("{}", sshsig::public_key_line(&key, &title));
            if add {
                match register_signing_key(&profile, &key, &title).await? {
                    Registered::Added => println!(
                        "Registered to {user}@{host} as a signing key: peers can check that this profile's agent signs in as {user}."
                    ),
                    Registered::Already => {
                        println!(
                            "GitHub already has this key; peers check it against {user}@{host}."
                        )
                    }
                }
            } else {
                println!(
                    "Register it to {user}@{host} as a signing key (key type: Signing Key) at https://{host}/settings/ssh/new, or run this again with --add. Peers then check that this profile's agent signs in as {user}."
                );
            }
        }
        GithubCommand::Logout { profile } => {
            let mut profile = Profile::open(&profile.name)?;
            profile.config.github = None;
            profile.save()?;
        }
    }
    Ok(())
}
