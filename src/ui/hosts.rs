//! Host names the owner lets the web UI answer besides `127.0.0.1` and `localhost`
//! (`proofkin ui hosts`), so a private tunnel such as a Microsoft Dev Tunnel can reach it.
//! Each is one exact host name with an optional port: no wildcards, IP addresses or ranges.
//! The server still listens on 127.0.0.1 only, and other agents' endpoints (MCP, A2A, the
//! agent card) never answer on these hosts. A tab at one signs in with GitHub (see
//! [`super::github_sign_in`]) as an account the profile allows, unless the host was added with
//! `--no-github-sign-in`: then the link or a session made with it opens it, as on this
//! computer.

use anyhow::{Result, bail};
use axum::Json;
use axum::extract::{Path, State};
use serde_json::{Value, json};

use super::{ApiError, AppState, Shared, bad_request};
use crate::profile::{Profile, ProfileConfig};

const EXAMPLE: &str = "abc123-7420.usw2.devtunnels.ms";
const CLIENT_ID_EXAMPLE: &str = "Ov23liAbCdEf12345678";

/// `text` as a host the web UI may answer: a host name, lowercase, with an optional port.
pub fn parse(text: &str) -> Result<String> {
    let text = text.trim();
    let host = text.to_ascii_lowercase();
    if host.is_empty() {
        bail!("give a host name, such as {EXAMPLE}");
    }
    if host.contains("://") {
        bail!("'{text}' is a URL: give only its host name, such as {EXAMPLE}");
    }
    if host.contains('*') {
        bail!("'{text}' has a wildcard: give one exact host name, such as {EXAMPLE}");
    }
    if host.contains('/') {
        let address = host.split('/').next().unwrap_or_default();
        if !address.is_empty() && address.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
            bail!("'{text}' is an IP range: give one exact host name, such as {EXAMPLE}");
        }
        bail!("'{text}' has a path: give only a host name, such as {EXAMPLE}");
    }
    if host.starts_with('[') || host.matches(':').count() > 1 {
        bail!("'{text}' is an IP address: give a host name, such as {EXAMPLE}");
    }
    let (name, port) = match host.split_once(':') {
        Some((name, port)) => (name, Some(port)),
        None => (host.as_str(), None),
    };
    if let Some(port) = port
        && (!port.bytes().all(|b| b.is_ascii_digit()) || !matches!(port.parse::<u16>(), Ok(1..)))
    {
        bail!("'{text}' has an invalid port: give a number from 1 to 65535 after the colon");
    }
    if name.ends_with('.') {
        bail!("'{text}' ends with a dot: give the host name without it");
    }
    let labels: Vec<&str> = name.split('.').collect();
    if labels
        .last()
        .is_some_and(|last| !last.is_empty() && last.bytes().all(|b| b.is_ascii_digit()))
    {
        bail!("'{text}' is an IP address: give a host name, such as {EXAMPLE}");
    }
    let label_ok = |label: &&str| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    if name.len() > 253 || !labels.iter().all(label_ok) {
        bail!(
            "'{text}' isn't a host name: use letters, digits, hyphens and dots, such as {EXAMPLE}"
        );
    }
    if name == "localhost" {
        bail!("the web UI always answers on localhost and 127.0.0.1");
    }
    Ok(host)
}

/// The hosts a profile allows for its web UI (any that isn't a valid host is left out).
pub fn allowed(config: &ProfileConfig) -> Vec<String> {
    let mut hosts: Vec<String> = Vec::new();
    for host in config.ui_hosts.iter().filter_map(|host| parse(host).ok()) {
        if !hosts.contains(&host) {
            hosts.push(host);
        }
    }
    hosts
}

/// Whether a request's `Host` is one of `allowed`: exactly, ignoring case, with a port only
/// where one was given.
pub fn allows(allowed: &[String], host: &str) -> bool {
    allowed.iter().any(|a| a.eq_ignore_ascii_case(host))
}

/// The web UI's link (`http://127.0.0.1:PORT/#t=TOKEN`) through `host`, over HTTPS.
pub fn link_through(link: &str, host: &str) -> Option<String> {
    let (_, token) = link.split_once("/#t=")?;
    Some(format!("https://{host}/#t={token}"))
}

/// The command that makes a Dev Tunnel's port forward the `Host` and `Origin` headers
/// unchanged (it rewrites them to localhost by default): the agent's local `port`.
pub fn dev_tunnel_fix(port: &str) -> String {
    format!(
        "devtunnel port update <tunnel> -p {port} --host-header unchanged --origin-header \
         unchanged"
    )
}

