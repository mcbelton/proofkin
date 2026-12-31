//! The allowlist and squads this agent keeps in memory while its owner changes them from the
//! web UI and, in another process, from the command line (#4420). Each change is saved first and
//! then applied here, with one lock held for both, so of two changes at once the one saved last
//! is the one that stays.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{Result, ensure};
use iroh::EndpointId;

use super::Agent;
use crate::plan::{SavedSquads, SquadStore};
use crate::profile::Profile;

/// The owner's squads as this agent uses them now.
pub(super) struct Squads {
    live: Arc<Mutex<SquadStore>>,
    /// Which making of the squads file `live` is from (see [`SavedSquads::made`]). Held while a
    /// change is saved and applied. Taken before the file's lock and `live`'s.
    edits: Mutex<Option<String>>,
}

impl Squads {
    /// Those saved at `path` as the agent starts.
    pub(super) fn saved_at(path: Option<&Path>) -> Self {
        let saved = path.map_or(Ok(None), SavedSquads::read);
        let saved = saved.unwrap_or_else(|error| {
            eprintln!("could not read the saved squads: {error:#}");
            None
        });
        let saved = saved.unwrap_or_default();
        Self {
            live: Arc::new(Mutex::new(saved.squads)),
            edits: Mutex::new(saved.made),
        }
    }

    /// Makes `change` to the squads saved at `path`, then uses them. `used` are those this agent
    /// uses, from the file's making `made`: they are what is changed while there is no file, and
    /// a file the command line made since gets those it lacks first.
    fn update<T>(
        &self,
        path: &Path,
        made: &mut Option<String>,
        used: &SquadStore,
        change: impl FnOnce(&mut SquadStore) -> Result<T>,
    ) -> Result<T> {
        let missing = || SavedSquads {
            squads: used.clone(),
            made: made.clone(),
        };
        let (out, saved) = SavedSquads::update(path, missing, |saved| {
            let squads = &mut saved.squads;
            if saved.made.is_some() && saved.made != *made {
                for squad in &used.squads {
                    if squads.get(&squad.name).is_none() {
                        squads.squads.push(squad.clone());
                    }
                }
                squads.squads.sort_by(|a, b| a.name.cmp(&b.name));
            }
            change(squads)
        })?;
        *self.live.lock().unwrap() = saved.squads;
        *made = saved.made;
        Ok(out)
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
        let (ids, name) = {
            let mut trust = self.inner.trust.lock().unwrap();
            let listed = trust.peers.iter().find(|peer| peer.id == id);
            // Checking its account may have taken it off the live allowlist already, which
            // leaves its connection open and the tasks this agent gave it waiting. A name that
            // another peer has now isn't its own: that peer would count as gone.
            let connected = || {
                let peers = self.inner.peers.lock().unwrap();
                let name = peers.get(&id)?.name.clone();
                trust.get_by_name(&name).is_none().then_some(name)
            };
            let name = listed.map(|peer| peer.name.clone()).or_else(connected);
            let mut ids = trust.retiring_for(&id);
            ids.push(id);
            if saved.ignored.contains(&id) {
                trust.ignore(id);
            } else {
                trust.remove(&id.to_string());
            }
            (ids, name.unwrap_or_else(|| id.fmt_short().to_string()))
        };
        self.inner.drop_peers(&ids, Some(&name));
        Ok(name)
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
        let mut made = squads.edits.lock().unwrap();
        let used = squads.live.lock().unwrap().clone();
        squads.update(&profile.squads_path(), &mut made, &used, change)
    }

