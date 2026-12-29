//! The model and reasoning effort plans are drafted at when a request names none (#4403), kept
//! in the profile apart from the defaults its tasks run at ([`crate::models`]), whose policy
//! (the allowed models and efforts) still applies.

use std::num::NonZeroU64;
use std::time::Duration;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::{TRY_LIMIT, provider_for};
use crate::llm::Provider;
use crate::models::{ModelChoice, check_effort, check_name, choice, fit_effort};
use crate::profile::Profile;

/// The reasoning effort plans are drafted at until the owner saves another.
pub const EFFORT: &str = "high";

/// What the owner saved, in `profile.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftDefaults {
    /// The provider `model` was saved for: a draft on another provider doesn't take it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<Provider>,
    /// None: the profile's default for the provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// None: [`EFFORT`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// How many seconds each try of a draft may take, set by hand: it can only shorten
    /// [`TRY_LIMIT`]. None: [`TRY_LIMIT`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub try_secs: Option<NonZeroU64>,
}

impl DraftDefaults {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// `model` (none or blank: the profile's default) and `effort` as `profile` can save them:
    /// refused if the effort isn't one, or the profile doesn't allow either on the provider
    /// that drafts its plans.
    pub fn checked(profile: &Profile, model: Option<&str>, effort: &str) -> Result<Self> {
        check_effort(effort)?;
        let effort = effort.trim().to_ascii_lowercase();
        let model = model.map(str::trim).filter(|m| !m.is_empty());
        let provider = match provider_for(profile, None) {
            Ok(provider) => Some(provider),
            // Only a model needs a provider to be checked against.
            Err(e) if model.is_some() => return Err(e),
            Err(_) => None,
        };
        if let Some(provider) = provider {
            let choice = choice(&profile.models(), provider);
            choice.pick_effort(Some(&effort))?;
            if let Some(model) = model {
                check_name(model)?;
                choice.pick(Some(model))?;
            }
        }
        Ok(Self {
            provider: provider.filter(|_| model.is_some()),
            model: model.map(str::to_owned),
            effort: Some(effort),
            try_secs: profile.config.plan_drafting.try_secs,
        })
    }

    /// How long each try of a draft may take.
    pub(super) fn try_limit(&self) -> Duration {
        self.try_secs.map_or(TRY_LIMIT, |secs| {
            Duration::from_secs(secs.get()).min(TRY_LIMIT)
        })
    }

    /// The model a draft on `provider` that names none takes (none: the default of `choice`,
    /// the profile's settings for it). A saved one the owner no longer allows isn't used.
    pub(super) fn model_on(&self, provider: Provider, choice: &ModelChoice) -> Option<&str> {
        self.model
            .as_deref()
            .filter(|model| self.provider == Some(provider) && choice.allows(model))
    }

    /// The effort a draft that names none takes, as near as `choice` allows (none: it allows
    /// no effort known here).
    pub(super) fn effort_on(&self, choice: &ModelChoice) -> Option<String> {
        let effort = self.saved_effort();
        if choice.efforts.is_empty() {
            Some(effort.to_owned())
        } else {
            fit_effort(effort, &choice.efforts)
        }
    }

    fn saved_effort(&self) -> &str {
        self.effort
            .as_deref()
            .filter(|effort| check_effort(effort).is_ok())
            .unwrap_or(EFFORT)
    }

    /// The model (none: the profile's default) and effort that a draft of `profile` naming
    /// neither takes now; as saved while it is signed in to no provider.
    pub fn in_use(profile: &Profile) -> (Option<String>, String) {
        if let Ok(provider) = provider_for(profile, None) {
            return Self::in_use_on(profile, provider);
        }
        let saved = &profile.config.plan_drafting;
        (saved.model.clone(), saved.saved_effort().to_owned())
    }

    /// [`Self::in_use`] for a draft on `provider`.
    pub fn in_use_on(profile: &Profile, provider: Provider) -> (Option<String>, String) {
        let saved = &profile.config.plan_drafting;
        let choice = choice(&profile.models(), provider);
        (
            saved.model_on(provider, &choice).map(str::to_owned),
            saved
                .effort_on(&choice)
                .unwrap_or_else(|| saved.saved_effort().to_owned()),
        )
    }
}