/// For a Dev Tunnel's host (`<tunnel>-<port>.<region>.devtunnels.ms`): that its port must keep
/// the `Host` and `Origin` headers, and how; and what to do if its port stops passing the
/// live stream on (#1080).
pub fn dev_tunnel_hint(host: &str) -> Option<String> {
    let name = host.split(':').next().unwrap_or(host).to_ascii_lowercase();
    if !name.ends_with(".devtunnels.ms") {
        return None;
    }
    let port = name
        .split('.')
        .next()
        .and_then(|label| label.rsplit_once('-'))
        .map(|(_, port)| port)
        .filter(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
        .unwrap_or("<port>");
    Some(format!(
        "The tunnel's port must keep the Host and Origin headers: a Dev Tunnel rewrites them to \
         localhost by default, and the web UI then refuses its tabs. Run: {}\n\
         If the page says \"Live updates delayed: refreshing every 10 s\", the tunnel isn't \
         passing its live stream on, and the page reads the state every 10 seconds instead. A \
         tunnel port can wedge so: in the tab's developer tools (Network), GET \
         https://{shown}/api/state answers, but /api/events never gets response headers. Make \
         a new tunnel or port, add its host with proofkin ui hosts add <NEW_HOST>, then remove \
         this one with proofkin ui hosts remove {shown}. Each open tab uses about 5 to 7 KB/s \
         of the tunnel's monthly allowance.",
        dev_tunnel_fix(port),
        shown = host.trim().to_ascii_lowercase(),
    ))
}

/// What adding an allowed host changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostChange {
    Added,
    /// It was allowed already, with the other way to sign in.
    Changed,
    Unchanged,
}

/// Whether the allowed `host` takes the link alone (added with `--no-github-sign-in`).
pub fn link_only(config: &ProfileConfig, host: &str) -> bool {
    allows(&config.ui_hosts_link_only, host)
}

/// `text` as the client ID of a GitHub OAuth app, such as Ov23liAbCdEf12345678.
pub fn parse_client_id(text: &str) -> Result<String> {
    let id = text.trim();
    if id.len() == 40 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!(
            "that looks like a client secret: give the app's Client ID (the sign-in needs no \
             secret)"
        );
    }
    let valid = (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if !valid {
        bail!(
            "'{id}' isn't a GitHub client ID: copy the Client ID from the OAuth app's page on \
             GitHub, such as {CLIENT_ID_EXAMPLE}"
        );
    }
    Ok(id.to_owned())
}

/// `text` as a GitHub login, without a leading `@`.
pub fn parse_login(text: &str) -> Result<String> {
    let text = text.trim();
    let login = text.strip_prefix('@').unwrap_or(text);
    let valid = (1..=39).contains(&login.len())
        && !login.starts_with('-')
        && !login.ends_with('-')
        && login
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
    if !valid {
        bail!("'{text}' isn't a GitHub login: give the account's user name, such as octocat");
    }
    Ok(login.to_owned())
}

/// The GitHub accounts that may sign in to the web UI at an allowed host: the profile's own
/// on github.com (the one Proofkin uses), then those the owner added.
pub fn accounts(profile: &Profile) -> Vec<String> {
    let own = profile.github_com_user();
    let mut accounts: Vec<String> = Vec::new();
    for login in own
        .iter()
        .chain(&profile.config.ui_github_accounts)
        .filter_map(|login| parse_login(login).ok())
    {
        if !accounts
            .iter()
            .any(|kept| kept.eq_ignore_ascii_case(&login))
        {
            accounts.push(login);
        }
    }
    accounts
}

/// What a request must show to use the web UI, by the host it came through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Access {
    /// This computer, or an allowed host that takes the link alone: the link, or a session
    /// made with it.
    Link,
    /// Another allowed host: a session from a GitHub sign-in at that host by an allowed
    /// account.
    Github {
        host: String,
        client_id: String,
        accounts: Vec<String>,
    },
    /// Another allowed host while the profile has no GitHub client ID: nothing opens it.
    NoClientId { host: String },
}

/// The web UI's allowed hosts and how tabs sign in at them, as the profile last said.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Settings {
    hosts: Vec<String>,
    link_only: Vec<String>,
    client_id: Option<String>,
    accounts: Vec<String>,
}

impl Settings {
    pub(super) fn of(profile: &Profile) -> Self {
        let config = &profile.config;
        let hosts = allowed(config);
        let link_only = hosts
            .iter()
            .filter(|host| link_only(config, host))
            .cloned()
            .collect();
        Self {
            hosts,
            link_only,
            client_id: config
                .ui_github_client_id
                .as_deref()
                .and_then(|id| parse_client_id(id).ok()),
            accounts: accounts(profile),
        }
    }