    /// Takes `profile`'s squads as saved now, which another process changed (`proofkin squad
    /// create` and `remove`, or `worker remove`). A missing or invalid file is an error and
    /// changes nothing here. `gone`: the worker that was deleted, which leaves the squads this
    /// agent uses even without a file, unless the saved allowlist has a peer of that name.
    pub(crate) fn take_saved_squads(&self, profile: &Profile, gone: Option<&str>) -> Result<()> {
        let gone = match gone {
            Some(name) => {
                let path = profile.trust_path();
                ensure!(path.is_file(), "there is no {}", path.display());
                let saved = profile.trust()?;
                saved.get_by_name(name).is_none().then_some(name)
            }
            None => None,
        };
        let leave = |squads: &mut SquadStore| {
            if let Some(name) = gone {
                squads.remove_member(name);
            }
        };
        let squads = &self.inner.squads;
        let mut made = squads.edits.lock().unwrap();
        let mut used = squads.live.lock().unwrap().clone();
        leave(&mut used);
        let path = profile.squads_path();
        if !path.is_file() {
            ensure!(gone.is_some(), "there is no {}", path.display());
            *squads.live.lock().unwrap() = used;
            return Ok(());
        }
        squads.update(&path, &mut made, &used, |saved| {
            leave(saved);
            Ok(())
        })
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
    use crate::llm::{LlmTask, Provider};
    use crate::protocol::Message;

    /// An agent for a new profile that uses squad `devs` (of `m1`), whose file is gone.
    async fn keeps_devs_without_a_file(dir: &Path) -> (Agent, Profile) {
        let profile = Profile::open_in(dir, "boss").unwrap();
        let (agent, _events) = Agent::bind(local_peer("boss")).await.unwrap();
        agent
            .edit_squads(&profile, |squads| squads.set("devs", vec!["m1".into()]))
            .unwrap();
        std::fs::remove_file(profile.squads_path()).unwrap();
        (agent, profile)
    }

    /// `profile`'s saved squads, which `agent` uses too.
    fn names(agent: &Agent, profile: &Profile) -> Vec<String> {
        let saved = SquadStore::read(&profile.squads_path()).unwrap().unwrap();
        assert_eq!(*agent.live_squads().lock().unwrap(), saved);
        saved.squads.into_iter().map(|squad| squad.name).collect()
    }

    /// The command line makes the squads file anew, and the web UI saves a squad before the
    /// agent takes the command's request: the squads the agent had are saved too, once, so one
    /// the command line removes afterwards isn't brought back.
    #[tokio::test]
    async fn a_save_before_a_new_squads_file_is_taken_keeps_the_squads_the_agent_has() {
        let dir = tempfile::tempdir().unwrap();
        let (agent, profile) = keeps_devs_without_a_file(dir.path()).await;
        let path = profile.squads_path();
        SquadStore::update(&path, |squads| squads.set("crew", vec!["m2".into()])).unwrap();
        agent
            .edit_squads(&profile, |squads| squads.set("ops", vec!["m1".into()]))
            .unwrap();
        assert_eq!(names(&agent, &profile), ["crew", "devs", "ops"]);

        SquadStore::update(&path, |squads| Ok(squads.remove("devs"))).unwrap();
        agent.take_saved_squads(&profile, None).unwrap();
        assert_eq!(names(&agent, &profile), ["crew", "ops"]);
        agent.shutdown().await;
    }

    /// Removing the last squad while its file is missing saves that there is none, so a running
    /// plan, which keeps its squads while there is no file, stops using it.
    #[tokio::test]
    async fn removing_the_last_squad_without_a_file_saves_that_there_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let (agent, profile) = keeps_devs_without_a_file(dir.path()).await;
        let removed = agent.edit_squads(&profile, |squads| Ok(squads.remove("devs")));
        assert!(removed.unwrap());
        assert!(names(&agent, &profile).is_empty());
        agent.shutdown().await;
    }

    /// A request that says a worker is gone takes nothing from the squads while the saved
    /// allowlist still has it.
    #[tokio::test]
    async fn a_worker_still_on_the_saved_allowlist_stays_in_the_squads_the_agent_uses() {
        let dir = tempfile::tempdir().unwrap();
        let (agent, profile) = keeps_devs_without_a_file(dir.path()).await;
        let m1 = SecretKey::generate().public();
        profile
            .update_trust(|trust| {
                trust.allow(grant("m1", m1, "data"));
                Ok(())
            })
            .unwrap();
        assert!(agent.take_saved_squads(&profile, Some("m1")).is_err());
        assert!(agent.live_squads().lock().unwrap().get("devs").is_some());
        profile
            .update_trust(|trust| Ok(trust.remove("m1")))
            .unwrap();
        agent.take_saved_squads(&profile, Some("m1")).unwrap();
        assert!(agent.live_squads().lock().unwrap().squads.is_empty());
        agent.shutdown().await;
    }

    /// A peer the command line removed or ignored is gone on purpose even when the agent took it
    /// off its live allowlist first: the task it was given fails at once, and the peer is told to
    /// stop it before its connection closes. Another peer that has its name now isn't gone.
    #[tokio::test]
    async fn a_task_given_to_a_removed_peer_already_off_the_live_allowlist_stops_at_once() {
        for (ignored, renamed) in [(false, false), (true, false), (false, true)] {
            let dir = tempfile::tempdir().unwrap();
            let profile = Profile::open_in(dir.path(), "boss").unwrap();
            let [gone, other] = [(); 2].map(|()| SecretKey::generate().public());
            // What `connected_peer` calls each peer.
            let name = if renamed { "peer" } else { "other" };
            let (_, saved) = profile
                .update_trust(|trust| {
                    trust.allow(grant(name, other, "data"));
                    Ok(())
                })
                .unwrap();
            let mut config = local_peer("boss");
            config.trust = saved;
            let (agent, _events) = Agent::bind(config).await.unwrap();
            let mut sent = connected_peer(&agent, gone, 1);
            let mut task = agent.rejoin_task(gone, 9, LlmTask::new(Provider::Copilot, "ui"), None);
            if ignored {
                let ignore = profile.update_trust(|trust| {
                    trust.ignore(gone);
                    Ok(())
                });
                ignore.unwrap();
            }

            let short = gone.fmt_short().to_string();
            let called = if renamed { short.as_str() } else { "peer" };
            assert_eq!(agent.take_peer_from(&profile, gone).unwrap(), called);
            let error = task.reply.try_recv().unwrap().unwrap_err();
            assert_eq!(error, format!("{called} was removed from the allowlist"));
            let told: Vec<Message> = std::iter::from_fn(|| sent.try_recv().ok()).collect();
            assert!(
                matches!(
                    told[..],
                    [.., Message::TaskCancel { task_id: 9 }, Message::Goodbye]
                ),
                "{told:?}"
            );
            assert!(agent.departure(called).is_some_and(|gone| gone.removed));
            assert!(agent.departure(name).is_none());
            assert_eq!(agent.trusted().ignored.contains(&gone), ignored);
            agent.shutdown().await;
        }
    }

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
