//! Merging only after a worker reviewed the head (#4770), off unless a repository's owner turned
//! it on. [`crate::repo_settings`] says how it is read and changed, and [`crate::plan`]'s merges
//! wait for the review.
//!
//! It has a file of its own, not a field in the repository's [`Store`]: an older version drops
//! the fields it doesn't know when it writes that, which would turn this off for good. A
//! repository linked as several folders has one setting.

use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::release_auto::supplied;
use super::{By, Store, audit_repo};
use crate::Profile;
use crate::github::Repo;
use crate::store::{FileLock, write_atomic};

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
    pub fn read(profile: &Profile, repo: &Repo) -> Result<Self> {
        Ok(Saved::load(&Saved::path(profile))?.of(repo))
    }
}

/// A profile's `merge-after-review.json`: each repository whose setting its owner changed, by
/// its [`Store::of`].
#[derive(Default, Serialize, Deserialize)]
struct Saved {
    repos: BTreeMap<String, Settings>,
}

impl Saved {
    fn path(profile: &Profile) -> PathBuf {
        profile.dir.join("merge-after-review.json")
    }

    fn load(path: &Path) -> Result<Self> {
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .with_context(|| format!("parsing {}", path.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
        }
    }

    fn of(&self, repo: &Repo) -> Settings {
        (self.repos.get(&Store::of(repo)))
            .copied()
            .unwrap_or_default()
    }
}

/// Only the fields its owner supplied change, under the file's lock.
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
        let path = Saved::path(profile);
        let (settings, was) = {
            let _lock = FileLock::acquire(&path)?;
            let mut saved = Saved::load(&path)?;
            let was = saved.of(repo);
            let settings = Settings {
                merge_after_peer_review: self
                    .merge_after_peer_review
                    .unwrap_or(was.merge_after_peer_review),
                peer_review_limit_minutes: self
                    .peer_review_limit_minutes
                    .unwrap_or(was.peer_review_limit_minutes),
            };
            if settings != was {
                saved.repos.insert(Store::of(repo), settings);
                write_atomic(&path, &serde_json::to_vec_pretty(&saved)?)?;
            }
            (settings, was)
        };
        if settings != was {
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
