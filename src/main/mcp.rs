use super::*;

#[derive(Subcommand)]
pub(super) enum McpCommand {
    /// Offer an MCP server to peers' tasks in a shared folder (they ask for it with
    /// mcp=NAME in a plan step).
    #[command(after_help = "\
examples:
  proofkin mcp add app browser --access read-only --tool browser_navigate --tool browser_snapshot -- npx @playwright/mcp@latest --headless
  proofkin mcp add app docs --url https://docs.example.com/mcp --header \"Authorization=Bearer <token>\"
  proofkin mcp add app tickets --plugin team-tools --set TICKETS_TOKEN=<token> --description \"Our ticket system\"
  proofkin mcp add app workiq --workiq --profile my-worker
  proofkin mcp add app workiq --workiq --changes --profile my-worker
  proofkin mcp add app adx --azure-data-explorer --cluster-uri https://mycluster.westeurope.kusto.windows.net --profile alice
  proofkin mcp add app devbox --devbox --profile alice
  proofkin mcp add app kusto --tool kusto_query --deny-arg-prefix kusto_query:query=.drop --deny-arg-prefix kusto_query:query=.set -- node kusto-server.js
  proofkin mcp add app kusto --tool kusto_query --allow-arg kusto_query:cluster-uri=https://mycluster.kusto.windows.net --deny-arg kusto_query:cluster -- node kusto-server.js
  plan step:  check @alice:app mcp=browser Open http://localhost:3000 and report what the home page shows
The server runs on this machine with your rights; commands, variables, headers and
URLs stay here (peers learn only the names they may use, and descriptions you give).
Tasks call only the tools you list (default: all), and tool results reach the model
marked as untrusted content. --allow-arg, --deny-arg-prefix and --deny-arg check a call's
arguments before it reaches the server: a call that breaks a rule is refused, naming the rule.
Copilot and Claude tasks enforce them; a task that can't (Codex, or an outdated bridge:
run `proofkin setup`) doesn't get the server. A plugin server's values not given with --set are
taken from environment variables of the same name. A `workiq` server (--workiq) is
Work IQ through this agent, for its owner's tasks and peers granted --m365-tools: each
task gets an address of its own on this machine, never the account's token, and only
tools that read. With --changes, and `proofkin workiq changes on` for the profile whose
account it uses, a digital worker's task for its owner also gets the change tools: each
change waits for the owner's sign-off of exactly that change, and is made once. Plan
steps' tasks and peers' tasks still get only tools that read. An `--azure-data-explorer`
server runs `npx -y @azure/mcp@<V> server start --namespace kusto --mode all --read-only`
with your Azure sign-in here (Azure CLI, VS Code, Azure PowerShell or Windows SSO), so
calls get your access to the clusters; it needs Node.js 18+, and `proofkin doctor` checks
both. A `--devbox` server runs `node` (Node.js 18+) on @microsoft/devbox-mcp <V>, never npx:
Proofkin installs it in its own folder with npm and checks it when you add the server, and
installs it again whenever it finds it missing or broken before it uses the server
(`proofkin mcp list` and `proofkin doctor` show whether it is installed and checked). It
runs with your Azure sign-in here, so calls get your access to your dev boxes: tasks may
read dev boxes, projects, pools and schedules, and start, stop or restart a dev box.
Creating, deleting and repairing dev boxes are never allowed, and no --allow-arg can allow
them.")]
    Add(Box<McpAddArgs>),
    /// Offer the servers of an MCP configuration file (mcp.json, .mcp.json,
    /// .vscode/mcp.json) in a shared folder.
    #[command(after_help = "\
examples:
  proofkin mcp import .vscode/mcp.json --share app --server playwright --access read-only
  proofkin mcp import mcp.json --share app --set API_KEY=<key>
