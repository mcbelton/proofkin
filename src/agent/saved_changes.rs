//! The allowlist and squads this agent keeps in memory while its owner changes them from the
//! web UI and, in another process, from the command line (#4420). Each change is saved first and
//! then applied here, with one lock held for both, so of two changes at once the one saved last
//! is the one that stays.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{Context, Result, ensure};
use iroh::EndpointId;

use super::Agent;
use crate::plan::{SavedSquads, SquadStore};
use crate::profile::Profile;
use crate::store::FileLock;
use crate::trust::TrustStore;

/// `profile`'s saved allowlist. A missing one is an error: read as empty, it would take away
/// every peer.
fn saved_trust(profile: &Profile) -> Result<TrustStore> {
    let path = profile.trust_path();
    TrustStore::read(&path)?.with_context(|| format!("there is no {}", path.display()))
}

/// The owner's squads as this agent uses them now.
pub(super) struct Squads {
    live: Arc<Mutex<SquadStore>>,
    /// Which making of the squads file `live` is from (see [`SavedSquads::made`]). Held while a
    /// change is saved and applied. Taken before the allowlist file's lock, the squads file's
    /// and `live`'s, in that order.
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
    /// a file the command line made since gets those it lacks first, except those the command
    /// line removed from it.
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
            removed: Vec::new(),
        };
        let (out, saved) = SavedSquads::update(path, missing, |saved| {
            let removed = std::mem::take(&mut saved.removed);
            let squads = &mut saved.squads;
            if saved.made.is_some() && saved.made != *made {
                for squad in &used.squads {
                    if squads.get(&squad.name).is_none() && !removed.contains(&squad.name) {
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
        let saved = saved_trust(profile)?;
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
        let squads = &self.inner.squads;
        let mut made = squads.edits.lock().unwrap();
        // Held until the squads are saved: a worker made again under that name meanwhile, by any
        // process, could join a squad that this would take it out of.
        let mut _trust_lock = None;
        let gone = match gone {
            Some(name) => {
                _trust_lock = Some(FileLock::acquire(&profile.trust_path())?);
                let saved = saved_trust(profile)?;
                saved.get_by_name(name).is_none().then_some(name)
            }
            None => None,
        };
        let leave = |squads: &mut SquadStore| {
            if let Some(name) = gone {
                squads.remove_member(name);
            }
        };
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
    use crate::repo_access::RepoAccess;
    use crate::trust::GithubAccount;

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

    /// The command line makes the squads file anew with a squad the agent has, and removes that
    /// squad, before the agent takes either request: it stays removed, and the agent's others
    /// are kept. One created again after that is kept as it was created.
    #[tokio::test]
    async fn a_squad_removed_before_a_new_squads_file_is_taken_stays_removed() {
        let dir = tempfile::tempdir().unwrap();
        let (agent, profile) = keeps_devs_without_a_file(dir.path()).await;
        let path = profile.squads_path();
        agent
            .edit_squads(&profile, |squads| squads.set("ops", vec!["m1".into()]))
            .unwrap();
        std::fs::remove_file(&path).unwrap();
        let create = |name: &str| {
            SquadStore::update(&path, |squads| squads.set(name, vec!["m2".into()])).unwrap();
        };
        let remove = |name: &str| {
            let removed = SquadStore::update(&path, |squads| Ok(squads.remove(name)));
            assert!(removed.unwrap().0);
        };
        create("devs");
        remove("devs");
        for _request in 0..2 {
            agent.take_saved_squads(&profile, None).unwrap();
            assert_eq!(names(&agent, &profile), ["ops"]);
        }

        std::fs::remove_file(&path).unwrap();
        create("ops");
        remove("ops");
        create("ops");
        agent.take_saved_squads(&profile, None).unwrap();
        assert_eq!(names(&agent, &profile), ["ops"]);
        let ops = agent.live_squads().lock().unwrap().get("ops").cloned();
        assert_eq!(ops.unwrap().members, ["m2"]);
        agent.shutdown().await;
    }

    /// Whether `holds` is true each time while `profile`'s allowlist file goes missing and comes
    /// back.
    fn holds_as_the_allowlist_comes_and_goes(
        profile: &Profile,
        mut holds: impl FnMut() -> bool,
    ) -> bool {
        use std::sync::atomic::{AtomicBool, Ordering};

        let path = profile.trust_path();
        let away = path.with_file_name("away.json");
        let done = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    // Windows may refuse either while the file is being read.
                    let _ = std::fs::rename(&path, &away);
                    let _ = std::fs::rename(&away, &path);
                }
            });
            let held = (0..5_000).all(|_| holds());
            done.store(true, Ordering::Relaxed);
            held
        })
    }

    /// An allowlist file that goes missing as a request is taken is an error, never read as an
    /// empty allowlist: its peers stay, in their squads too.
    #[tokio::test]
    async fn an_allowlist_that_goes_missing_as_it_is_read_removes_no_peer() {
        let dir = tempfile::tempdir().unwrap();
        let (agent, profile) = keeps_devs_without_a_file(dir.path()).await;
        let m1 = SecretKey::generate().public();
        profile
            .update_trust(|trust| {
                trust.allow(grant("m1", m1, "data"));
                Ok(())
            })
            .unwrap();
        agent.take_peer_from(&profile, m1).unwrap();

        // Each time, as the next request may add a removed peer again.
        let kept = holds_as_the_allowlist_comes_and_goes(&profile, || {
            let _ = agent.take_peer_from(&profile, m1);
            let _ = agent.take_saved_squads(&profile, Some("m1"));
            let squads = agent.live_squads();
            let in_squad = squads.lock().unwrap().get("devs").is_some();
            in_squad && agent.trusted().get(&m1).is_some()
        });
        assert!(kept, "the missing allowlist was read as an empty one");
        agent.shutdown().await;
    }

    /// Nor is it read as an empty one where the agent takes the owner's own accounts and peers
    /// from it: those it has stay.
    #[tokio::test]
    async fn an_allowlist_that_goes_missing_as_it_is_read_keeps_the_owners_own() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let (agent, _events) = Agent::bind(local_peer("boss")).await.unwrap();
        let m1 = SecretKey::generate().public();
        let account = GithubAccount::new("github.com", "alice").unwrap();
        profile
            .update_trust(|trust| {
                let mut mine = grant("m1", m1, "data");
                mine.own = true;
                trust.allow(mine);
                trust.own_accounts.push(account);
                Ok(())
            })
            .unwrap();
        agent.take_peer_from(&profile, m1).unwrap();
        agent.refresh_peer_pauses(&profile).unwrap();
        let has_own = |trust: &TrustStore| {
            trust.own_accounts.len() == 1 && trust.get(&m1).is_some_and(|peer| peer.own)
        };
        let live = agent.trusted();
        assert!(has_own(&live));

        let access = RepoAccess::for_profile(&profile);
        let kept =
            holds_as_the_allowlist_comes_and_goes(&profile, || has_own(&access.trust_now(&live)));
        assert!(kept, "a repository check read it as an empty one");
        let kept = holds_as_the_allowlist_comes_and_goes(&profile, || {
            let _ = agent.refresh_peer_pauses(&profile);
            has_own(&agent.trusted())
        });
        assert!(kept, "the pause refresh read it as an empty one");
        agent.shutdown().await;
    }

    /// A worker made again under a deleted one's name, and put in a squad, while the request that
    /// says the deleted one is gone is being taken stays in that squad.
    #[tokio::test]
    async fn a_worker_made_again_as_its_removal_is_taken_stays_in_its_new_squad() {
        let dir = tempfile::tempdir().unwrap();
        let (agent, profile) = keeps_devs_without_a_file(dir.path()).await;
        let squads_path = profile.squads_path();
        let save_devs = |member: &str| {
            let mut squads = SquadStore::default();
            squads.set("devs", vec![member.into()]).unwrap();
            squads.save(&squads_path).unwrap();
        };
        save_devs("m2");
        profile.update_trust(|_| Ok(())).unwrap();

        std::thread::scope(|scope| {
            // The request waits for this before it saves the squads.
            let saving = FileLock::acquire(&squads_path).unwrap();
            let taken = scope.spawn(|| agent.take_saved_squads(&profile, Some("m1")));
            while agent.inner.squads.edits.try_lock().is_ok() {
                std::thread::sleep(Duration::from_millis(1));
            }
            let (made, is_made) = std::sync::mpsc::channel();
            let profile = &profile;
            scope.spawn(move || {
                let m1 = SecretKey::generate().public();
                let allowed = profile.update_trust(|trust| {
                    trust.allow(grant("m1", m1, "data"));
                    Ok(())
                });
                allowed.unwrap();
                made.send(()).unwrap();
            });
            // Either its squad is saved before the request's change, or the worker is made only
            // once the request is done.
            let made_first = is_made.recv_timeout(Duration::from_secs(1)).is_ok();
            if made_first {
                save_devs("m1");
            }
            drop(saving);
            taken.join().unwrap().unwrap();
            if !made_first {
                is_made.recv().unwrap();
                save_devs("m1");
            }
        });
        let devs = SquadStore::load(&squads_path).unwrap().get("devs").cloned();
        assert_eq!(devs.unwrap().members, ["m1"]);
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

    /// A new peer allowed under a removed peer's name isn't gone once the removed one's
    /// connection has closed, and is when it is removed itself.
    #[tokio::test]
    async fn a_new_peer_with_a_removed_peers_name_isnt_gone() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let [old, new] = [(); 2].map(|()| SecretKey::generate().public());
        let (agent, _events) = Agent::bind(local_peer("boss")).await.unwrap();
        let allow = |id| {
            let allowed = profile.update_trust(|trust| {
                trust.allow(grant("peer", id, "data"));
                Ok(())
            });
            allowed.unwrap();
            agent.take_peer_from(&profile, id).unwrap();
        };
        let remove = |id| {
            let removed = profile.update_trust(|trust| Ok(trust.remove("peer")));
            removed.unwrap();
            agent.take_peer_from(&profile, id).unwrap();
        };
        let removed = || agent.departure("peer").is_some_and(|gone| gone.removed);

        allow(old);
        let _sent = connected_peer(&agent, old, 1);
        remove(old);
        assert!(removed());
        allow(new);
        assert!(removed(), "the removed peer's connection is still closing");
        agent.inner.unregister(old, 1).unwrap();
        assert!(agent.departure("peer").is_none());
        remove(new);
        assert!(removed());
        agent.shutdown().await;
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
