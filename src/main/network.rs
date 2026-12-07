use super::*;

#[derive(Subcommand)]
pub(super) enum NetworkCommand {
    /// Show the relays and lookup the profile's agents use.
    Show {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Use self-hosted relays and lookup instead of n0's. Set what you run: with no relay,
    /// peers connect directly; with no lookup, they're reached at their tickets' addresses.
    /// Restart the profile's agent to apply it.
    #[command(after_help = "\
examples:
  proofkin network set --profile alice --relay https://relay.corp.example \\
      --lookup https://dns.corp.example/pkarr --lookup-domain dns.corp.example
  proofkin network set --profile alice --lookup https://dns.corp.example/pkarr   (no relays)")]
    Set {
        #[command(flatten)]
        profile: ProfileArg,
        /// A relay server's URL (iroh-relay), e.g. https://relay.corp.example. Repeat it for
        /// more than one.
        #[arg(long = "relay")]
        relays: Vec<String>,
        /// The lookup service's pkarr URL (iroh-dns-server), e.g.
        /// https://dns.corp.example/pkarr: agents publish their addresses there and look up
        /// peers by endpoint id.
        #[arg(long)]
        lookup: Option<String>,
        /// The lookup service's DNS domain, e.g. dns.corp.example: peers are also looked up
        /// with DNS queries for _iroh.<id>.<domain>.
        #[arg(long)]
        lookup_domain: Option<String>,
    },
    /// Go back to n0's public relays and lookup.
    Clear {
        #[command(flatten)]
        profile: ProfileArg,
    },
}

pub(super) fn run_network(command: NetworkCommand) -> Result<()> {
    let (profile, services) = match command {
        NetworkCommand::Show { profile } => {
            let profile = Profile::open(&profile.name)?;
            println!("{}", profile.network_services().describe());
            return Ok(());
        }
        NetworkCommand::Set {
            profile,
            relays,
            lookup,
            lookup_domain,
        } => {
            let services = proofkin::network::NetworkServices {
                relays,
                lookup,
                lookup_domain,
            };
            if services.is_empty() {
                bail!(
                    "name a --relay, a --lookup or a --lookup-domain (or use: proofkin network clear)"
                );
            }
            (profile, services)
        }
        NetworkCommand::Clear { profile } => (profile, Default::default()),
    };
    let profile = Profile::open(&profile.name)?;
    profile.set_network(services)?;
    println!(
        "profile '{}' now uses {}; restart its agent to apply it",
        profile.name,
        profile.reload()?.network_services().describe()
    );
    Ok(())
}
