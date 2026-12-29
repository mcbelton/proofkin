use super::*;

#[derive(Subcommand)]
pub(super) enum PluginCommand {
    /// Import a plugin from a folder, git repository or HTTPS ZIP archive. Nothing in
    /// it runs: its skills become usable in plan steps, its MCP servers become
    /// templates you can offer in a folder (mcp add --plugin).
    #[command(after_help = "\
examples:
  proofkin plugin add ./team-tools
  proofkin plugin add octo-org/agent-plugins:plugins/reviewer
  proofkin plugin add octo-org/marketplace --plugin reviewer
  proofkin plugin add https://git.example.com/tools.git#plugins/qa --as qa-tools
  proofkin plugin add https://example.com/reviewer.zip --sha256 <hex>
Private GitHub repositories use the profile's GitHub sign-in (proofkin github login).")]
    Add {
        /// A folder, owner/repo[:path], a git URL (#path), or an HTTPS .zip URL (use zip: if needed).
        source: String,
        /// The plugin to import, when the source is a marketplace.
        #[arg(long)]
        plugin: Option<String>,
        /// Pin the ZIP archive by its SHA-256 (64 hexadecimal digits), like #sha256= in the URL.
        #[arg(long, value_name = "HEX")]
        sha256: Option<String>,
        /// Import it under another name.
        #[arg(long = "as", value_name = "NAME")]
        rename: Option<String>,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Find your organization's plugins and skills through Work IQ.
    Discover {
        /// What you want to find in the catalog.
        intent: String,
        /// Limit results to these kinds of entries. Give --type once per kind.
        #[arg(long = "type", value_enum)]
        types: Vec<CatalogType>,
        /// The most entries to ask for (1 to 20).
        #[arg(long, default_value_t = 10, value_parser = clap::value_parser!(u32).range(1..=20))]
        top: u32,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// List imported plugins.
    List {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Show what a plugin contains and where its MCP servers are offered.
    Show {
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Fetch a plugin again from where it came from. MCP servers that now start
    /// differently are paused until you review and resume them.
    Update {
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Turn a plugin on: its skills and offered MCP servers apply again.
    Enable {
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Turn a plugin off: its skills and MCP servers stop applying (settings kept).
    Disable {
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Remove a plugin, its files and the MCP servers it offered.
    Remove {
        name: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

pub(super) async fn run_plugin(command: PluginCommand) -> Result<()> {
    use proofkin::plugins::{Inspection, Source, display_source, fetch, inspect};
    use proofkin::workers::follow;
    let print_changes = |lines: &[String]| {
        for line in lines {
            println!("  {line}");
        }
    };
    match command {
        PluginCommand::Add {
            source,
            plugin,
            sha256,
            rename,
            profile,
        } => {
            let profile = Profile::open(&profile.name)?;
            let store = profile.plugins();
            let creds = profile.github().ok();
            let parsed = Source::parse(&source)?.with_sha256(sha256.as_deref())?;
            let fetched = fetch(&parsed, &store.staging(), creds.as_ref()).await?;
            let entry = match inspect(&fetched.root)? {
                Inspection::Plugin(_) if plugin.is_some() => {
                    let shown = display_source(&source);
                    bail!("{shown} is a plugin, not a marketplace: leave out --plugin")
                }
                Inspection::Plugin(_) => None,
                Inspection::Marketplace { name, plugins } => {
                    let Some(pick) = plugin else {
                        println!("{source} is the marketplace '{name}'. Its plugins:");
                        for e in &plugins {
                            println!("  {:<24} {}", e.name, e.description);
                        }
                        bail!("pick one: proofkin plugin add {source} --plugin NAME");
                    };
                    let entry = plugins
                        .iter()
                        .find(|e| e.name == pick)
                        .with_context(|| format!("marketplace '{name}' has no plugin '{pick}'"))?;
                    Some(
                        fetched
                            .entry(entry, &store.staging(), creds.as_ref())
                            .await?,
                    )
                }
            };
            let installed = store.install(entry.as_ref().unwrap_or(&fetched), rename.as_deref())?;
            print_plugin(&installed, &profile)?;
            println!(
                "\nprofile '{}': imported plugin '{}'. Nothing in it ran.",
                profile.name, installed.name
            );
            if let Some((server, _)) = installed.mcp.iter().next() {
                println!(
                    "Offer its MCP servers in a shared folder: proofkin mcp add <folder> {server} --plugin {} [--set NAME=VALUE]",
                    installed.name
                );
            }
        }
        PluginCommand::Discover {
            intent,
            types,
            top,
            profile,
        } => {
            use proofkin::workiq::{catalog::Catalog, context::client_for_profile};
            if intent.trim().is_empty() || intent.chars().count() > 1_000 {
                bail!("intent must be 1 to 1,000 characters and not blank");
            }
            let profile = Profile::open(&profile.name)?;
            let client = client_for_profile(&profile)?;
            let types: Vec<&str> = types.into_iter().map(CatalogType::media_type).collect();
            let catalog = Catalog::read(&client.discover(&intent, &types, top).await?)?;
            print!("{}", catalog.listing(&intent, &profile.name));
        }
        PluginCommand::List { profile } => {
            let profile = Profile::open(&profile.name)?;
            let plugins = profile.plugins().list()?;
            if plugins.is_empty() {
                println!(
                    "profile '{}' has no plugins: proofkin plugin add <source>",
                    profile.name
                );
            }
            for p in plugins {
                println!(
                    "  {:<20} {:<10} {:<4} {} skills, {} MCP servers  {}",
                    p.name,
                    if p.version.is_empty() {
                        "-"
                    } else {
                        &p.version
                    },
                    if p.enabled { "on" } else { "off" },
                    p.skills.len(),
                    p.mcp.len(),
                    display_source(&p.source)
                );
            }
        }
        PluginCommand::Show { name, profile } => {
            let profile = Profile::open(&profile.name)?;
            print_plugin(&profile.plugins().get(&name)?, &profile)?;
        }
        PluginCommand::Update { name, profile } => {
            let profile = Profile::open(&profile.name)?;
            let store = profile.plugins();
            let old = store.get(&name)?;
            let creds = profile.github().ok();
            let fetched = fetch(
                &Source::parse(&old.source)?,
                &store.staging(),
                creds.as_ref(),
            )
            .await?;
            let ((plugin, changes), _, followed) =
                follow::update_shares(&profile, |shares| store.update(&name, &fetched, shares))?;
            println!(
                "profile '{}': updated plugin '{}':",
                profile.name, plugin.name
            );
            print_changes(&changes.lines);
            print_followed(&profile, &followed);
        }
        PluginCommand::Enable { name, profile } => set_plugin_enabled(&name, &profile.name, true)?,
        PluginCommand::Disable { name, profile } => {
            set_plugin_enabled(&name, &profile.name, false)?
        }
        PluginCommand::Remove { name, profile } => {
            let profile = Profile::open(&profile.name)?;
            let store = profile.plugins();
            let (changes, _, followed) =
                follow::update_shares(&profile, |shares| store.remove(&name, shares))?;
            println!("profile '{}': removed plugin '{name}'", profile.name);
            print_changes(&changes.lines);
            print_followed(&profile, &followed);
        }
    }
    Ok(())
}

fn set_plugin_enabled(name: &str, profile: &str, enabled: bool) -> Result<()> {
    use proofkin::workers::follow;
    let profile = Profile::open(profile)?;
    let store = profile.plugins();
    let (changes, _, followed) =
        follow::update_shares(&profile, |shares| store.set_enabled(name, enabled, shares))?;
    println!(
        "profile '{}': plugin '{name}' is {}",
        profile.name,
        if enabled {
            "on"
        } else {
            "off: its skills and MCP servers no longer apply"
        }
    );
    for line in changes.lines {
        println!("  {line}");
    }
    print_followed(&profile, &followed);
    Ok(())
}

/// Prints what plugin `p` contains and where its MCP servers are offered.
fn print_plugin(p: &proofkin::plugins::Plugin, profile: &Profile) -> Result<()> {
    println!(
        "{} {}({}, {})",
        p.name,
        if p.version.is_empty() {
            String::new()
        } else {
            format!("{} ", p.version)
        },
        p.format,
        if p.enabled { "on" } else { "off" }
    );
    if !p.description.is_empty() {
        println!("  {}", p.description);
    }
    println!(
        "  from {}{}",
        proofkin::plugins::display_source(&p.source),
        p.commit
            .as_deref()
            .map(|c| format!(" at {}", &c[..c.len().min(12)]))
            .unwrap_or_default()
    );
    if !p.skills.is_empty() {
        println!("  skills (use with skill=NAME in a plan step):");
        for s in &p.skills {
            println!("    {:<24} {}", s.name, s.description);
        }
    }
    if !p.agents.is_empty() {
        println!("  agents (use with agent=NAME in a plan step):");
        for a in &p.agents {
            println!("    {:<24} {}", a.name, a.description);
            for (what, names) in [("skills", &a.skills), ("MCP servers", &a.mcp)] {
                if !names.is_empty() {
                    println!("    {:<24} {what}: {}", "", names.join(", "));
                }
            }
        }
    }
    if !p.mcp.is_empty() {
        let shares = profile.shares()?;
        println!(
            "  MCP servers (offer one with: mcp add <folder> <name> --plugin {}):",
            p.name
        );
        for (name, t) in &p.mcp {
            println!("    {:<24} {}", name, t.describe());
            if !t.inputs.is_empty() {
                let needs: Vec<String> = t
                    .inputs
                    .iter()
                    .map(|i| {
                        format!(
                            "{}{}{}",
                            i.name,
                            if i.secret { " (secret)" } else { "" },
                            i.default
                                .as_deref()
                                .map(|d| format!(" [default {d}]"))
                                .unwrap_or_default()
                        )
                    })
                    .collect();
                println!("    {:<24} needs: {}", "", needs.join(", "));
            }
            for share in &shares.shares {
                for (offered, def) in &share.mcp {
                    if def
                        .from
                        .as_ref()
                        .is_some_and(|f| f.plugin == p.name && &f.server == name)
                    {
                        println!(
                            "    {:<24} offered in '{}' as {offered}{}",
                            "",
                            share.name,
                            if def.paused { " (paused)" } else { "" }
                        );
                    }
                }
            }
        }
    }
    for note in &p.notes {
        println!("  note: {note}");
    }
    Ok(())
}