${workspaceFolder} becomes the shared folder. Values the servers need (${input:x},
${env:X}) come from --set, else environment variables of the same name. Disabled
servers and WebSocket servers are left out.")]
    Import {
        file: PathBuf,
        /// The shared folder whose tasks may use the servers.
        #[arg(long)]
        share: String,
        /// Only this server (repeatable; default: all of them).
        #[arg(long = "server", value_name = "NAME")]
        servers: Vec<String>,
        /// A value the servers need: NAME=VALUE (repeatable).
        #[arg(long = "set", value_name = "NAME=VALUE")]
        set: Vec<String>,
        /// The least access a peer's task needs to use them. No task can use a server that
        /// needs more than the folder allows.
        #[arg(long, value_enum, default_value_t = Access::Full)]
        access: Access,
        /// Replace servers the folder offers under the same names.
        #[arg(long)]
        replace: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// List the MCP servers a profile's shared folders offer (secrets hidden).
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Stop offering an MCP server for now; it keeps its settings.
    Pause {
        share: String,
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Offer a paused MCP server again.
    Resume {
        share: String,
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Name the other people's peers (or #squads) that may use an MCP server, which runs as
    /// you; your own peers always may. Without names, lists them.
    #[command(after_help = "\
examples:
  proofkin mcp peers app tickets pal,#reviewers --yes
  proofkin mcp peers app tickets pal --add --yes
  proofkin mcp peers app tickets --none
A peer is another person's unless its allowlist entry is marked as your own or names
your GitHub account (peers allow --own/--github). Each task such a peer runs with the
server is audited with that account when one is known.")]
    Peers {
        share: String,
        name: String,
        /// Allowlist names or #squads (repeatable or comma-separated), in place of those
        /// the server names.
        #[arg(value_name = "PEER|#SQUAD", value_delimiter = ',')]
        peers: Vec<String>,
        /// Add the names to those the server names.
        #[arg(long, requires = "peers")]
        add: bool,
        /// Name none: only your own peers may use it.
        #[arg(long, conflicts_with_all = ["peers", "add"])]
        none: bool,
        /// Confirm that the named peers use the server as you (without it, says what they
        /// would get and changes nothing).
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Stop offering an MCP server.
    Remove {
        share: String,
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(ClapArgs)]
pub(super) struct McpAddArgs {
    /// The shared folder whose tasks may use the server.
    share: String,
    /// Name tasks use for the server.
    name: String,
    /// A remote server's URL (https://, or http:// on this machine).
    #[arg(long)]
    url: Option<String>,
    /// A header for the remote server: NAME=VALUE (repeatable).
    #[arg(long = "header", value_name = "NAME=VALUE", requires = "url")]
    headers: Vec<String>,
    /// The remote server uses Server-Sent Events.
    #[arg(long, requires = "url")]
    sse: bool,
    /// An environment variable for a local server: NAME=VALUE (repeatable).
    #[arg(long = "env", value_name = "NAME=VALUE")]
    env: Vec<String>,
    /// Make the server from an imported plugin (see `plugin show`).
    #[arg(long, conflicts_with_all = ["url", "command", "env"])]
    plugin: Option<String>,
    /// The plugin's server (default: the one called NAME, or its only one).
    #[arg(long, requires = "plugin")]
    server: Option<String>,
    /// A value the plugin's server needs: NAME=VALUE (repeatable).
    #[arg(long = "set", value_name = "NAME=VALUE", requires = "plugin")]
    set: Vec<String>,
    /// Work IQ through this agent's gateway (the server must be called `workiq`).
    #[arg(long, conflicts_with_all = ["url", "command", "env", "plugin"])]
    workiq: bool,
    /// With --workiq: a digital worker's tasks for its owner may also change Microsoft 365
    /// (create_entity, update_entity, delete_entity, do_action), each change waiting for
    /// the owner's sign-off. Needs `proofkin workiq changes on` too.
    #[arg(long, requires = "workiq")]
    changes: bool,
    /// The built-in Azure Data Explorer server: Microsoft's Azure MCP server (@azure/mcp)
    /// with only its Kusto tools, read-only, started with npx under your Azure sign-in on
    /// this machine. kusto_query refuses KQL management commands (a query starting with .).
    #[arg(
        long,
        group = "preset",
        conflicts_with_all = ["url", "command", "env", "plugin", "workiq"]
    )]
    azure_data_explorer: bool,
    /// With --azure-data-explorer: the only cluster tasks may use (every tool that takes
    /// cluster-uri must be given this URI, and no cluster or subscription).
    #[arg(long, value_name = "URI", requires = "azure_data_explorer")]
    cluster_uri: Option<String>,
    /// The built-in Microsoft Dev Box server: @microsoft/devbox-mcp, a pinned version that
    /// Proofkin installs with npm in its own folder, checks, and runs with node under your
    /// Azure sign-in on this machine. Tasks may read dev boxes, projects, pools and schedules,
    /// and start, stop or restart a dev box; creating, deleting and repairing dev boxes are
    /// never allowed.
    #[arg(
        long,
        group = "preset",
        conflicts_with_all = ["url", "command", "env", "plugin", "workiq", "cluster_uri"]
    )]
    devbox: bool,
    /// With --azure-data-explorer or --devbox: the version of its package to run (default:
    /// the tested one, 4.0.0-beta.11 of @azure/mcp or 0.0.3-alpha.4 of @microsoft/devbox-mcp).
    #[arg(long = "version", value_name = "V", requires = "preset")]
    preset_version: Option<String>,
    /// A tool tasks may call (repeatable; default: all of the server's tools; with
    /// --changes it may name the change tools).
    #[arg(long = "tool", value_name = "TOOL")]
    tools: Vec<String>,
    /// Allow a call of TOOL only when its argument ARG is one of the values (compared
    /// after trimming; repeatable: all of a tool's rules must hold).
    #[arg(long = "allow-arg", value_name = "TOOL:ARG=VALUE[,VALUE…]")]
    allow_args: Vec<String>,
    /// Refuse a call of TOOL when its argument ARG starts with PREFIX (regardless of
    /// case), after blanks and lines that start with // (repeatable).
    #[arg(long = "deny-arg-prefix", value_name = "TOOL:ARG=PREFIX")]
    deny_arg_prefixes: Vec<String>,
    /// Refuse a call of TOOL that has the argument ARG (its name in any case), whatever
    /// its value (repeatable).
    #[arg(long = "deny-arg", value_name = "TOOL:ARG")]
    deny_args: Vec<String>,
    /// The least access a peer's task needs to use the server (default: full, or
    /// read-only for --workiq, which runs nothing here, and for --azure-data-explorer and
    /// --devbox, whose tools don't touch the folder's files). No task can use a server that
    /// needs more than the folder allows.
    #[arg(long, value_enum)]
    access: Option<Access>,
    /// What the server is for, in a line (peers see it next to its name).
    #[arg(long)]
    description: Option<String>,
    /// Another person's peer (its allowlist name) or #squad that may use the server too
    /// (repeatable or comma-separated). It runs as you: peers marked as your own, or on your
    /// GitHub account, may use it; other people's peers only when named here.
    #[arg(long = "for", value_name = "PEER|#SQUAD", value_delimiter = ',')]
    peers: Vec<String>,
    /// Confirm that the peers named with --for use the server as you (without it, says
    /// what they would get and changes nothing).
    #[arg(long)]
    yes: bool,
    #[command(flatten)]
    profile: ProfileArg,
    /// A local server: its command and arguments, after `--`.
    #[arg(last = true, value_name = "COMMAND")]
    command: Vec<String>,
}

