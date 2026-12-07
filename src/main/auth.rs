use super::*;

#[derive(Subcommand)]
pub(super) enum AuthCommand {
    /// Sign a profile in to a provider.
    #[command(after_help = "\
examples:
  proofkin auth login copilot --profile worker1 --gh-user alice
  proofkin auth login copilot --profile worker2 --gh-user bob --host mycorp.ghe.com
  proofkin auth login copilot --profile worker3 --token        (prompts for a GitHub token)
  proofkin auth login claude  --profile worker1                 (browser sign-in)
  proofkin auth login claude  --profile worker2 --api-key
  proofkin auth login codex   --profile worker1                 (browser sign-in)
  proofkin auth login codex   --profile worker2 --api-key
  proofkin auth login workiq  --profile worker1 --tenant contoso.com --client-id <app-id> [--device-code]
  proofkin auth login workiq  --profile worker1 --cli [--account <email>] [--cli-path <path>]   (Microsoft's Work IQ CLI)
Secrets are read from a hidden prompt, or from stdin when piped.")]
    Login {
        #[arg(value_enum)]
        target: AuthTarget,
        #[command(flatten)]
        profile: ProfileArg,
        /// Work IQ: the Entra tenant (id or domain).
        #[arg(long)]
        tenant: Option<String>,
        /// Work IQ: the application (client) id registered for Proofkin.
        #[arg(long)]
        client_id: Option<String>,
        /// Work IQ: sign in with a device code instead of the browser.
        #[arg(long)]
        device_code: bool,
        /// Work IQ: use Microsoft's Work IQ CLI, which signs in by itself (and picks the
        /// tenant from its account).
        #[arg(long, conflicts_with_all = ["client_id", "device_code", "tenant"])]
        cli: bool,
        /// Work IQ CLI: the account it signs in with (the email of an account the CLI has
        /// signed in; default: the CLI's own default account).
        #[arg(long, requires = "cli")]
        account: Option<String>,
        /// Work IQ CLI: where it is, when it isn't on the PATH or in npm's global folder.
        #[arg(long, requires = "cli")]
        cli_path: Option<PathBuf>,
        /// Copilot: use this GitHub CLI account's token (add accounts with `gh auth login`).
        #[arg(long, conflicts_with_all = ["token", "api_key"])]
        gh_user: Option<String>,
        /// Copilot: GitHub host of the account.
        #[arg(long, default_value = DEFAULT_GITHUB_HOST)]
        host: String,
        /// Copilot: a GitHub token. Claude: an OAuth token from `claude setup-token`.
        #[arg(long, conflicts_with = "api_key")]
        token: bool,
        /// Claude: Anthropic API key. Codex: OpenAI API key.
        #[arg(long)]
        api_key: bool,
        #[command(flatten)]
        bridge: BridgeArg,
    },
    /// Show which account each provider uses, for one profile or all profiles.
    Status {
        /// Profile to show (default: all profiles).
        #[arg(long)]
        profile: Option<String>,
        #[command(flatten)]
        bridge: BridgeArg,
    },
    /// Sign a profile out of a provider (or Work IQ) and delete its stored credentials.
    Logout {
        #[arg(value_enum)]
        target: AuthTarget,
        #[command(flatten)]
        profile: ProfileArg,
        #[command(flatten)]
        bridge: BridgeArg,
    },
}

/// What `proofkin auth logout` signs out of: a provider, or the Work IQ account (which is
/// not an LLM provider).
#[derive(Clone, Copy, ValueEnum)]
pub(super) enum AuthTarget {
    Copilot,
    Claude,
    Codex,
    Workiq,
}

impl AuthTarget {
    fn provider(self) -> Option<Provider> {
        match self {
            AuthTarget::Copilot => Some(Provider::Copilot),
            AuthTarget::Claude => Some(Provider::Claude),
            AuthTarget::Codex => Some(Provider::Codex),
            AuthTarget::Workiq => None,
        }
    }
}

pub(super) async fn run_auth(command: AuthCommand) -> Result<()> {
    match command {
        AuthCommand::Login {
            target,
            tenant,
            client_id,
            device_code,
            cli,
            account,
            cli_path,
            profile,
            gh_user,
            host,
            token,
            api_key,
            bridge,
        } => {
            let Some(provider) = target.provider() else {
                if cli {
                    let mut profile = Profile::open(&profile.name)?;
                    profile.check_can_sign_in()?;
                    let mut login = proofkin::workiq::login::CliLogin::new(account.as_deref());
                    if let Some(path) = cli_path {
                        login = login.with_cli_path(path);
                    }
                    let who = login.run(&mut profile).await?;
                    let at = match profile.config.workiq.as_ref().map(|a| &a.connection) {
                        Some(proofkin::profile::WorkIqConnection::Cli {
                            program: Some(program),
                            ..
                        }) => format!(" ({})", program.display()),
                        _ => String::new(),
                    };
                    println!(
                        "profile '{}': Work IQ signed in through the Work IQ CLI{at} as {who}",
                        profile.name
                    );
                    return Ok(());
                }
                let (Some(tenant), Some(client_id)) = (tenant, client_id) else {
                    bail!(
                        "Work IQ sign-in needs --tenant <id-or-domain> and --client-id <app-id>, \
                         or --cli"
                    );
                };
                let mut profile = Profile::open(&profile.name)?;
                profile.check_can_sign_in()?;
                let flow = if device_code {
                    proofkin::workiq::login::Flow::DeviceCode
                } else {
                    proofkin::workiq::login::Flow::Browser
                };
                let endpoints = proofkin::workiq::Endpoints::configured()?;
                let who = proofkin::workiq::login::Login::new(&tenant, &client_id)
                    .with_authority(&endpoints.authority)
                    .with_mcp_url(&endpoints.mcp_url)
                    .run(&mut profile, flow)
                    .await?;
                println!("profile '{}': Work IQ signed in as {who}", profile.name);
                return Ok(());
            };
            let method = match (gh_user, token, api_key) {
                (Some(user), _, _) => LoginMethod::GhUser { user, host },
                (None, true, _) => LoginMethod::Token { host },
                (None, false, true) => LoginMethod::ApiKey,
                (None, false, false) => LoginMethod::Browser,
            };
            let mut profile = Profile::open(&profile.name)?;
            profile.check_can_sign_in()?;
            let account = ProviderTools::new(&bridge.path())
                .login(&mut profile, provider, method)
                .await?;
            println!(
                "profile '{}': {provider} signed in as {account}",
                profile.name
            );
        }
        AuthCommand::Logout {
            target,
            profile,
            bridge,
        } => {
            let mut profile = Profile::open(&profile.name)?;
            profile.check_can_sign_in()?;
            match target.provider() {
                Some(provider) => {
                    ProviderTools::new(&bridge.path()).logout(&mut profile, provider)?;
                    println!("profile '{}': {provider} signed out", profile.name);
                }
                None => {
                    proofkin::workiq::account::logout(&mut profile)?;
                    println!("profile '{}': Work IQ signed out", profile.name);
                }
            }
        }
        AuthCommand::Status { profile, bridge } => {
            let names = match profile {
                Some(name) => vec![name],
                None => Profile::list()?,
            };
            if names.is_empty() {
                println!(
                    "no profiles yet; create one with: proofkin auth login copilot --profile <name> --gh-user <login>"
                );
            }
            let tools = ProviderTools::new(&bridge.path());
            for name in names {
                let profile = Profile::open(&name)?;
                println!("profile '{name}' ({})", profile.dir.display());
                if let Some(owner) = &profile.config.owner {
                    println!(
                        "  digital worker of '{owner}': runs on its accounts (see profile '{owner}'){}",
                        profile
                            .config
                            .role
                            .as_deref()
                            .map(|r| format!("; role: {r}"))
                            .unwrap_or_default()
                    );
                    println!(
                        "  workiq   {}",
                        proofkin::workiq::account::describe(&profile)
                    );
                    continue;
                }
                for provider in [Provider::Copilot, Provider::Claude, Provider::Codex] {
                    let state = if profile.is_configured(provider) {
                        match tools.check(&profile, provider).await {
                            Ok(account) => format!("signed in: {account}"),
                            Err(e) => format!("ERROR: {e:#}"),
                        }
                    } else {
                        format!("not signed in  ({})", profile.login_hint(provider))
                    };
                    println!("  {provider:<8} {state}");
                }
                println!(
                    "  workiq   {}",
                    proofkin::workiq::account::describe(&profile)
                );
            }
        }
    }
    Ok(())
}
