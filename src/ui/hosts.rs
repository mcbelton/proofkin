//! Host names the owner lets the web UI answer besides `127.0.0.1` and `localhost`
//! (`proofkin ui hosts`), so a private tunnel such as a Microsoft Dev Tunnel can reach it.
//! Each is one exact host name with an optional port: no wildcards, IP addresses or ranges.
//! The server still listens on 127.0.0.1 only, every tab still needs the link or a session,
//! and other agents' endpoints (MCP, A2A, the agent card) never answer on these hosts.

use anyhow::{Result, bail};
use axum::Json;
use axum::extract::{Path, State};
use serde_json::{Value, json};

use super::{ApiError, AppState, Shared, bad_request};
use crate::profile::ProfileConfig;

const EXAMPLE: &str = "abc123-7420.usw2.devtunnels.ms";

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

impl Shared {
    /// Whether `host` (a request's `Host`) is one the profile allows for the web UI.
    pub(super) fn ui_host_allowed(&self, host: &str) -> bool {
        allows(&self.ui_hosts.lock().unwrap(), host)
    }

    /// The allowed hosts now: the CLI changes them while the agent runs. Pages show a change.
    pub(super) fn refresh_ui_hosts(&self) {
        let Ok(profile) = self.info.profile.reload() else {
            return;
        };
        let fresh = allowed(&profile.config);
        let changed = {
            let mut hosts = self.ui_hosts.lock().unwrap();
            let changed = *hosts != fresh;
            *hosts = fresh;
            changed
        };
        if changed {
            self.broadcast_me();
        }
    }

    pub(super) fn ui_hosts(&self) -> Vec<String> {
        self.ui_hosts.lock().unwrap().clone()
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
    Ok(Json(json!({ "ui_hosts": s.ui_hosts() })))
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
}