    /// What a request through `host`, an allowed host that isn't this computer, must show.
    fn access(&self, host: &str) -> Access {
        if allows(&self.link_only, host) {
            return Access::Link;
        }
        let host = host.to_ascii_lowercase();
        match &self.client_id {
            Some(client_id) => Access::Github {
                host,
                client_id: client_id.clone(),
                accounts: self.accounts.clone(),
            },
            None => Access::NoClientId { host },
        }
    }
}

impl Shared {
    /// Whether `host` (a request's `Host`) is one the profile allows for the web UI.
    pub(super) fn ui_host_allowed(&self, host: &str) -> bool {
        allows(&self.ui_hosts.lock().unwrap().hosts, host)
    }

    /// What a request through `host` (its `Host`) must show to use the web UI.
    pub(super) fn access(&self, host: &str) -> Access {
        if super::is_local_host(self, host) {
            return Access::Link;
        }
        self.ui_hosts.lock().unwrap().access(host)
    }

    /// The allowed hosts and their sign-ins now: the CLI changes them while the agent runs.
    /// Pages show a change.
    pub(super) fn refresh_ui_hosts(&self) {
        let Ok(profile) = self.info.profile.reload() else {
            return;
        };
        let fresh = Settings::of(&profile);
        let shown = {
            let mut settings = self.ui_hosts.lock().unwrap();
            let shown = settings.hosts != fresh.hosts
                || settings.link_only != fresh.link_only
                || settings.client_id.is_some() != fresh.client_id.is_some();
            *settings = fresh;
            shown
        };
        if shown {
            self.broadcast_me();
        }
    }

    pub(super) fn ui_hosts(&self) -> Vec<String> {
        self.ui_hosts.lock().unwrap().hosts.clone()
    }

    /// The allowed hosts that take the link alone.
    pub(super) fn ui_hosts_link_only(&self) -> Vec<String> {
        self.ui_hosts.lock().unwrap().link_only.clone()
    }

    /// Whether the profile has a GitHub app's client ID, without which nothing opens the web
    /// UI at the hosts that need a GitHub sign-in.
    pub(super) fn ui_github_app(&self) -> bool {
        self.ui_hosts.lock().unwrap().client_id.is_some()
    }
}

