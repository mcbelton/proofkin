//! Self-hosted relays and lookup (#1205): a profile can name iroh relay servers and an
//! iroh lookup service (an `iroh-dns-server`) of its own. Its agents then use those instead
//! of n0's public relays and lookup, and never contact n0's services: endpoint ids and
//! addresses stay on the organization's servers. Without them, an agent on the internet
//! uses n0's, as before.

use anyhow::{Context, Result, bail, ensure};
use iroh::address_lookup::{AddrFilter, DnsAddressLookup, PkarrPublisher, PkarrResolver};
use iroh::dns::DnsResolver;
use iroh::endpoint::{Builder, presets};
use iroh::{Endpoint, RelayMode, RelayUrl};
use serde::{Deserialize, Serialize};

use crate::agent::Network;

/// The relay and lookup servers a profile runs itself.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkServices {
    /// Relay servers (`iroh-relay`), e.g. `https://relay.corp.example`. None, with a
    /// lookup set: no relays, peers connect directly.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub relays: Vec<String>,
    /// The lookup service's pkarr URL (`iroh-dns-server`), e.g.
    /// `https://dns.corp.example/pkarr`: agents publish their addresses there and look up
    /// peers by endpoint id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lookup: Option<String>,
    /// The lookup service's DNS domain, e.g. `dns.corp.example`: peers are also looked up
    /// with DNS queries for `_iroh.<id>.<domain>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lookup_domain: Option<String>,
}

impl NetworkServices {
    /// Whether it names none: the agent uses n0's relays and lookup.
    pub fn is_empty(&self) -> bool {
        self.relays.is_empty() && self.lookup.is_none() && self.lookup_domain.is_none()
    }

    /// Whether an agent on the internet has relays: n0's or its own.
    pub fn has_relays(&self) -> bool {
        self.is_empty() || !self.relays.is_empty()
    }

    /// Checks each URL and the domain; says which one is wrong.
    pub fn validate(&self) -> Result<()> {
        self.relay_urls()?;
        self.lookup_url()?;
        if let Some(domain) = &self.lookup_domain {
            let name = domain.trim_end_matches('.');
            ensure!(
                !name.is_empty()
                    && name.split('.').all(|label| {
                        !label.is_empty()
                            && label
                                .bytes()
                                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
                    }),
                "the lookup domain {domain:?} is not a DNS name (e.g. dns.corp.example)"
            );
        }
        Ok(())
    }

    fn relay_urls(&self) -> Result<Vec<RelayUrl>> {
        self.relays
            .iter()
            .map(|relay| {
                web_url(relay, "relay")?;
                relay
                    .parse::<RelayUrl>()
                    .with_context(|| format!("the relay {relay:?} is not a URL"))
            })
            .collect()
    }

    fn lookup_url(&self) -> Result<Option<reqwest::Url>> {
        self.lookup
            .as_deref()
            .map(|lookup| web_url(lookup, "lookup service"))
            .transpose()
    }

    /// What it names, in words (`proofkin network show`, `proofkin doctor`).
    pub fn describe(&self) -> String {
        if self.is_empty() {
            return "n0's public relays and lookup (dns.iroh.link)".into();
        }
        let relays = if self.relays.is_empty() {
            "no relays".to_owned()
        } else {
            format!("relays {}", self.relays.join(", "))
        };
        let lookup = match (&self.lookup, &self.lookup_domain) {
            (None, None) => "no lookup (peers are reached at their tickets' addresses)".into(),
            (Some(url), None) => format!("lookup {url}"),
            (None, Some(domain)) => format!("lookup by DNS in {domain}"),
            (Some(url), Some(domain)) => format!("lookup {url} and by DNS in {domain}"),
        };
        format!("self-hosted: {relays}; {lookup}")
    }
}

fn web_url(text: &str, what: &str) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(text)
        .with_context(|| format!("the {what} {text:?} is not a URL (e.g. https://host)"))?;
    if !matches!(url.scheme(), "https" | "http") || url.host_str().is_none() {
        bail!("the {what} {text:?} is not an http or https URL");
    }
    Ok(url)
}