pub(super) async fn run_mcp(command: McpCommand) -> Result<()> {
    use proofkin::mcp::{
        ArgRule, Fill, McpServer, McpTemplate, parse_config, parse_pairs, server_name,
    };
    use proofkin::mcp_preset::devbox::{Install, Npm};
    use proofkin::mcp_preset::{McpPreset, PRESET_ACCESS};
    use proofkin::shares::McpOffer;
    use proofkin::workers::follow;
    let tools_text = |tools: &[String]| {
        if tools.is_empty() {
            "all".to_owned()
        } else {
            tools.join(", ")
        }
    };
    match command {
        McpCommand::Add(args) => {
            let McpAddArgs {
                share,
                name,
                url,
                headers,
                sse,
                env,
                plugin,
                server,
                set,
                workiq,
                changes,
                azure_data_explorer,
                cluster_uri,
                devbox,
                preset_version,
                tools,
                allow_args,
                deny_arg_prefixes,
                deny_args,
                access,
                description,
                peers,
                yes,
                profile,
                command,
            } = *args;
            let profile = Profile::open(&profile.name)?;
            let before = profile
                .shares()?
                .get(&share)
                .and_then(|s| s.mcp.get(&name))
                .map(|s| s.peers.clone())
                .unwrap_or_default();
            let as_you = proofkin::shares::profile_mcp_as_you(&profile, &name, &peers, &before)?;
            confirm_as_you(&as_you, yes)?;
            let access = access.unwrap_or(if workiq {
                Access::ReadOnly
            } else if azure_data_explorer || devbox {
                PRESET_ACCESS
            } else {
                Access::Full
            });
            let arg_rules = allow_args
                .iter()
                .map(|def| ArgRule::parse_allow(def))
                .chain(
                    deny_arg_prefixes
                        .iter()
                        .map(|def| ArgRule::parse_deny_prefix(def)),
                )
                .chain(deny_args.iter().map(|def| ArgRule::parse_deny(def)))
                .collect::<Result<Vec<_>>>()?;
            let offer = McpOffer {
                share: share.clone(),
                name: name.clone(),
                access,
                tools,
                description: description.unwrap_or_default(),
                arg_rules,
                replace: true,
                peers,
            };
            // What installing a built-in server's package found, to tell with its preset.
            let mut installed = None;
            let (server, shares, followed) = if workiq {
                follow::update_shares(&profile, |shares| {
                    shares.offer_mcp(&offer, |_| {
                        let mut server = McpServer::workiq(Vec::new());
                        server.changes = changes;
                        Ok(server)
                    })
                })?
            } else if azure_data_explorer {
                let preset = McpPreset::azure_data_explorer(
                    preset_version.as_deref(),
                    cluster_uri.as_deref(),
                )?;
                let server = preset.server(&offer.tools)?;
                follow::update_shares(&profile, |shares| shares.offer_mcp(&offer, |_| Ok(server)))?
            } else if devbox {
                let preset = McpPreset::devbox(preset_version.as_deref())?;
                let server = preset.server(&offer.tools)?;
                // The offer must hold before its package is installed, and is saved once it is.
                profile
                    .shares()?
                    .offer_mcp(&offer, |_| Ok(server.clone()))?;
                let install = Install::of(preset.version())?;
                println!(
                    "Checking {} {} in {}, and installing it with npm if it is missing or broken…",
                    proofkin::mcp_preset::DEVBOX_PACKAGE,
                    install.version(),
                    install.dir().display()
                );
                let ensured = install
                    .ensure(&Npm::system())
                    .await
                    .with_context(|| format!("MCP server '{name}' wasn't added"))?;
                installed = Some(ensured.describe(&install));
                follow::update_shares(&profile, |shares| shares.offer_mcp(&offer, |_| Ok(server)))?
            } else if let Some(plugin) = plugin {
                let store = profile.plugins();
                let p = store.get(&plugin)?;
                let template = p.pick_server(server.as_deref(), &name)?;
                let mut values = parse_pairs(&set, "value")?;
                values_from_env(&p.mcp[&template], &mut values);
                follow::update_shares(&profile, |shares| {
                    shares.offer_mcp(&offer, |folder| {
                        store.instantiate(&plugin, &template, folder, &values)
                    })
                })?
            } else {
                let mut server = match (url, command.split_first()) {
                    (Some(url), None) => McpServer::remote(url, sse),
                    (None, Some((cmd, args))) => McpServer::local(cmd.clone(), args.to_vec()),
                    (Some(_), Some(_)) => {
                        bail!("give either --url or a command after --, not both")
                    }
                    (None, None) => bail!(
                        "give the server's command after -- (local), its --url (remote) or --plugin"
                    ),
                };
                server.env = parse_pairs(&env, "variable")?;
                server.headers = parse_pairs(&headers, "header")?;
                follow::update_shares(&profile, |shares| shares.offer_mcp(&offer, |_| Ok(server)))?
            };
            println!(
                "profile '{}': tasks in '{share}' with at least {access} access may use MCP server '{name}' ({}); tools: {}. {}",
                profile.name,
                server.describe(),
                tools_text(&server.tools),
                if server.workiq {
                    format!(
                        "Its owner's tasks ask for it with mcp={name} in a plan step, and peers' tasks once you grant them --m365-tools; it needs this profile's Work IQ sign-in (or its owner's, for a digital worker)."
                    )
                } else {
                    format!("Peers ask for it with mcp={name} in a plan step.")
                }
            );
            if let Some(folder) = shares.get(&share) {
                print_unusable(&format!("{share}/{name}"), folder, &server);
            }
            print_rules(&format!("{share}/{name}"), &server);
            print_peers(&format!("{share}/{name}"), &server);
            for sentence in &as_you {
                println!("  {sentence}");
            }
            if let Some(preset) = &server.preset {
                let label = format!("{share}/{name}");
                println!("  {label:<20} preset: {preset}");
                if let Some(installed) = &installed {
                    println!("  {label:<20} install: {installed}");
                }
                if let Some(never) = preset.never() {
                    println!("  {label:<20} never: {never}");
                }
                println!("{}", preset.added_note());
            }
            print_followed(&profile, &followed);
        }
        McpCommand::Import {
            file,
            share,
            servers,
            set,
            access,
            replace,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let text = read_input(&file)?;
            let config: serde_json::Value =
                serde_json::from_str(text.trim_start_matches('\u{feff}'))
                    .with_context(|| format!("{} isn't valid JSON", file.display()))?;
            let (mut found, notes) = parse_config(&config, &Default::default())?;
            for note in &notes {
                println!("  note: {note}");
            }
            let chosen: Vec<(String, McpTemplate)> = if servers.is_empty() {
                found.into_iter().collect()
            } else {
                let all = found.keys().cloned().collect::<Vec<_>>().join(", ");
                servers
                    .iter()
                    .map(|s| {
                        found.remove(s).map(|t| (s.clone(), t)).with_context(|| {
                            format!("{} has no server '{s}' (it has: {all})", file.display())
                        })
                    })
                    .collect::<Result<_>>()?
            };
            if chosen.is_empty() {
                bail!("{} has no servers to offer", file.display());
            }
            let mut values = parse_pairs(&set, "value")?;
            for (_, template) in &chosen {
                values_from_env(template, &mut values);
            }
            let (offered, shares, followed) = follow::update_shares(&profile, |shares| {
                let mut offered = Vec::new();
                for (original, template) in &chosen {
                    let offer = McpOffer {
                        share: share.clone(),
                        name: server_name(original),
                        access,
                        tools: Vec::new(),
                        description: String::new(),
                        arg_rules: Vec::new(),
                        replace,
                        peers: Vec::new(),
                    };
                    let server = shares
                        .offer_mcp(&offer, |folder| {
                            template.instantiate(&Fill {
                                plugin_root: None,
                                data_dir: None,
                                folder,
                                values: &values,
                            })
                        })
                        .with_context(|| format!("server '{original}'"))?;
                    offered.push((offer.name, server));
                }
                Ok(offered)
            })?;
            for (name, server) in offered {
                println!(
                    "profile '{}': '{share}' offers MCP server '{name}' ({}) to tasks with at least {access} access; tools: {}",
                    profile.name,
                    server.describe(),
                    tools_text(&server.tools)
                );
                if let Some(folder) = shares.get(&share) {
                    print_unusable(&format!("{share}/{name}"), folder, &server);
                }
                print_rules(&format!("{share}/{name}"), &server);
            }
            print_followed(&profile, &followed);
        }
        McpCommand::List { profile } => {
            let profile = Profile::open(&profile.name)?;
            for share in profile.shares()?.shares {
                for (name, server) in &share.mcp {
                    let state = match (server.paused, server.plugin_off) {
                        (_, true) => "  [plugin off]",
                        (true, _) => "  [paused]",
                        _ => "",
                    };
                    println!(
                        "  {:<20} {}+ access, tools: {}  {}{}{state}",
                        format!("{}/{name}", share.name),
                        server.access,
                        tools_text(&server.tools).replace(", ", ","),
                        server.describe(),
                        server
                            .from
                            .as_ref()
                            .map(|f| format!("  (plugin {}: {})", f.plugin, f.server))
                            .unwrap_or_default(),
                    );
                    print_unusable("", &share, server);
                    if !server.description.is_empty() {
                        println!("  {:<20} {}", "", server.description);
                    }
                    if let Some(preset) = &server.preset {
                        println!("  {:<20} preset: {preset}", "");
                        // Its install, as its check finds it now.
                        if let McpPreset::DevBox { version } = preset {
                            let status = match Install::of(version) {
                                Ok(install) => install.status(&install.check().await),
                                Err(e) => format!("{e:#}"),
                            };
                            println!("  {:<20} install: {status}", "");
                        }
                        if let Some(never) = preset.never() {
                            println!("  {:<20} never: {never}", "");
                        }
                    }
                    print_rules("", server);
                    print_peers("", server);
                }
            }
        }
        McpCommand::Pause {
            share,
            name,
            profile,
        } => set_mcp_paused(&share, &name, &profile.name, true)?,
        McpCommand::Resume {
            share,
            name,
            profile,
        } => set_mcp_paused(&share, &name, &profile.name, false)?,
        McpCommand::Peers {
            share,
            name,
            peers,
            add,
            none,
            yes,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let server = profile
                .shares()?
                .get(&share)
                .with_context(|| format!("no share named '{share}'"))?
                .mcp
                .get(&name)
                .cloned()
                .with_context(|| format!("'{share}' offers no MCP server named '{name}'"))?;
            if peers.is_empty() && !none {
                print_peers(&format!("{share}/{name}"), &server);
                return Ok(());
            }
            let named: Vec<String> = if add {
                server.peers.iter().cloned().chain(peers).collect()
            } else {
                peers
            };
            let as_you =
                proofkin::shares::profile_mcp_as_you(&profile, &name, &named, &server.peers)?;
            confirm_as_you(&as_you, yes)?;
            let (server, _, followed) = follow::update_shares(&profile, |shares| {
                shares.set_mcp_peers(&share, &name, &named)?;
                Ok(shares.get(&share).and_then(|s| s.mcp.get(&name)).cloned())
            })?;
            println!(
                "profile '{}': MCP server '{name}' in '{share}' (a running agent applies it within seconds)",
                profile.name
            );
            if let Some(server) = server {
                print_peers(&format!("{share}/{name}"), &server);
            }
            for sentence in &as_you {
                println!("  {sentence}");
            }
            print_followed(&profile, &followed);
        }
        McpCommand::Remove {
            share,
            name,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let (_, _, followed) = follow::update_shares(&profile, |shares| {
                if !shares.remove_mcp(&share, &name)? {
                    bail!("folder '{share}' offers no MCP server named '{name}'");
                }
                Ok(())
            })?;
            println!(
                "profile '{}': '{share}' no longer offers MCP server '{name}' (a running agent stops offering it within seconds)",
                profile.name
            );
            print_followed(&profile, &followed);
        }
    }
    Ok(())
}

