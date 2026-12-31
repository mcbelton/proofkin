//! The allowlist and squads this agent keeps in memory while its owner changes them from the
//! web UI and, in another process, from the command line (#4420). Each change is saved first and
//! then applied here, with one lock held for both, so of two changes at once the one saved last
//! is the one that stays.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{Context, Result, ensure};
use iroh::EndpointId;

use super::Agent;
use crate::plan::SquadStore;
use crate::profile::Profile;

/// The owner's squads as this agent uses them now.
pub(super) struct Squads {
    live: Arc<Mutex<SquadStore>>,
    /// Held while a change is saved and applied. Taken before the file's lock and `live`'s.
    edits: Mutex<()>,
}

impl Squads {
    /// Those saved at `path` as the agent starts.
    pub(super) fn saved_at(path: Option<&Path>) -> Self {
        let saved = path.map_or(Ok(None), SquadStore::read);
        let saved = saved.unwrap_or_else(|error| {
            eprintln!("could not read the saved squads: {error:#}");
            None
        });
        Self {
            live: Arc::new(Mutex::new(saved.unwrap_or_default())),
            edits: Mutex::default(),
        }
    }
}

impl Agent {
    /// Held while the saved allowlist is changed, or read, and applied live. Taken before the
    /// file's lock and the live allowlist's.
    pub(crate) fn trust_edit(&self) -> MutexGuard<'_, ()> {
        self.inner.trust_edits.lock().unwrap()
    }

    /// Takes what `profile`, this agent's own, has saved now about peer `id`: its allowlist
    /// entry (see [`Agent::take_saved_peer`]), or that it is ignored or no longer there, which
    /// disconnects it. Gives its name. A missing or invalid allowlist is an error and changes
    /// nothing here.
    pub(super) fn take_peer_from(&self, profile: &Profile, id: EndpointId) -> Result<String> {
        let _edit = self.trust_edit();
        let path = profile.trust_path();
        // One that is missing reads as empty, which would remove the peer.
        ensure!(path.is_file(), "there is no {}", path.display());
        let saved = profile.trust()?;
        if saved.get(&id).is_some() {
            return self.take_saved_peer(&saved, id);
        }
        let known = self.inner.trust.lock().unwrap().get(&id).cloned();
        if saved.ignored.contains(&id) {
            self.ignore_peer(id);
        } else if !self.remove_trusted(&id.to_string()) {
            // Checking its account may have taken it off the live allowlist already, which
            // leaves its connection open.
            self.inner.drop_peers(&[id], None);
        }
        Ok(known.map_or_else(|| id.fmt_short().to_string(), |peer| peer.name))
    }

    /// The squads this agent uses now, which its web UI shows. Change them with
    /// [`Agent::edit_squads`].
    pub(crate) fn live_squads(&self) -> Arc<Mutex<SquadStore>> {
        self.inner.squads.live.clone()
    }

    /// `profile`'s squads as saved now, or those this agent uses while the file is missing or
    /// can't be read.
    pub fn squads(&self, profile: &Profile) -> SquadStore {
        self.inner.squads_at(&profile.squads_path())
    }

    /// Makes `change` to `profile`'s saved squads, then uses them.
    pub(crate) fn edit_squads<T>(
        &self,
        profile: &Profile,
        change: impl FnOnce(&mut SquadStore) -> Result<T>,
    ) -> Result<T> {
        let squads = &self.inner.squads;
        let _edit = squads.edits.lock().unwrap();
        let used = || squads.live.lock().unwrap().clone();
        let (out, saved) = SquadStore::update(&profile.squads_path(), used, change)?;
        *squads.live.lock().unwrap() = saved;
        Ok(out)
    }

    /// Takes `profile`'s squads as saved now, which another process changed (`proofkin squad
    /// create` and `remove`). A missing or invalid file is an error and changes nothing here.
    /// `was_missing`: there was no file until that change made one, so the squads this agent
    /// uses are saved beside it rather than lost.
    pub(crate) fn take_saved_squads(&self, profile: &Profile, was_missing: bool) -> Result<()> {
        let squads = &self.inner.squads;
        let _edit = squads.edits.lock().unwrap();
        let path = profile.squads_path();
        let saved = if was_missing {
            let used = squads.live.lock().unwrap().clone();
            let keep = |saved: &mut SquadStore| {
                for squad in used.squads {
                    if saved.get(&squad.name).is_none() {
                        saved.squads.push(squad);
                    }
                }
                saved.squads.sort_by(|a, b| a.name.cmp(&b.name));
                Ok(())
            };
            SquadStore::update(&path, SquadStore::default, keep)?.1
        } else {
            SquadStore::read(&path)?.with_context(|| format!("there is no {}", path.display()))?
        };
        *squads.live.lock().unwrap() = saved;
        Ok(())
    }
}

impl super::Inner {
    /// The squads saved at `path`, or those this agent uses (see [`Agent::squads`]).
    pub(super) fn squads_at(&self, path: &Path) -> SquadStore {
        let used = || self.squads.live.lock().unwrap().clone();
        SquadStore::read(path)
            .unwrap_or_else(|error| {
                eprintln!("could not read the saved squads, using those from before: {error:#}");
                None
            })
            .unwrap_or_else(used)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use iroh::SecretKey;

    use super::*;
    use crate::agent::connections::tests::connected_peer;
    use crate::agent::tests::{grant, local_peer};

    /// A peer the command line removed is disconnected even when the agent took it off its live
    /// allowlist first, as checking its GitHub account does once the saved one lacks it (#4420).
    #[tokio::test]
    async fn a_removed_peer_already_off_the_live_allowlist_is_still_disconnected() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let [gone, stays] = [(); 2].map(|()| SecretKey::generate().public());
        let (_, saved) = profile
            .update_trust(|trust| {
                trust.allow(grant("stays", stays, "data"));
                Ok(())
            })
            .unwrap();
        let mut config = local_peer("boss");
        config.trust = saved;
        let (agent, _events) = Agent::bind(config).await.unwrap();
        let _sent = [(gone, 1), (stays, 2)].map(|(id, conn)| connected_peer(&agent, id, conn));
        let close = |id| agent.inner.peers.lock().unwrap()[&id].close.clone();
        let (gone_closes, stays_closes) = (close(gone), close(stays));

        agent.take_peer_from(&profile, gone).unwrap();
        tokio::time::timeout(Duration::from_secs(5), gone_closes.notified())
            .await
            .expect("its connection is told to close");
        let other = tokio::time::timeout(Duration::from_millis(50), stays_closes.notified());
        assert!(other.await.is_err(), "the other peer stays connected");
        assert!(agent.trusted().get(&stays).is_some());
        agent.shutdown().await;
    }
}
