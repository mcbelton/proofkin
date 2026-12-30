//! One agent tends a repository's development lessons (#4732, see [`crate::repo_lessons`]): this
//! agent tells its owner's own peers which repositories it tends, as they connect and when that
//! changes ([`Message::LessonsTended`]). As a worker, it leaves a compaction to its boss while
//! the boss is connected and says that it tends the repository. The same looks tell them which
//! compactions this agent opened or took over (see [`super::lessons_repairs`]).

use std::sync::Arc;
use std::time::Duration;

use iroh::EndpointId;

use super::{Agent, Inner, Message, PeerHandle};
use crate::profile::Profile;
use crate::repo_lessons::{Tended, ask_boss, pulls_changed};

/// The most repositories a peer's word names, and the longest name.
const MAX_REPOS: usize = 500;
const MAX_NAME: usize = 300;

/// How far one agent lets another use it: not at all, to run tasks, or to control or upgrade it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Grant {
    None,
    Tasks,
    Control,
}

impl Grant {
    fn of(control: bool, tasks: bool) -> Self {
        match (control, tasks) {
            (true, _) => Self::Control,
            (false, true) => Self::Tasks,
            (false, false) => Self::None,
        }
    }
}

/// Whether the peer that gives this agent `its` and gets `mine` is this agent's boss: the one
/// that may do more. With the same both ways, `lower` id decides, so two agents never each leave
/// a compaction to the other.
fn is_boss(mine: Grant, its: Grant, lower: bool) -> bool {
    mine > its || (mine == its && mine > Grant::None && lower)
}

impl Agent {
    /// Looks every `every` at which repositories' development lessons `profile` tends, for its
    /// owner's own peers, and has `profile`'s lessons ask this agent for its boss's word.
    pub fn watch_lessons_tended(&self, profile: &Profile, every: Duration) {
        let asked = Arc::downgrade(&self.inner);
        ask_boss(
            profile,
            Arc::new(move |repo| {
                asked
                    .upgrade()
                    .is_some_and(|inner| inner.boss_tends_lessons(repo))
            }),
        );
        let (inner, profile) = (Arc::downgrade(&self.inner), profile.clone());
        let mut shutdown = self.inner.shutdown.subscribe();
        let mut connected = self.inner.peer_connected.subscribe();
        let heard = self.inner.lessons_heard.clone();
        tokio::spawn(async move {
            let mut tended = Tended::default();
            loop {
                connected.borrow_and_update();
                let Some(inner) = inner.upgrade() else {
                    return;
                };
                let of = profile.clone();
                let look = tokio::task::spawn_blocking(move || {
                    inner.tell_lessons_tended(tended.look(&of));
                    // Before this agent says that it left one to its boss.
                    if (tended.compactions()).is_some_and(|known| inner.leave_lessons(&of, known)) {
                        tended.look(&of);
                        pulls_changed(&of.dir);
                    }
                    if let Some(known) = tended.compactions() {
                        inner.tell_lessons_compactions(known);
                    }
                    tended
                });
                tended = look.await.unwrap_or_else(|e| {
                    eprintln!("which repositories' lessons this agent tends isn't known: {e}");
                    Tended::default()
                });
                tokio::select! {
                    _ = shutdown.wait_for(|stopping| *stopping) => return,
                    changed = connected.changed() => if changed.is_err() { return },
                    // What a peer says may change what this agent follows at once.
                    () = heard.notified() => pulls_changed(&profile.dir),
                    () = tokio::time::sleep(every) => {}
                }
            }
        });
    }
}

impl Inner {
    /// Tells each connected peer of its owner's own that this agent tends `repos`, if it wasn't
    /// told so on its connection. Another person's peer is told of none.
    fn tell_lessons_tended(&self, repos: &[String]) {
        // One told already is looked at again: it may no longer be its owner's own.
        let peers: Vec<EndpointId> = (self.peers.lock().unwrap().iter())
            .filter(|(_, handle)| !repos.is_empty() || !handle.told_lessons_tended.is_empty())
            .map(|(id, _)| *id)
            .collect();
        if peers.is_empty() {
            return;
        }
        let own = self.own();
        let trust = self.trust_now(&self.trust.lock().unwrap());
        for id in peers {
            let now = if trust.owns(&own, &id) { repos } else { &[] };
            if let Some(handle) = self.peers.lock().unwrap().get_mut(&id)
                && handle.told_lessons_tended != now
            {
                handle.told_lessons_tended = now.to_vec();
                let _ = handle.tx.send(Message::LessonsTended {
                    repos: now.to_vec(),
                });
            }
        }
    }

