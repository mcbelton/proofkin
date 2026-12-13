//! Approve modes, and whether a profile or its enterprise forbids automatic approvals
//! (#1209).

use super::*;
use crate::profile::Env;

/// How an agent approves a requester's pull requests in a repository.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ApproveMode {
    /// It never approves (it may still review).
    #[default]
    Off,
    /// Its owner approves or declines each request.
    Ask,
    /// It approves when every condition holds.
    Auto,
}

impl ApproveMode {
    pub fn parse(text: &str) -> Result<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "off" => Ok(Self::Off),
            "ask" => Ok(Self::Ask),
            "auto" => Ok(Self::Auto),
            _ => bail!("{text:?}: approving is off, ask or auto"),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Ask => "ask",
            Self::Auto => "auto",
        }
    }

    /// How it approves, in words: "approves automatically".
    pub fn describe(self) -> &'static str {
        match self {
            Self::Off => "doesn't approve",
            Self::Ask => "approves if its owner agrees",
            Self::Auto => "approves automatically",
        }
    }
}

/// Whether a profile allows automatic approvals (`approve auto`, #1209).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoApprove {
    /// Its owner may turn `auto` on (the default).
    #[default]
    Allowed,
    /// `auto` is refused, and where it was set, its agent asks its owner instead.
    Forbidden,
}

impl AutoApprove {
    pub fn parse(text: &str) -> Result<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "allowed" => Ok(Self::Allowed),
            "forbidden" => Ok(Self::Forbidden),
            _ => bail!("{text:?}: automatic approvals are allowed or forbidden"),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allowed => "allowed",
            Self::Forbidden => "forbidden",
        }
    }

    pub fn is_allowed(&self) -> bool {
        *self == Self::Allowed
    }
}

/// Where a setting of [`AutoApprove`] comes from, in words, and what it says: an error when
/// it can't be read.
pub type AutoSource = (String, Result<AutoApprove, String>);

/// Whether automatic approvals are forbidden for a profile (#1209), and by what.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutoPolicy {
    /// What forbids them, in words ("this profile's setting", "PROOFKIN_APPROVE_AUTO");
    /// None: allowed.
    pub forbidden_by: Option<String>,
}

impl AutoPolicy {
    /// The policy `sources` set: forbidden by the first that forbids automatic approvals or
    /// can't be read (a broken enterprise setting forbids them too); allowed only when every
    /// source allows them. An enterprise's `allowed` is a default a profile can still forbid.
    pub fn of(sources: &[AutoSource]) -> Self {
        let forbidden_by = sources.iter().find_map(|(source, value)| match value {
            Ok(AutoApprove::Allowed) => None,
            Ok(AutoApprove::Forbidden) => Some(source.clone()),
            Err(why) => Some(format!("{source}, which can't be read ({why})")),
        });
        Self { forbidden_by }
    }

    pub fn is_forbidden(&self) -> bool {
        self.forbidden_by.is_some()
    }

    /// Refuses setting `mode` when it is `auto` and automatic approvals are forbidden.
    pub fn check(&self, mode: ApproveMode) -> Result<()> {
        if mode == ApproveMode::Auto
            && let Some(by) = &self.forbidden_by
        {
            bail!("automatic approvals are forbidden by {by}: choose ask or off");
        }
        Ok(())
    }

    /// The mode that applies to a setting of `mode`: `auto` asks its owner while automatic
    /// approvals are forbidden.
    pub fn effective(&self, mode: ApproveMode) -> ApproveMode {
        match mode {
            ApproveMode::Auto if self.is_forbidden() => ApproveMode::Ask,
            mode => mode,
        }
    }
}

/// The managed settings files an enterprise may put on a machine, for every profile on it:
/// the one `PROOFKIN_MANAGED_SETTINGS` names, and the machine's own
/// (`%ProgramData%\Proofkin\managed-settings.json` on Windows,
/// `/Library/Application Support/Proofkin/managed-settings.json` on macOS,
/// `/etc/proofkin/managed-settings.json` elsewhere).
pub fn managed_settings_paths() -> Vec<PathBuf> {
    managed_settings_paths_in(&crate::profile::process_env)
}

/// [`managed_settings_paths`], with the environment `env`.
pub fn managed_settings_paths_in(env: &Env) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = crate::profile::env_setting_in(env, "MANAGED_SETTINGS")
        .map(PathBuf::from)
        .into_iter()
        .collect();
    let machine = if cfg!(windows) {
        env("ProgramData")
            .filter(|data| !data.is_empty())
            .map(|data| PathBuf::from(data).join("Proofkin"))
    } else if cfg!(target_os = "macos") {
        Some(PathBuf::from("/Library/Application Support/Proofkin"))
    } else {
        Some(PathBuf::from("/etc/proofkin"))
    };
    paths.extend(machine.map(|dir| dir.join(MANAGED_SETTINGS_FILE)));
    paths
}

