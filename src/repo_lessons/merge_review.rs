//! Merging only after a worker reviewed the head (#4770), kept with each linked repository's
//! merge settings and off unless its owner turned it on. [`crate::repo_settings`] says how it is
//! read and changed, and [`crate::plan`]'s merges wait for the review.
//!
//! A repository linked as several folders has one setting: a change is kept with each of them,
//! and it is on while any has it on, as one linked later starts without it.

use std::num::NonZeroU32;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use super::release_auto::supplied;
use super::{By, Store, audit_repo};
use crate::Profile;
use crate::github::{Repo, RepoStore};

/// A linked repository's setting, and how long a merge waits for a review.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub merge_after_peer_review: bool,
    pub peer_review_limit_minutes: NonZeroU32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            merge_after_peer_review: false,
            peer_review_limit_minutes: const { NonZeroU32::new(60).unwrap() },
        }
    }
}

impl Settings {
    pub(super) fn is_default(&self) -> bool {
        self == &Self::default()
    }

    pub fn read(profile: &Profile, repo: &Repo) -> Result<Self> {
        let kept = folders(profile, repo)?
            .iter()
            .map(|folder| Ok(Store::read(&profile.dir, folder)?.merge_review))
            .collect::<Result<Vec<_>>>()?;
        Ok(Self::of(&kept))
    }

    /// The one setting of a repository whose folders have `kept`.
    fn of(kept: &[Self]) -> Self {
        let on = kept.iter().find(|of| of.merge_after_peer_review);
        on.or_else(|| kept.iter().find(|of| !of.is_default()))
            .copied()
            .unwrap_or_default()
    }
}

/// The folders of `profile` linked to `repo`'s repository.
fn folders(profile: &Profile, repo: &Repo) -> Result<Vec<Repo>> {
    let mut folders = RepoStore::load(&profile.repos_path())?.repos;
    folders.retain(|folder| Store::of(folder) == Store::of(repo));
    Ok(folders)
}

/// Only the fields its owner supplied change, under the repository store's lock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    #[serde(default, deserialize_with = "supplied")]
    pub merge_after_peer_review: Option<bool>,
    #[serde(default, deserialize_with = "supplied")]
    pub peer_review_limit_minutes: Option<NonZeroU32>,
}

impl Change {
    /// Saves it, as `by` asked from `from` (the command line, the web UI), and audits what
    /// changed.
    pub fn save(self, profile: &Profile, repo: &Repo, by: &By, from: &str) -> Result<Settings> {
        ensure!(
            self != Self::default(),
            "say merge_after_peer_review or peer_review_limit_minutes"
        );
        let mut kept = Vec::new();
        let mut changed = false;
        for folder in folders(profile, repo)? {
            let (now, was) = Store::update(&profile.dir, &folder, |store| {
                let was = store.merge_review;
                store.merge_review = Settings {
                    merge_after_peer_review: self
                        .merge_after_peer_review
                        .unwrap_or(was.merge_after_peer_review),
                    peer_review_limit_minutes: self
                        .peer_review_limit_minutes
                        .unwrap_or(was.peer_review_limit_minutes),
                };
                (store.merge_review, was)
            })?;
            changed |= now != was;
            kept.push(now);
        }
        let settings = Settings::of(&kept);
        if changed {
            let what = if settings.merge_after_peer_review {
                "on"
            } else {
                "off"
            };
            let said = format!(
                "merging {} only after a worker's review turned {what}, with a limit of {} min, by \
                 {} from {from}",
                repo.slug, settings.peer_review_limit_minutes, by.name
            );
            audit_repo(profile, repo, by, "", said);
        }
        Ok(settings)
    }
}