/// `DELETE /api/ui-hosts/{host}`: the web UI stops answering at `host`.
pub(super) async fn remove(
    State(s): State<AppState>,
    Path(host): Path<String>,
) -> Result<Json<Value>, ApiError> {
    if s.info.profile.remove_ui_host(&host).map_err(bad_request)? {
        s.system(
            "info",
            format!(
                "The web UI no longer answers at {}",
                host.trim().to_ascii_lowercase()
            ),
        );
    }
    s.refresh_ui_hosts();
    Ok(Json(json!({
        "ui_hosts": s.ui_hosts(),
        "ui_hosts_link_only": s.ui_hosts_link_only(),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ui_host_is_one_exact_host_name_with_an_optional_port() {
        for (text, host) in [
            (EXAMPLE, EXAMPLE),
            ("  ABC123-7420.USW2.DevTunnels.ms ", EXAMPLE),
            ("abc123.devtunnels.ms:8443", "abc123.devtunnels.ms:8443"),
            ("my-box", "my-box"),
        ] {
            assert_eq!(parse(text).unwrap(), host, "{text}");
        }
        for (text, why) in [
            ("", "give a host name"),
            ("*.devtunnels.ms", "wildcard"),
            ("abc*.devtunnels.ms", "wildcard"),
            ("https://abc123.devtunnels.ms", "is a URL"),
            ("abc123.devtunnels.ms/", "has a path"),
            ("10.0.0.0/8", "IP range"),
            ("192.168.1.20", "IP address"),
            ("192.168.1.20:7420", "IP address"),
            ("10.0.0.1-10.0.0.9", "IP address"),
            ("[::1]:7420", "IP address"),
            ("fe80::1", "IP address"),
            ("abc123.devtunnels.ms.", "ends with a dot"),
            ("abc123.devtunnels.ms:0", "invalid port"),
            ("abc123.devtunnels.ms:65536", "invalid port"),
            ("abc123.devtunnels.ms:", "invalid port"),
            ("abc123.devtunnels.ms:+80", "invalid port"),
            ("abc_123.devtunnels.ms", "isn't a host name"),
            ("abc..devtunnels.ms", "isn't a host name"),
            ("-abc.devtunnels.ms", "isn't a host name"),
            ("user@abc.devtunnels.ms", "isn't a host name"),
            ("localhost:7420", "always answers"),
        ] {
            let error = parse(text).unwrap_err().to_string();
            assert!(error.contains(why), "{text}: {error}");
        }
    }

    #[test]
    fn an_allowed_host_matches_exactly_ignoring_case_and_only_with_its_own_port() {
        let hosts = vec![EXAMPLE.to_owned(), "box.example.com:8443".to_owned()];
        for host in [
            EXAMPLE,
            "ABC123-7420.usw2.DEVTUNNELS.MS",
            "box.example.com:8443",
        ] {
            assert!(allows(&hosts, host), "{host}");
        }
        for host in [
            "xyz789-7420.usw2.devtunnels.ms",
            "abc123-7420.usw2.devtunnels.ms:443",
            "abc123-7420.usw2.devtunnels.ms.",
            "devtunnels.ms",
            "box.example.com",
            "box.example.com:443",
            "",
        ] {
            assert!(!allows(&hosts, host), "{host}");
        }
        let config = ProfileConfig {
            ui_hosts: vec![
                "*.devtunnels.ms".into(),
                EXAMPLE.into(),
                "box.example.com".into(),
                EXAMPLE.to_uppercase(),
            ],
            ..ProfileConfig::default()
        };
        assert_eq!(
            allowed(&config),
            vec![EXAMPLE.to_owned(), "box.example.com".to_owned()]
        );
        assert_eq!(
            link_through("http://127.0.0.1:7420/#t=abc", EXAMPLE).unwrap(),
            format!("https://{EXAMPLE}/#t=abc")
        );
    }

    #[test]
    fn a_dev_tunnel_host_gets_the_hint_to_keep_its_host_and_origin_headers() {
        let hint = dev_tunnel_hint(EXAMPLE).unwrap();
        assert!(
            hint.contains(
                "devtunnel port update <tunnel> -p 7420 --host-header unchanged \
                 --origin-header unchanged"
            ),
            "{hint}"
        );
        let hint = dev_tunnel_hint("MyBox.euw.DevTunnels.ms:443").unwrap();
        assert!(hint.contains("-p <port> --host-header unchanged"), "{hint}");
        // And what to do about a port that holds the live stream back (#1080).
        for part in [
            "Live updates delayed: refreshing every 10 s",
            "GET https://mybox.euw.devtunnels.ms:443/api/state answers",
            "/api/events never gets response headers",
            "proofkin ui hosts add <NEW_HOST>",
            "proofkin ui hosts remove mybox.euw.devtunnels.ms:443.",
            "5 to 7 KB/s",
        ] {
            assert!(hint.contains(part), "{part}: {hint}");
        }
        for host in [
            "box.example.com",
            "devtunnels.ms",
            "abc-7420.devtunnels.ms.evil",
        ] {
            assert_eq!(dev_tunnel_hint(host), None, "{host}");
        }
    }

    #[test]
    fn a_host_needs_a_github_sign_in_by_an_allowed_account_unless_added_to_take_the_link() {
        let home = tempfile::tempdir().unwrap();
        let mut profile = Profile::open_in(home.path(), "boss").unwrap();
        profile.config.ui_hosts = vec![EXAMPLE.into(), "box.example.com".into()];
        profile.config.ui_hosts_link_only = vec!["BOX.example.com".into()];
        profile.config.ui_github_accounts = vec!["@bob".into(), "Bob".into(), "not a login".into()];
        let settings = Settings::of(&profile);
        assert_eq!(settings.access("box.example.com"), Access::Link);
        assert_eq!(
            settings.access(&EXAMPLE.to_uppercase()),
            Access::NoClientId {
                host: EXAMPLE.into()
            }
        );

        profile.config.ui_github_client_id = Some(CLIENT_ID_EXAMPLE.into());
        assert_eq!(
            Settings::of(&profile).access(EXAMPLE),
            Access::Github {
                host: EXAMPLE.into(),
                client_id: CLIENT_ID_EXAMPLE.into(),
                accounts: vec!["bob".into()],
            }
        );

        for (text, login) in [("octocat", "octocat"), (" @Mona-Lisa_2 ", "Mona-Lisa_2")] {
            assert_eq!(parse_login(text).unwrap(), login);
        }
        for text in [
            "",
            "@",
            "-mona",
            "mona-",
            "mona lisa",
            "a/b",
            &"x".repeat(40),
        ] {
            assert!(parse_login(text).is_err(), "{text}");
        }
        assert_eq!(parse_client_id(" Iv1.abc_DEF-9 ").unwrap(), "Iv1.abc_DEF-9");
        let secret = "0123456789abcdef0123456789abcdef01234567";
        let error = parse_client_id(secret).unwrap_err().to_string();
        assert!(error.contains("client secret"), "{error}");
        for text in ["", "has space", "https://github.com/x", &"x".repeat(65)] {
            assert!(parse_client_id(text).is_err(), "{text}");
        }
    }
}
