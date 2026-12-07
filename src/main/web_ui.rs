use super::*;

#[derive(Subcommand)]
pub(super) enum UiCommand {
    /// Host names the web UI also answers besides 127.0.0.1 and localhost: exact names
    /// (no wildcards, IP addresses or ranges), saved with the profile.
    #[command(subcommand)]
    Hosts(UiHostsCommand),
    /// Set or show the client ID of the GitHub OAuth app (Device Flow enabled, no secret) that
    /// tabs at those hosts sign in with.
    #[command(after_help = "\
Register the app once at https://github.com/settings/applications/new: any name, homepage
and callback URL (such as http://127.0.0.1/), check Enable Device Flow, and copy its
Client ID. It needs no client secret, and the sign-in asks for no scopes: it only reads
which account signed in.
examples:
  proofkin ui github-app Ov23liAbCdEf12345678 --profile boss
  proofkin ui github-app --profile boss            (shows it)
  proofkin ui github-app --clear --profile boss")]
    GithubApp {
        /// The app's Client ID, such as Ov23liAbCdEf12345678.
        client_id: Option<String>,
        /// Forget the client ID: then nothing opens the web UI at hosts that need a GitHub
        /// sign-in.
        #[arg(long, conflicts_with = "client_id")]
        clear: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// The GitHub accounts that may sign in at those hosts: the profile's own github.com
    /// account (the one Proofkin uses), and those added here.
    #[command(subcommand)]
    GithubUsers(UiGithubUsersCommand),
    /// Check that the web UI on this computer's PORT answers, as a container's health check
    /// does: exits 0 when it does, 1 when it doesn't. It sends no token.
    Health {
        /// The web UI's port (the agent's --ui-port), such as 7420.
        #[arg(long)]
        port: u16,
    },
    /// Remote access through a private Microsoft Dev Tunnel the running agent sets up, hosts,
    /// checks, replaces and removes, as the Remote access card in Settings does.
    #[command(subcommand)]
    Tunnel(UiTunnelCommand),
}

#[derive(Subcommand)]
#[command(after_help = "\
Install the devtunnel CLI and sign in to it once on this computer (Proofkin never signs in for
you): https://aka.ms/devtunnels/cli, then devtunnel user login -g. Start the agent with a fixed
web UI port, such as proofkin --name boss --ui --ui-port 7420. The tunnel needs a GitHub app
for the sign-in at its host (proofkin ui github-app --help).
examples:
  proofkin ui tunnel status --profile boss
  proofkin ui tunnel setup --profile boss
  proofkin ui tunnel start --profile boss
  proofkin ui tunnel replace --yes --profile boss   (when its live stream is wedged)
The manual steps still work: see proofkin ui hosts add --help.")]
pub(super) enum UiTunnelCommand {
    /// Whether the devtunnel CLI is installed and signed in, the tunnel, whether it is hosted,
    /// and its last check.
    Status {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Make a private tunnel whose port forwards the web UI's port with the Host and Origin
    /// headers unchanged, and let the web UI answer at its host with a GitHub sign-in.
    Setup {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Host the tunnel (devtunnel host, restarted after a crash), now and whenever the agent
    /// starts, and check it.
    Start {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Stop hosting the tunnel, also when the agent starts again.
    Stop {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Check the tunnel end to end: the page loads, the API asks for a sign-in, MCP is
    /// refused, and a live stream carries an event.
    Check {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Replace the tunnel with a new private one (when the relay wedged its live stream): adds
    /// the new host, removes the old one, and stops and deletes the old tunnel.
    Replace {
        /// Go ahead: without it, says what would be deleted.
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Stop the tunnel, remove its host and delete it.
    Remove {
        /// Go ahead: without it, says what would be deleted.
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
pub(super) enum UiHostsCommand {
    /// Let the web UI answer requests for HOST too (a running agent within seconds). It
    /// still listens on 127.0.0.1 only, unless started with --ui-listen (in a container,
    /// behind a reverse proxy). A tab there signs in with GitHub as an account the
    /// profile allows (proofkin ui github-users), or with the link alone if added with
    /// --no-github-sign-in.
    #[command(after_help = "\
examples (a private Microsoft Dev Tunnel to an agent started with --ui --ui-port 7420):
  devtunnel user login -g
  devtunnel create boss-ui
  devtunnel port create boss-ui -p 7420 --protocol http --host-header unchanged --origin-header unchanged
  devtunnel host boss-ui
  proofkin ui github-app Ov23liAbCdEf12345678 --profile boss   (once)
  proofkin ui hosts add boss-ui-7420.usw2.devtunnels.ms --profile boss
  open https://boss-ui-7420.usw2.devtunnels.ms/ and sign in with GitHub
The tunnel's port must keep the Host and Origin headers: by default a Dev Tunnel rewrites
them to localhost, and the web UI refuses its tabs (fix an existing port with devtunnel port
update <tunnel> -p 7420 --host-header unchanged --origin-header unchanged).
Keep the tunnel private, so only your Microsoft or GitHub account can open it: never
--allow-anonymous. A GitHub sign-in lasts until its tab closes, 12 hours at most;
proofkin open --sign-out signs out every tab. Remove the host when you're done.
If the page says \"Live updates delayed: refreshing every 10 s\", the tunnel isn't passing the
page's live stream on, and the page reads the state every 10 seconds instead. A tunnel port
can wedge so: in the tab's developer tools (Network), GET https://HOST/api/state answers, but
GET https://HOST/api/events never gets response headers. Make a new tunnel (or port), add its
host with proofkin ui hosts add, then
remove the old one with proofkin ui hosts remove. Each open tab uses about 5 to 7 KB/s of the
tunnel's monthly allowance (5 GB a month per user): close tabs you don't use. The agent ends
each live stream after 10 minutes and the page opens it again, so a tab that's gone stops
using the tunnel within that time.")]
    Add {
        /// The host name, with a port only if requests name one (abc123-7420.usw2.devtunnels.ms).
        host: String,
        /// Tabs at HOST sign in with the agent's link alone (proofkin open --print --host
        /// HOST), as on this computer, instead of with GitHub: only for a tunnel that already
        /// checks who connects. Adding the host again without it brings the sign-in back.
        #[arg(long)]
        no_github_sign_in: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Stop the web UI answering requests for HOST.
    Remove {
        host: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// List the host names the web UI answers besides 127.0.0.1 and localhost, and how a tab
    /// signs in at each.
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
pub(super) enum UiGithubUsersCommand {
    /// Let GitHub account LOGIN sign in too, besides the profile's own (a running agent
    /// within seconds).
    Add {
        /// The account's user name, such as octocat.
        login: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// GitHub account LOGIN may no longer sign in; its tabs are signed out within seconds.
    Remove {
        login: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// List the GitHub accounts that may sign in.
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
}

pub(super) async fn run_ui(command: UiCommand) -> Result<()> {
    match command {
        UiCommand::Hosts(command) => run_ui_hosts(command),
        UiCommand::GithubApp {
            client_id,
            clear,
            profile,
        } => run_ui_github_app(client_id, clear, &profile.name),
        UiCommand::GithubUsers(command) => run_ui_github_users(command),
        UiCommand::Health { port } => {
            proofkin::ui::check_health(port).await?;
            println!("the web UI answers at 127.0.0.1:{port}");
            Ok(())
        }
        UiCommand::Tunnel(command) => run_ui_tunnel(command).await,
    }
}

async fn run_ui_tunnel(command: UiTunnelCommand) -> Result<()> {
    use proofkin::ui::TunnelAction;

    let (action, yes, profile) = match command {
        UiTunnelCommand::Status { profile } => (TunnelAction::Status, false, profile),
        UiTunnelCommand::Setup { profile } => (TunnelAction::Setup, false, profile),
        UiTunnelCommand::Start { profile } => (TunnelAction::Start, false, profile),
        UiTunnelCommand::Stop { profile } => (TunnelAction::Stop, false, profile),
        UiTunnelCommand::Check { profile } => (TunnelAction::Check, false, profile),
        UiTunnelCommand::Replace { yes, profile } => (TunnelAction::Replace, yes, profile),
        UiTunnelCommand::Remove { yes, profile } => (TunnelAction::Remove, yes, profile),
    };
    let profile = Profile::open(&profile.name)?;
    print!(
        "{}",
        proofkin::ui::tunnel_command(&profile, action, yes).await?
    );
    Ok(())
}

fn run_ui_hosts(command: UiHostsCommand) -> Result<()> {
    use proofkin::ui::hosts::HostChange;

    match command {
        UiHostsCommand::Add {
            host,
            no_github_sign_in,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let name = &profile.name;
            let (host, change) = profile.add_ui_host(&host, no_github_sign_in)?;
            let how = if no_github_sign_in {
                format!(
                    "each tab there needs this agent's link: proofkin open --print --host {host} \
                     --profile {name}"
                )
            } else {
                format!(
                    "a tab at https://{host}/ signs in with GitHub as an account this profile \
                     allows (proofkin ui github-users list --profile {name})"
                )
            };
            match change {
                HostChange::Added => {
                    println!(
                        "profile '{name}': the web UI also answers at {host} (a running agent \
                         within seconds); {how}"
                    );
                    println!(
                        "Keep a tunnel to it private (never --allow-anonymous), and remove the \
                         host when you're done: proofkin ui hosts remove {host} --profile {name}"
                    );
                }
                HostChange::Changed => println!(
                    "profile '{name}': the web UI already answers at {host}; from now on {how}"
                ),
                HostChange::Unchanged => {
                    println!("profile '{name}': the web UI already answers at {host}.");
                }
            }
            if !no_github_sign_in && profile.reload()?.config.ui_github_client_id.is_none() {
                println!(
                    "It has no GitHub client ID yet, so nothing opens it there: set one with \
                     proofkin ui github-app <CLIENT_ID> --profile {name} (see proofkin ui \
                     github-app --help)"
                );
            }
            if let Some(hint) = proofkin::ui::hosts::dev_tunnel_hint(&host) {
                println!("{hint}");
            }
        }
        UiHostsCommand::Remove { host, profile } => {
            let profile = Profile::open(&profile.name)?;
            let name = &profile.name;
            let host = host.trim().to_ascii_lowercase();
            if !profile.remove_ui_host(&host)? {
                bail!(
                    "the web UI of profile '{name}' doesn't answer at {host}; list its hosts with: proofkin ui hosts list --profile {name}"
                );
            }
            println!(
                "profile '{name}': the web UI no longer answers at {host} (a running agent within seconds)."
            );
        }
        UiHostsCommand::List { profile } => {
            let profile = Profile::open(&profile.name)?;
            let hosts = proofkin::ui::hosts::allowed(&profile.config);
            if hosts.is_empty() {
                println!(
                    "profile '{}': the web UI answers only at 127.0.0.1 and localhost.",
                    profile.name
                );
            }
            for host in hosts {
                if proofkin::ui::hosts::link_only(&profile.config, &host) {
                    println!("{host} (the link alone)");
                } else {
                    println!("{host} (GitHub sign-in)");
                }
            }
        }
    }
    Ok(())
}

fn run_ui_github_app(client_id: Option<String>, clear: bool, name: &str) -> Result<()> {
    let profile = Profile::open(name)?;
    let name = &profile.name;
    if client_id.is_none() && !clear {
        match &profile.config.ui_github_client_id {
            Some(id) => println!("{id}"),
            None => println!(
                "profile '{name}': no GitHub client ID; set one with proofkin ui github-app \
                 <CLIENT_ID> --profile {name} (see proofkin ui github-app --help)"
            ),
        }
        return Ok(());
    }
    match profile.set_ui_github_client_id(client_id.as_deref())? {
        Some(id) => println!(
            "profile '{name}': tabs at its web UI's hosts sign in with GitHub app {id} (a \
             running agent within seconds)."
        ),
        None => println!(
            "profile '{name}': no GitHub client ID; nothing opens the web UI at hosts that \
             need a GitHub sign-in."
        ),
    }
    Ok(())
}

fn run_ui_github_users(command: UiGithubUsersCommand) -> Result<()> {
    match command {
        UiGithubUsersCommand::Add { login, profile } => {
            let profile = Profile::open(&profile.name)?;
            let name = &profile.name;
            let (login, added) = profile.allow_ui_github_account(&login)?;
            if added {
                println!(
                    "profile '{name}': GitHub account @{login} may sign in to the web UI (a \
                     running agent within seconds)."
                );
            } else {
                println!("profile '{name}': GitHub account @{login} may already sign in.");
            }
        }
        UiGithubUsersCommand::Remove { login, profile } => {
            let profile = Profile::open(&profile.name)?;
            let name = &profile.name;
            let bare = login.trim().trim_start_matches('@');
            let own = profile
                .github_com_user()
                .is_some_and(|own| own.eq_ignore_ascii_case(bare));
            let removed = profile.remove_ui_github_account(&login)?;
            if own {
                println!(
                    "profile '{name}': @{bare} is the profile's own GitHub account, so it may \
                     still sign in."
                );
            } else if removed {
                println!(
                    "profile '{name}': GitHub account @{bare} may no longer sign in; its tabs \
                     are signed out (a running agent within seconds)."
                );
            } else {
                bail!(
                    "GitHub account {bare} isn't one added to profile '{name}'; list them with: \
                     proofkin ui github-users list --profile {name}"
                );
            }
        }
        UiGithubUsersCommand::List { profile } => {
            let profile = Profile::open(&profile.name)?;
            let name = &profile.name;
            let own = profile.github_com_user();
            let accounts = proofkin::ui::hosts::accounts(&profile);
            if accounts.is_empty() {
                println!(
                    "profile '{name}': no GitHub account may sign in (the profile has no \
                     github.com account); add one with proofkin ui github-users add <LOGIN> \
                     --profile {name}"
                );
            }
            for login in accounts {
                let is_own = own
                    .as_deref()
                    .is_some_and(|own| own.eq_ignore_ascii_case(&login));
                if is_own {
                    println!("@{login} (the profile's own)");
                } else {
                    println!("@{login}");
                }
            }
            if profile.config.ui_github_client_id.is_none() {
                println!(
                    "No GitHub client ID yet, so no one can sign in: set one with proofkin ui \
                     github-app <CLIENT_ID> --profile {name}"
                );
            }
        }
    }
    Ok(())
}

/// Opens `url` in the default browser.
pub(super) fn open_browser(url: &str) -> std::io::Result<()> {
    let (program, args): (&str, &[&str]) = if cfg!(windows) {
        // `start` treats the first quoted argument as a window title.
        ("cmd", &["/C", "start", ""])
    } else if cfg!(target_os = "macos") {
        ("open", &[])
    } else {
        ("xdg-open", &[])
    };
    // Some browser launchers echo their arguments on failure.
    std::process::Command::new(program)
        .args(args)
        .arg(url)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}

/// The web UI port the profile used last, kept so its tabs come back at the same origin.
/// 0 (a free port) when there is none, it can't be read, or another program has it now:
/// the agent still starts, and open tabs need the new link once.
pub(super) fn saved_ui_port(path: &std::path::Path) -> u16 {
    let saved = match std::fs::read_to_string(path) {
        Ok(saved) => saved,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return 0,
        Err(e) => {
            eprintln!(
                "could not read the web UI port in {} ({e}); using a free port",
                path.display()
            );
            return 0;
        }
    };
    let Ok(port) = saved.trim().parse::<u16>() else {
        eprintln!(
            "{} doesn't hold a port; the web UI uses a free port",
            path.display()
        );
        return 0;
    };
    if port != 0 && std::net::TcpListener::bind(("127.0.0.1", port)).is_err() {
        eprintln!(
            "the web UI's port {port} is taken; using a free port (open tabs need the new link once)"
        );
        return 0;
    }
    port
}

pub(super) async fn run_open(
    name: &str,
    print: bool,
    sign_out: bool,
    host: Option<String>,
) -> Result<()> {
    let profile = Profile::open(name)?;
    if sign_out {
        let count = proofkin::ui::sign_out_sessions(&profile)?;
        let tabs = if count == 1 { "tab" } else { "tabs" };
        println!("profile '{name}': signed out {count} {tabs}.");
        return Ok(());
    }
    let host = match host {
        Some(host) => {
            let host = proofkin::ui::hosts::parse(&host)?;
            if !proofkin::ui::hosts::allowed(&profile.config).contains(&host) {
                bail!(
                    "the web UI of profile '{name}' doesn't answer at {host}; allow it first with: proofkin ui hosts add {host} --profile {name}"
                );
            }
            Some(host)
        }
        None => None,
    };
    let Some(mut link) = proofkin::ui::running_link(&profile).await? else {
        let start = format!("proofkin --name {name} --ui");
        bail!("no agent for profile '{name}' is running with --ui; start one with: {start}");
    };
    if let Some(host) = &host {
        link = if proofkin::ui::hosts::link_only(&profile.config, host) {
            proofkin::ui::hosts::link_through(&link, host).context("invalid web UI link")?
        } else {
            // A tab there signs in with GitHub: the link would open nothing.
            format!("https://{host}/")
        };
    }
    if print {
        println!("{link}");
    } else {
        open_browser(&link).with_context(|| {
            format!("could not open a browser; run: proofkin open --profile {name} --print")
        })?;
    }
    Ok(())
}

/// Turns connecting other agents on (or off), and says how to set up clients.
pub(super) fn run_connect(profile: &str, new: bool, off: bool) -> Result<()> {
    let profile = Profile::open(profile)?;
    if off {
        profile.delete_integration_token()?;
        println!(
            "profile '{}': other agents can no longer connect (their token stopped working).",
            profile.name
        );
        return Ok(());
    }
    let token = match profile.integration_token()? {
        Some(token) if !new => token,
        _ => profile.new_integration_token()?,
    };
    // The running agent's web UI port, if it has one.
    let port = profile
        .is_running()
        .then(|| std::fs::read_to_string(profile.ui_port_path()).ok())
        .flatten()
        .and_then(|p| p.trim().parse::<u16>().ok());
    let base = match port {
        Some(port) => format!("http://127.0.0.1:{port}"),
        None => "http://127.0.0.1:<port>".to_owned(),
    };
    let mcp = format!("{base}/mcp");
    let vscode = serde_json::json!({
        "inputs": [{ "type": "promptString", "id": "proofkin-token", "description": "Proofkin integration token", "password": true }],
        "servers": { "proofkin": { "type": "http", "url": mcp, "headers": { "Authorization": "Bearer ${input:proofkin-token}" } } },
    });
    println!(
        "profile '{}': other agents can connect (MCP and A2A) with this token:\n  {token}\n\
         MCP server:  {mcp}\n\
         A2A agent:   {base}/.well-known/agent-card.json\n\
         Set up a client:\n  \
         VS Code    add to .vscode/mcp.json (VS Code asks for the token):\n             {vscode}\n  \
         Claude     claude mcp add --transport http proofkin {mcp} --header \"Authorization: Bearer {token}\"\n  \
         A2A        the agent card above, with headers Authorization: Bearer <token> and A2A-Version: 1.0\n\
         They run tasks and plans on this profile's peers, never on this computer.",
        profile.name
    );
    if port.is_none() {
        println!(
            "The agent serves them with its web UI: start it with --ui --ui-port 7420 (any fixed port), then use that port above."
        );
    }
    println!(
        "Turn it off: proofkin connect --off --profile {}",
        profile.name
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_web_ui_reuses_its_saved_port_unless_it_is_missing_unreadable_or_taken() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui-port");
        assert_eq!(saved_ui_port(&path), 0);
        std::fs::write(&path, "not a port").unwrap();
        assert_eq!(saved_ui_port(&path), 0);
        let taken = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = taken.local_addr().unwrap().port();
        std::fs::write(&path, port.to_string()).unwrap();
        assert_eq!(saved_ui_port(&path), 0);
        drop(taken);
        assert_eq!(saved_ui_port(&path), port);
    }
}