/// The endpoint builder for an agent on `network` with `services`, and `dns` as its DNS
/// resolver (the system's when none). On the internet with services set, it uses only them:
/// no n0 relay, pkarr server or DNS origin. Without them, n0's (the `N0` preset). On a local
/// network, neither: direct addresses only.
pub fn endpoint_builder(
    network: Network,
    services: &NetworkServices,
    dns: Option<DnsResolver>,
) -> Result<Builder> {
    let mut builder = match network {
        Network::Local => Endpoint::builder(presets::Minimal),
        Network::Internet if services.is_empty() => Endpoint::builder(presets::N0),
        Network::Internet => {
            let relays = services.relay_urls()?;
            let mut builder =
                Endpoint::builder(presets::Minimal).relay_mode(if relays.is_empty() {
                    RelayMode::Disabled
                } else {
                    RelayMode::custom(relays)
                });
            if let Some(url) = services.lookup_url()? {
                // The organization's own server: it may keep direct addresses too, so peers
                // on its network find each other without a relay.
                builder = builder
                    .address_lookup(
                        PkarrPublisher::builder(url.clone()).addr_filter(AddrFilter::unfiltered()),
                    )
                    .address_lookup(PkarrResolver::builder(url));
            }
            if let Some(domain) = &services.lookup_domain {
                builder = builder.address_lookup(DnsAddressLookup::builder(domain.clone()));
            }
            builder
        }
    };
    if let Some(dns) = dns {
        builder = builder.dns_resolver(dns);
    }
    Ok(builder)
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use iroh::dns::{BoxIter, DnsError, Resolver, TxtRecordData};
    use iroh::{EndpointAddr, SecretKey};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;
    use crate::agent::{Agent, AgentConfig};
    use crate::llm::Access;
    use crate::trust::TrustedPeer;

    type Lookup<T> =
        std::pin::Pin<Box<dyn std::future::Future<Output = Result<BoxIter<T>, DnsError>> + Send>>;

    /// A DNS resolver that keeps every name it is asked for and finds none, so nothing
    /// looked up through it is ever contacted.
    #[derive(Debug, Clone, Default)]
    struct RecordingDns(Arc<Mutex<Vec<String>>>);

    impl RecordingDns {
        fn record<T: 'static>(&self, host: String) -> Lookup<T> {
            self.0.lock().unwrap().push(host);
            Box::pin(async { Ok(Box::new(std::iter::empty()) as BoxIter<T>) })
        }

        fn names(&self) -> Vec<String> {
            self.0.lock().unwrap().clone()
        }
    }

    impl Resolver for RecordingDns {
        fn lookup_ipv4(&self, host: String) -> Lookup<Ipv4Addr> {
            self.record(host)
        }

        fn lookup_ipv6(&self, host: String) -> Lookup<Ipv6Addr> {
            self.record(host)
        }

        fn lookup_txt(&self, host: String) -> Lookup<TxtRecordData> {
            self.record(host)
        }

        fn clear_cache(&self) {}

        fn reset(&self) -> Box<dyn Resolver> {
            Box::new(self.clone())
        }
    }

    /// A web server that answers 404 to everything and keeps each request's first line.
    struct FakeServer {
        addr: SocketAddr,
        requests: Arc<Mutex<Vec<String>>>,
    }

    impl FakeServer {
        async fn start() -> Self {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let requests = Arc::new(Mutex::new(Vec::new()));
            let seen = requests.clone();
            tokio::spawn(async move {
                while let Ok((mut stream, _)) = listener.accept().await {
                    let seen = seen.clone();
                    tokio::spawn(async move {
                        let mut buf = vec![0; 2048];
                        let n = stream.read(&mut buf).await.unwrap_or(0);
                        let text = String::from_utf8_lossy(&buf[..n]);
                        seen.lock()
                            .unwrap()
                            .push(text.lines().next().unwrap_or_default().to_owned());
                        let _ = stream
                            .write_all(
                                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            )
                            .await;
                    });
                }
            });
            Self { addr, requests }
        }

        fn requests(&self) -> Vec<String> {
            self.requests.lock().unwrap().clone()
        }
    }

    fn peer(id: iroh::EndpointId) -> TrustedPeer {
        TrustedPeer {
            name: "laptop".into(),
            id,
            addrs: Default::default(),
            can_delegate: true,
            can_upgrade: false,
            can_control: false,
            paused: false,
            tasks_per_hour: 10,
            access: Access::ReadOnly,
            shares: Vec::new(),
            m365: None,
            own: false,
            github: None,
            agents: Vec::new(),
        }
    }

    /// Starts an agent on the internet with `services` and `dns`, and dials a peer known
    /// only by its endpoint id (so it must be looked up).
    async fn dial_by_id(services: NetworkServices, dns: &RecordingDns) -> Agent {
        let peer_id = SecretKey::generate().public();
        let mut config = AgentConfig::new("boss", SecretKey::generate());
        config.network = Network::Internet;
        config.services = services;
        config.dns_resolver = Some(DnsResolver::custom(dns.clone()));
        config.trust.allow(peer(peer_id));
        let (agent, _events) = Agent::bind(config).await.unwrap();
        let dialing = agent.clone();
        tokio::spawn(async move {
            let _ = tokio::time::timeout(
                Duration::from_secs(20),
                dialing.connect(EndpointAddr::new(peer_id)),
            )
            .await;
        });
        agent
    }

    async fn wait_until(mut done: impl FnMut() -> bool) -> bool {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while !done() {
            if tokio::time::Instant::now() > deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        true
    }

    /// #1205: with self-hosted relays and lookup set, the agent connects to its relay,
    /// looks peers up at its lookup service (over HTTP and by DNS in its domain), and never
    /// looks up any of n0's hosts (every name it resolves goes through the recording
    /// resolver, which finds none, so no n0 server is contacted).
    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_with_self_hosted_relays_and_lookup_uses_them_and_never_n0s() {
        let relay = FakeServer::start().await;
        let lookup = FakeServer::start().await;
        let dns = RecordingDns::default();
        let services = NetworkServices {
            relays: vec![format!("http://{}", relay.addr)],
            lookup: Some(format!("http://{}/pkarr", lookup.addr)),
            lookup_domain: Some("dns.corp.example".into()),
        };
        services.validate().unwrap();
        let agent = dial_by_id(services, &dns).await;

        let used = wait_until(|| {
            !relay.requests().is_empty()
                && lookup
                    .requests()
                    .iter()
                    .any(|r| r.starts_with("GET /pkarr/"))
                && dns.names().iter().any(|n| n.contains("dns.corp.example"))
        })
        .await;
        // Long enough for any n0 default to show up too.
        tokio::time::sleep(Duration::from_secs(2)).await;
        agent.shutdown().await;
        assert!(
            used,
            "relay: {:?}, lookup: {:?}, dns: {:?}",
            relay.requests(),
            lookup.requests(),
            dns.names()
        );
        let names = dns.names();
        assert!(
            !names
                .iter()
                .any(|n| n.contains("iroh.link") || n.contains("n0.computer")),
            "{names:?}"
        );
    }

    /// The control: without self-hosted services the agent looks up n0's relay and lookup
    /// hosts (iroh.link) through the same resolver, as it always has, so the test above
    /// would see them if they were used.
    #[tokio::test(flavor = "multi_thread")]
    async fn without_self_hosted_services_an_agent_looks_up_n0s_relays_and_lookup() {
        let dns = RecordingDns::default();
        let agent = dial_by_id(NetworkServices::default(), &dns).await;
        let n0 = wait_until(|| dns.names().iter().any(|n| n.contains("iroh.link"))).await;
        agent.shutdown().await;
        assert!(n0, "{:?}", dns.names());
    }

    #[test]
    fn self_hosted_services_must_be_web_urls_and_a_dns_domain() {
        let services = |relay: &str, lookup: &str, domain: &str| NetworkServices {
            relays: vec![relay.into()],
            lookup: Some(lookup.into()),
            lookup_domain: Some(domain.into()),
        };
        services(
            "https://relay.corp.example",
            "https://dns.corp.example/pkarr",
            "dns.corp.example",
        )
        .validate()
        .unwrap();
        let said = |s: NetworkServices| format!("{:#}", s.validate().unwrap_err());
        assert!(said(services("relay.corp.example", "https://d/pkarr", "d")).contains("the relay"),);
        assert!(
            said(services("https://r", "ftp://d/pkarr", "d")).contains("not an http or https URL"),
        );
        assert!(said(services("https://r", "https://d/pkarr", "a..b")).contains("DNS name"));
        assert_eq!(
            NetworkServices::default().describe(),
            "n0's public relays and lookup (dns.iroh.link)"
        );
    }
}