/// What a managed settings file says of automatic approvals (its `approve_auto`): None when
/// it doesn't say; an error when it isn't a JSON object or its value isn't one.
pub fn managed_approve_auto(text: &[u8]) -> Option<Result<AutoApprove, String>> {
    let settings: Value = match serde_json::from_slice(text) {
        Ok(settings) => settings,
        Err(error) => return Some(Err(format!("it isn't JSON: {error}"))),
    };
    if !settings.is_object() {
        return Some(Err("it isn't a JSON object".into()));
    }
    match &settings["approve_auto"] {
        Value::Null => None,
        Value::String(value) => Some(AutoApprove::parse(value).map_err(|e| format!("{e:#}"))),
        _ => Some(Err(
            "its approve_auto isn't \"allowed\" or \"forbidden\"".into()
        )),
    }
}

/// The enterprise's settings of automatic approvals on this machine, for every profile:
/// `PROOFKIN_APPROVE_AUTO`, then the managed settings files that say (see
/// [`managed_settings_paths`]). A file that exists but can't be read counts as a setting that
/// can't be read.
pub fn enterprise_auto_sources() -> Vec<AutoSource> {
    enterprise_auto_sources_in(&crate::profile::process_env)
}

/// [`enterprise_auto_sources`], with the environment `env`.
pub fn enterprise_auto_sources_in(env: &Env) -> Vec<AutoSource> {
    let mut sources = Vec::new();
    if let Some(value) = crate::profile::env_setting_in(env, "APPROVE_AUTO") {
        let value = AutoApprove::parse(&value.to_string_lossy()).map_err(|e| format!("{e:#}"));
        sources.push(("PROOFKIN_APPROVE_AUTO".to_owned(), value));
    }
    for path in managed_settings_paths_in(env) {
        let value = match std::fs::read(&path) {
            Ok(text) => managed_approve_auto(&text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => Some(Err(error.to_string())),
        };
        if let Some(value) = value {
            sources.push((
                format!("the managed settings file {}", path.display()),
                value,
            ));
        }
    }
    sources
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_enterprise_or_profile_forbidding_auto_wins_and_a_broken_setting_forbids() {
        use ApproveMode::{Ask, Auto, Off};
        let source = |name: &str, value| (name.to_owned(), Ok(value));
        // Allowed everywhere: auto is allowed.
        let allowed = AutoPolicy::of(&[
            source("this profile's setting", AutoApprove::Allowed),
            source("PROOFKIN_APPROVE_AUTO", AutoApprove::Allowed),
        ]);
        assert!(!allowed.is_forbidden());
        assert!(allowed.check(Auto).is_ok());
        assert_eq!(allowed.effective(Auto), Auto);
        // Any source that forbids wins, named; ask and off stay allowed.
        let forbidden = AutoPolicy::of(&[
            source("this profile's setting", AutoApprove::Allowed),
            source("PROOFKIN_APPROVE_AUTO", AutoApprove::Forbidden),
        ]);
        assert_eq!(
            forbidden.forbidden_by.as_deref(),
            Some("PROOFKIN_APPROVE_AUTO")
        );
        let error = forbidden.check(Auto).unwrap_err();
        assert!(
            format!("{error}")
                .contains("automatic approvals are forbidden by PROOFKIN_APPROVE_AUTO"),
            "{error}"
        );
        assert!(forbidden.check(Ask).is_ok() && forbidden.check(Off).is_ok());
        assert_eq!(forbidden.effective(Auto), Ask);
        assert_eq!(forbidden.effective(Off), Off);
        // A setting that can't be read forbids: it fails closed.
        let broken = AutoPolicy::of(&[
            source("this profile's setting", AutoApprove::Allowed),
            (
                "the managed settings file x".to_owned(),
                Err("not JSON".to_owned()),
            ),
        ]);
        assert_eq!(
            broken.forbidden_by.as_deref(),
            Some("the managed settings file x, which can't be read (not JSON)")
        );
        // The managed settings file: its approve_auto, or nothing when it doesn't say.
        assert_eq!(
            managed_approve_auto(br#"{"approve_auto": "forbidden"}"#),
            Some(Ok(AutoApprove::Forbidden))
        );
        assert_eq!(
            managed_approve_auto(br#"{"approve_auto": "allowed", "other": 1}"#),
            Some(Ok(AutoApprove::Allowed))
        );
        assert_eq!(managed_approve_auto(br#"{"other": 1}"#), None);
        for bad in [
            &b"{not json"[..],
            b"[1]",
            br#"{"approve_auto": "sometimes"}"#,
        ] {
            assert!(
                matches!(managed_approve_auto(bad), Some(Err(_))),
                "{}",
                String::from_utf8_lossy(bad)
            );
        }
        assert_eq!(
            AutoApprove::parse("Forbidden").unwrap(),
            AutoApprove::Forbidden
        );
        assert!(AutoApprove::parse("never").is_err());
    }
}
