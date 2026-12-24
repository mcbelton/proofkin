//! Automatic releases (#3615), kept with each linked repository's merge settings.

use std::num::NonZeroU32;

use anyhow::{Result, ensure};
use serde::{Deserialize, Deserializer, Serialize};

use super::{By, Store, audit_repo};
use crate::Profile;
use crate::github::Repo;
use crate::repo_account::RepoHost;
use crate::schedule::When;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Trigger {
    After(NonZeroU32),
    #[default]
    AfterSet,
    /// As soon as a P0 or P1 item merges.
    Urgent,
    /// A plan schedule in the boss's local time.
    Schedule(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    pub enabled: bool,
    pub trigger: Trigger,
    /// Empty means follow the default branch's protection rules, not skip checks.
    pub workflows: Vec<String>,
}

impl Settings {
    pub(super) fn is_default(&self) -> bool {
        self == &Self::default()
    }

    pub fn read(profile: &Profile, repo: &Repo) -> Result<Self> {
        Ok(Store::read(&profile.dir, repo)?.release_auto)
    }
}

/// Only the fields the owner supplied change, under the repository store's lock.
#[derive(Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    #[serde(default, deserialize_with = "supplied")]
    pub enabled: Option<bool>,
    #[serde(default, deserialize_with = "supplied")]
    pub trigger: Option<Trigger>,
    #[serde(default, deserialize_with = "supplied")]
    pub workflows: Option<Vec<String>>,
}

// An omitted field keeps its old value; an explicit null is not a valid setting.
fn supplied<'de, T: Deserialize<'de>, D: Deserializer<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

impl Change {
    pub fn save(self, profile: &Profile, repo: &Repo, by: &By, from: &str) -> Result<Settings> {
        ensure!(self != Self::default(), "say enabled, trigger or workflows");
        ensure!(
            self.enabled != Some(true) || RepoHost::of_host(&repo.host) == RepoHost::Github,
            "automatic releases need a GitHub repository"
        );
        if self.enabled == Some(true) {
            crate::release_publish::check_target(&repo.slug)?;
        }
        if let Some(Trigger::Schedule(when)) = &self.trigger {
            When::parse(when)?;
        }
        if let Some(names) = &self.workflows {
            for name in names {
                ensure!(
                    !name.is_empty() && name == name.trim() && !name.contains(char::is_control),
                    "workflow names can't be empty or contain outer spaces or control characters"
                );
            }
        }
        let (settings, changed) = Store::update(&profile.dir, repo, |store| {
            let old = &mut store.release_auto;
            let settings = Settings {
                enabled: self.enabled.unwrap_or(old.enabled),
                trigger: self.trigger.unwrap_or_else(|| old.trigger.clone()),
                workflows: self.workflows.unwrap_or_else(|| old.workflows.clone()),
            };
            let changed = *old != settings;
            if settings.enabled
                && (!old.enabled || old.trigger != settings.trigger)
                && store.release_flow.as_ref().is_none_or(|s| {
                    s.stage == super::release_flow::Stage::Trigger
                        || (!old.enabled && s.hold.is_some() && s.plan.is_none())
                })
            {
                store.release_flow = Some(super::release_flow::State::waiting_for_trigger());
            } else if settings.enabled
                && !old.enabled
                && let Some(flow) = &mut store.release_flow
            {
                flow.resume_publication();
            }
            *old = settings.clone();
            (settings, changed)
        })?;
        if changed {
            let state = if settings.enabled { "on" } else { "off" };
            audit_repo(
                profile,
                repo,
                by,
                &serde_json::to_string(&settings)?,
                format!(
                    "automatic releases of {} set to {state} by {} from {from}",
                    repo.slug, by.name
                ),
            );
        }
        Ok(settings)
    }
}