/// Prints why no task in `share` can use a server it offers, if none can.
fn print_unusable(label: &str, share: &proofkin::shares::Share, server: &proofkin::mcp::McpServer) {
    if let Some(why) = server.unusable_in(&share.name, share.max_access) {
        println!("  {label:<20} warning: {why}");
    }
}

/// Prints a server's argument rules, one a line, as its owner gives them.
fn print_rules(label: &str, server: &proofkin::mcp::McpServer) {
    for rule in &server.arg_rules {
        println!("  {label:<20} rule: {rule}");
    }
}

/// Prints who may use a server, which runs as its owner.
fn print_peers(label: &str, server: &proofkin::mcp::McpServer) {
    if server.peers.is_empty() {
        println!(
            "  {label:<20} used by: your own peers only (name other people's with `mcp peers`)"
        );
    } else {
        println!(
            "  {label:<20} used by: your own peers, and as you by {}",
            server.peers.join(", ")
        );
    }
}

/// Without `yes`, prints what other people's peers would get as the owner and stops, so
/// nothing changes until the owner confirms with --yes.
fn confirm_as_you(sentences: &[String], yes: bool) -> Result<()> {
    if sentences.is_empty() || yes {
        return Ok(());
    }
    println!("This would let other people's peers act with your accounts:");
    for sentence in sentences {
        println!("  {sentence}");
    }
    bail!("nothing changed: run the same command with --yes to confirm")
}

/// Fills values a server template needs, not given with --set, from environment
/// variables of the same name.
fn values_from_env(
    template: &proofkin::mcp::McpTemplate,
    values: &mut std::collections::BTreeMap<String, String>,
) {
    for input in &template.inputs {
        if !values.contains_key(&input.name)
            && let Ok(value) = std::env::var(&input.name)
            && !value.is_empty()
        {
            println!("  using {} from the environment", input.name);
            values.insert(input.name.clone(), value);
        }
    }
}

fn set_mcp_paused(share: &str, name: &str, profile: &str, paused: bool) -> Result<()> {
    use proofkin::workers::follow;
    let profile = Profile::open(profile)?;
    let (_, _, followed) = follow::update_shares(&profile, |shares| {
        shares.edit_mcp(share, name, |server| {
            server.set_paused(paused);
            Ok(())
        })
    })?;
    println!(
        "profile '{}': MCP server '{name}' in '{share}' is {}",
        profile.name,
        if paused {
            "paused (offered to no task)"
        } else {
            "offered again"
        }
    );
    print_followed(&profile, &followed);
    Ok(())
}