    /// Keeps what `peer` says on connection `conn_id` that it tends.
    pub(super) fn hear_lessons_tended(&self, peer: EndpointId, conn_id: u64, repos: Vec<String>) {
        let repos = repos
            .into_iter()
            .filter(|repo| repo.len() <= MAX_NAME && !repo.chars().any(char::is_control))
            .take(MAX_REPOS)
            .map(|repo| repo.to_ascii_lowercase())
            .collect();
        if let Some(handle) = self.peers.lock().unwrap().get_mut(&peer)
            && handle.conn_id == conn_id
        {
            handle.lessons_tended = repos;
        }
    }

    /// Whether this agent's boss is connected and says that it tends the development lessons of
    /// `repo`, `host/owner/name` in lower case.
    fn boss_tends_lessons(&self, repo: &str) -> bool {
        let says = |peer: &PeerHandle| peer.lessons_tended.iter().any(|tended| tended == repo);
        !*self.shutdown.borrow() && !self.bosses(says).is_empty()
    }

    /// The connected peers that are this agent's boss and that `that` holds for: each is its
    /// owner's own and may do more here than this agent may there (see [`is_boss`]).
    pub(super) fn bosses(&self, that: impl Fn(&PeerHandle) -> bool) -> Vec<EndpointId> {
        let me = self.endpoint.id();
        let theirs = |handle: &PeerHandle| {
            let control = handle.can_upgrade || handle.can_control;
            Grant::of(control, !handle.shares.is_empty())
        };
        let peers: Vec<(EndpointId, bool, Grant)> = (self.peers.lock().unwrap().iter())
            .filter(|(_, handle)| that(handle))
            .map(|(id, handle)| {
                let control = handle.advertised_upgrade || handle.advertised_control;
                (*id, control, theirs(handle))
            })
            .collect();
        peers
            .into_iter()
            .filter(|(id, control, its)| {
                let mine = Grant::of(*control, !control && !self.shares_for(id).is_empty());
                is_boss(mine, *its, *id < me) && self.owns_peer(id)
            })
            .map(|(id, ..)| id)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use iroh::SecretKey;

    use super::*;
    use crate::agent::AgentConfig;
    use crate::agent::tests::{grant, local_peer};
    use crate::repo_lessons::tests::{compacting, gathered, left_to};
    use crate::shares::DATA_SHARE;

    const REPO: &str = "github.com/acme/app";

    /// Waits until `is` holds.
    async fn once(what: &str, is: impl Fn() -> bool) {
        tokio::time::timeout(Duration::from_secs(20), async {
            while !is() {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{what}"));
    }

    /// Of two agents that both tend a repository, never do both leave it to the other, and one
    /// does whenever one of them lets the other use it.
    #[test]
    fn two_agents_never_each_leave_a_compaction_to_the_other() {
        let grants = [Grant::None, Grant::Tasks, Grant::Control];
        for mine in grants {
            for its in grants {
                let (here, there) = (is_boss(mine, its, true), is_boss(its, mine, false));
                assert!(!(here && there));
                assert_eq!(here || there, mine > Grant::None || its > Grant::None);
            }
        }
    }

    /// Agent `name` with `key`, which trusts each of `peers`: whether it is its owner's own, and
    /// whether it may control this agent.
    fn agent(name: &str, key: &SecretKey, peers: &[(EndpointId, bool, bool)]) -> AgentConfig {
        let mut config = local_peer(name);
        config.secret_key = key.clone();
        for (n, (id, own, can_control)) in peers.iter().enumerate() {
            let mut peer = grant(&format!("peer{n}"), *id, DATA_SHARE);
            (peer.own, peer.can_control) = (*own, *can_control);
            config.trust.allow(peer);
        }
        config
    }

    /// What `agent` last heard that connected peer `by` tends.
    fn heard(agent: &Agent, by: EndpointId) -> Option<Vec<String>> {
        let peers = agent.inner.peers.lock().unwrap();
        peers.get(&by).map(|peer| peer.lessons_tended.clone())
    }

    /// A boss tells its worker which repositories' lessons it tends, and tells it again as that
    /// changes while they stay connected. Its word ends with the connection. The boss never
    /// leaves its own compaction to the worker, and another person's agent hears nothing.
    #[tokio::test]
    async fn a_worker_hears_which_repositories_its_boss_tends_while_they_are_connected() {
        let root = tempfile::tempdir().unwrap();
        let open = |name: &str| Profile::open_in(root.path(), name).unwrap();
        let (at_boss, at_worker) = (open("boss"), open("worker"));
        gathered(&at_boss, &[]);
        gathered(&at_worker, &[12]);
        let [boss_key, worker_key, other_key] = [(); 3].map(|()| SecretKey::generate());
        let (boss_id, worker_id) = (boss_key.public(), worker_key.public());
        let peers = [(worker_id, true, false), (other_key.public(), false, false)];
        let (boss, _be) = Agent::bind(agent("boss", &boss_key, &peers)).await.unwrap();
        let of_boss = [(boss_id, true, true)];
        let config = agent("worker", &worker_key, &of_boss);
        let (worker, _we) = Agent::bind(config).await.unwrap();
        let config = agent("other", &other_key, &of_boss);
        let (other, _oe) = Agent::bind(config).await.unwrap();
        let every = Duration::from_millis(50);
        boss.watch_lessons_tended(&at_boss, every);
        worker.watch_lessons_tended(&at_worker, every);
        boss.connect(other.addr()).await.unwrap();
        boss.connect(worker.addr()).await.unwrap();
        let left = || worker.inner.boss_tends_lessons(REPO);

        once("the boss hears the worker's word", || {
            heard(&boss, worker_id).is_some_and(|repos| repos == [REPO])
        })
        .await;
        assert!(!boss.inner.boss_tends_lessons(REPO));
        // The boss only has the repository linked.
        assert!(!left());

        gathered(&at_boss, &[9]);
        once("the worker hears its boss's word", left).await;
        let elsewhere = "github.example.com/acme/app";
        assert!(!worker.inner.boss_tends_lessons(elsewhere));
        assert!(!boss.inner.boss_tends_lessons(REPO));
        assert_eq!(heard(&other, boss_id), Some(Vec::new()));

        gathered(&at_boss, &[]);
        once("the worker hears the change", || !left()).await;
        assert_eq!(heard(&worker, boss_id), Some(Vec::new()));

        gathered(&at_boss, &[9]);
        once("the worker hears its boss's word again", left).await;
        boss.shutdown().await;
        once("the word ends with the connection", || !left()).await;
        worker.shutdown().await;
        other.shutdown().await;
    }

    /// A worker tells its boss which compaction it opened, and leaves it to the boss once that
    /// says it took it over, until it no longer does. The boss knows another person's peer that
    /// says the same from its owner's own, and tells it nothing. A word ends with its connection.
    #[tokio::test]
    async fn a_boss_and_its_worker_hand_over_a_compaction_only_over_their_connection() {
        let root = tempfile::tempdir().unwrap();
        let open = |name: &str| Profile::open_in(root.path(), name).unwrap();
        let (at_boss, at_worker, at_other) = (open("boss"), open("worker"), open("other"));
        let head = "ab".repeat(20);
        gathered(&at_boss, &[9]);
        compacting(&at_worker, &head, None);
        compacting(&at_other, &head, None);
        let [boss_key, worker_key, other_key] = [(); 3].map(|()| SecretKey::generate());
        let (boss_id, worker_id, other_id) =
            (boss_key.public(), worker_key.public(), other_key.public());
        let peers = [(worker_id, true, false), (other_id, false, false)];
        let (boss, _be) = Agent::bind(agent("boss", &boss_key, &peers)).await.unwrap();
        let of_boss = [(boss_id, true, true)];
        let config = agent("worker", &worker_key, &of_boss);
        let (worker, _we) = Agent::bind(config).await.unwrap();
        let config = agent("other", &other_key, &of_boss);
        let (other, _oe) = Agent::bind(config).await.unwrap();
        let every = Duration::from_millis(50);
        for (agent, profile) in [
            (&boss, &at_boss),
            (&worker, &at_worker),
            (&other, &at_other),
        ] {
            agent.watch_lessons_tended(profile, every);
        }
        boss.connect(other.addr()).await.unwrap();
        boss.connect(worker.addr()).await.unwrap();
        // Whether `id` is the boss's owner's own, and the takeover it says it left #31 for.
        let word = |id: EndpointId| {
            let said = boss.lessons_opened();
            let peer = said.into_iter().find(|peer| peer.id == id.to_string())?;
            let one = peer.compactions.into_iter().next()?;
            assert_eq!((one.host.as_str(), one.number), ("github.com", 31));
            assert_eq!((&one.repository[..], &one.head), ("acme/app", &head));
            Some((peer.own, one.taken))
        };
        let both = || word(worker_id) == Some((true, 0)) && word(other_id) == Some((false, 0));
        once("the boss hears both", both).await;
        assert_eq!(left_to(&at_worker), None);

        compacting(&at_boss, &head, Some((&worker_id.to_string(), 5)));
        let left = || word(worker_id) == Some((true, 5));
        once("the worker leaves it to its boss", left).await;
        assert_eq!(left_to(&at_worker), Some(boss_id.to_string()));
        let told = other.inner.peers.lock().unwrap()[&boss_id]
            .lessons_compactions
            .clone();
        assert_eq!(told, None);
        assert_eq!(left_to(&at_other), None);

        compacting(&at_boss, &head, None);
        let back = || word(worker_id) == Some((true, 0));
        once("the worker takes it up again", back).await;
        assert_eq!(left_to(&at_worker), None);

        worker.shutdown().await;
        once("its word ends with the connection", || {
            word(worker_id).is_none()
        })
        .await;
        boss.shutdown().await;
        other.shutdown().await;
    }
}
