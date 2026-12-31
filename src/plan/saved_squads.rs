//! The squads file (`squads.json`) as the command line and a running agent change it (#4420).

use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::SquadStore;

/// What the squads file holds.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SavedSquads {
    #[serde(flatten)]
    pub(crate) squads: SquadStore,
    /// A new id each time the command line makes the file where there was none. A running agent
    /// that finds one it doesn't know may have squads the file lacks, and keeps them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) made: Option<String>,
    /// The squads the command line removed from a file it made, until a running agent changes
    /// or takes the file: one that keeps the squads the file lacks doesn't bring these back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) removed: Vec<String>,
}

impl SavedSquads {
    /// What is saved at `path`; None when there is no such file.
    pub(crate) fn read(path: &Path) -> Result<Option<Self>> {
        if !path.is_file() {
            return Ok(None);
        }
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        serde_json::from_str(&text)
            .map(Some)
            .with_context(|| format!("parsing {}", path.display()))
    }

    /// Loads, changes and saves the squads under their file's lock, so the command line and a
    /// running agent don't undo each other's changes. Without the file, `missing` is what is
    /// changed, and it is saved unless it had no squad and still has none; a file that can't be
    /// read is left as it is, with an error. A change that leaves the file's squads as they are
    /// writes nothing. Returns the result and the squads as they are now.
    pub(crate) fn update<T>(
        path: &Path,
        missing: impl FnOnce() -> Self,
        change: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<(T, Self)> {
        let _lock = crate::store::FileLock::acquire(path)?;
        let read = Self::read(path)?;
        let is_missing = read.is_none();
        let before = read.unwrap_or_else(missing);
        let mut saved = before.clone();
        let out = change(&mut saved)?;
        if saved != before || (is_missing && !saved.squads.squads.is_empty()) {
            crate::store::write_atomic(path, &serde_json::to_vec_pretty(&saved)?)?;
        }
        Ok((out, saved))
    }

    /// Makes the command line's `change`, keeping in `removed` the squads it removes from a
    /// file the command line made.
    pub(crate) fn change_noting_removed<T>(
        &mut self,
        change: impl FnOnce(&mut SquadStore) -> Result<T>,
    ) -> Result<T> {
        let had: Vec<String> = self.squads.squads.iter().map(|s| s.name.clone()).collect();
        let out = change(&mut self.squads)?;
        if self.made.is_some() {
            self.removed.extend(had);
            self.removed.sort();
            self.removed.dedup();
            let squads = &self.squads;
            self.removed.retain(|name| squads.get(name).is_none());
        }
        Ok(out)
    }
}
