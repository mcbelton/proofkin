//! How the Inbox's last look of triage went, as the panel shows it (#2564): when the model
//! couldn't triage, why and when, so a request not triaged yet says why it waits, rather than
//! that the next look triages it when that look can't. The agent saves it at each look (see
//! [`super::spawn`]), and a look that triages clears it.

use std::path::PathBuf;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::llm::Provider;
use crate::profile::Profile;
use crate::standin::StandIn;

/// The file, in the profile's Inbox folder.
const FILE: &str = "triage-status.json";
/// The longest failure kept, in characters.
const MAX_ERROR_CHARS: usize = 400;

/// How the last look of triage went.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriageStatus {
    /// Why it couldn't triage, if it couldn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<Failure>,
}

/// Why a look of triage couldn't triage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    /// When, in seconds since the Unix epoch.
    pub at: u64,
    /// Why, redacted, in a line.
    pub error: String,
    /// The provider triage runs on, if the stand-in names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<Provider>,
}

impl TriageStatus {
    /// Where `profile` keeps it.
    pub fn path(profile: &Profile) -> PathBuf {
        profile.inbox_dir().join(FILE)
    }

    /// `profile`'s: no failure when it has none yet.
    pub fn load(profile: &Profile) -> Result<Self> {
        super::super::read(&Self::path(profile))
    }

    /// Saves for `profile` how its look at `at` went: `failed`, why it couldn't triage, or
    /// `None` when it could.
    pub fn record(profile: &Profile, at: u64, failed: Option<&str>) -> Result<()> {
        let path = Self::path(profile);
        let _lock = super::super::lock(&path)?;
        let before: Self = super::super::read(&path)?;
        let status = Self {
            failed: failed.map(|error| Failure {
                at,
                error: super::super::cut(&super::super::redacted(error), MAX_ERROR_CHARS),
                provider: provider_of(profile),
            }),
        };
        let same = match (&before.failed, &status.failed) {
            (Some(was), Some(now)) => was.error == now.error && was.provider == now.provider,
            (was, now) => was.is_none() && now.is_none(),
        };
        if same {
            return Ok(());
        }
        super::super::write(&path, &status)
    }

    /// Why a request not triaged yet waits, when the Inbox `on` can't triage it at its next
    /// look: the Inbox is off, or the model triage runs on isn't signed in. `None` when the
    /// next look triages it.
    pub fn untriaged(&self, on: bool) -> Option<String> {
        if !on {
            return Some("The Inbox is off: turn on a repository's Inbox settings.".to_owned());
        }
        let failed = self.failed.as_ref().filter(|f| signed_out(&f.error))?;
        Some(match failed.provider {
            Some(provider) => format!("Triage can't run: {} isn't signed in.", named(provider)),
            None => "Triage can't run: no model provider is signed in.".to_owned(),
        })
    }
}

/// The provider `profile`'s triage runs on: the stand-in's (see [`StandIn::answerer`]).
fn provider_of(profile: &Profile) -> Option<Provider> {
    let standin = StandIn::load(&profile.standin_path()).ok()?;
    standin
        .answerer(profile)
        .ok()
        .map(|answerer| answerer.provider)
}

/// `provider` as the owner knows it.
fn named(provider: Provider) -> &'static str {
    match provider {
        Provider::Copilot => "Copilot",
        Provider::Claude => "Claude",
        Provider::Codex => "Codex",
    }
}

/// Whether `error` says the model triage runs on isn't signed in.
pub fn signed_out(error: &str) -> bool {
    let error = error.to_lowercase();
    [
        "isn't signed in",
        "not signed in",
        "rejected this profile's token",
        "not authenticated",
    ]
    .iter()
    .any(|said| error.contains(said))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed(error: &str, provider: Option<Provider>) -> TriageStatus {
        TriageStatus {
            failed: Some(Failure {
                at: 1,
                error: error.into(),
                provider,
            }),
        }
    }

    /// A request not triaged yet says the Inbox is off when it is, and that triage can't run
    /// when the model it runs on isn't signed in, naming that provider. Another failure, or
    /// none, says nothing: the next look triages it.
    #[test]
    fn a_request_not_triaged_says_why_when_triage_cant_run() {
        let off = TriageStatus::default().untriaged(false).unwrap();
        assert!(off.starts_with("The Inbox is off"), "{off}");
        assert_eq!(TriageStatus::default().untriaged(true), None);
        let rejected = "Copilot rejected this profile's token: 401";
        assert_eq!(
            failed(rejected, Some(Provider::Copilot)).untriaged(true),
            Some("Triage can't run: Copilot isn't signed in.".to_owned())
        );
        let none = "the profile isn't signed in to a provider: proofkin auth login copilot";
        assert_eq!(
            failed(none, None).untriaged(true).as_deref(),
            Some("Triage can't run: no model provider is signed in.")
        );
        let down = failed("copilot timed out after 120s", Some(Provider::Copilot));
        assert_eq!(down.untriaged(true), None);
    }

    /// The status saves a failure, redacted, and a look that triages clears it.
    #[test]
    fn a_failed_look_is_saved_and_a_good_one_clears_it() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "alice").unwrap();
        TriageStatus::record(&profile, 5, Some("Copilot rejected this profile's token")).unwrap();
        let saved = TriageStatus::load(&profile).unwrap().failed.unwrap();
        assert_eq!(
            (saved.at, saved.error.as_str()),
            (5, "Copilot rejected this profile's token")
        );
        TriageStatus::record(&profile, 9, None).unwrap();
        assert_eq!(
            TriageStatus::load(&profile).unwrap(),
            TriageStatus::default()
        );
    }
}
