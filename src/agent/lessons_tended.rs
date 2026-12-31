//! One agent tends a repository's development lessons (#4732, see [`crate::repo_lessons`]): this
//! agent tells its owner's own peers which repositories it tends, as they connect and when that
//! changes ([`Message::LessonsTended`]). As a worker, it leaves a compaction to its boss while
//! the boss is connected and says that it tends the repository. Three or more agents can be each
//! other's bosses in a circle, which no two of them see: so each also says whom it leaves a
//! compaction to, and one of the circle compacts (see [`leaves_to`]). The same looks tell them
//! which compactions this agent opened or took over (see [`super::lessons_repairs`]).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use iroh::EndpointId;

use super::{Agent, Inner, Message, PeerHandle};
use crate::profile::Profile;
use crate::repo_lessons::{Tended, ask_boss, pulls_changed};

/// The most repositories a peer's word names, and the longest name.
const MAX_REPOS: usize = 500;
const MAX_NAME: usize = 300;
/// The most agents a peer's word names that a compaction is left to, one after the other. One
/// more is kept, which says that there are more than that.
const MAX_LEFT: usize = 32;

/// The repositories, `host/owner/name` in lower case, whose development lessons an agent tends,
/// each with the endpoint ids of those it leaves the compaction to: its boss, the one that boss
/// leaves it to, and so on. With none, it compacts the skill itself.
pub(super) type Tends = BTreeMap<String, Vec<String>>;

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

/// Whom agent `me` leaves a compaction to, as in [`Tends`]: the first of `bosses`, those that
/// tend the repository, each with whom it leaves the compaction to itself. If that leads back
/// to `me`, they are bosses in a circle: the one with its lowest id doesn't leave it to that
/// boss, and the others do, so that one of them compacts. More than [`MAX_LEFT`] may hide such a
/// circle, so they count as one: in a longer circle more than one may compact, but never none.
fn leaves_to(me: &str, bosses: &[(String, Vec<String>)]) -> Vec<String> {
    for (boss, then) in bosses {
        let back = then.iter().position(|id| id == me);
        let mut left = vec![boss.clone()];
        left.extend_from_slice(&then[..back.unwrap_or(then.len())]);
        let ends = back.is_none() && then.len() <= MAX_LEFT;
        if ends || left.iter().any(|id| id.as_str() < me) {
            return at_most(left);
        }
    }
    Vec::new()
}

/// Those a compaction is `left` to, as far as an agent says and keeps them (see [`MAX_LEFT`]).
fn at_most(mut left: Vec<String>) -> Vec<String> {
    left.truncate(MAX_LEFT + 1);
    left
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
        let tends: Tends = (repos.iter())
            .map(|repo| (repo.clone(), self.lessons_left_to(repo)))
            .collect();
        let own = self.own();
        let trust = self.trust_now(&self.trust.lock().unwrap());
        for id in peers {
            let now = if trust.owns(&own, &id) {
                tends.clone()
            } else {
                Tends::new()
            };
            if let Some(handle) = self.peers.lock().unwrap().get_mut(&id)
                && handle.told_lessons_tended != now
            {
                handle.told_lessons_tended = now.clone();
                let repos = now.keys().cloned().collect();
                let left = now.into_iter().filter(|(_, left)| !left.is_empty());
                let _ = handle.tx.send(Message::LessonsTended {
                    repos,
                    left: left.collect(),
                });
            }
        }
    }

    /// Keeps what `peer` says on connection `conn_id` that it tends, and whom it leaves the
    /// compactions of those in `left` to.
    pub(super) fn hear_lessons_tended(
        &self,
        peer: EndpointId,
        conn_id: u64,
        repos: Vec<String>,
        mut left: BTreeMap<String, Vec<String>>,
    ) {
        let repos = repos
            .into_iter()
            .filter(|repo| repo.len() <= MAX_NAME && !repo.chars().any(char::is_control))
            .take(MAX_REPOS)
            .map(|repo| {
                let mut left = left.remove(&repo).unwrap_or_default();
                left.retain(|id| id.len() <= MAX_NAME);
                (repo.to_ascii_lowercase(), at_most(left))
            })
            .collect();
        if let Some(handle) = self.peers.lock().unwrap().get_mut(&peer)
            && handle.conn_id == conn_id
        {
            handle.lessons_tended = repos;
        }
    }

    /// Whether this agent leaves the compaction of `repo`, `host/owner/name` in lower case, to
    /// its boss, which is connected and says that it tends its development lessons.
    fn boss_tends_lessons(&self, repo: &str) -> bool {
        !self.lessons_left_to(repo).is_empty()
    }

    /// Whom this agent leaves the compaction of `repo` to now (see [`leaves_to`]).
    fn lessons_left_to(&self, repo: &str) -> Vec<String> {
        if *self.shutdown.borrow() {
            return Vec::new();
        }
        let ids = self.bosses(|peer| peer.lessons_tended.contains_key(repo));
        let mut bosses: Vec<(String, Vec<String>)> = {
            let peers = self.peers.lock().unwrap();
            let left = |id| peers.get(id)?.lessons_tended.get(repo).cloned();
            (ids.iter())
                .filter_map(|id| Some((id.to_string(), left(id)?)))
                .collect()
        };
        bosses.sort_unstable();
        leaves_to(&self.endpoint.id().to_string(), &bosses)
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
    use crate::repo_lessons::tests::{compacting, gathered, leaves, left_to};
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

    /// However four agents that tend a repository are each other's bosses, also in circles, they
    /// settle on whom each leaves a compaction to, and that always ends at one that compacts.
    #[test]
    fn agents_that_are_bosses_in_a_circle_leave_a_compaction_to_one_that_compacts() {
        const PAIRS: [(usize, usize); 6] = [(0, 1), (0, 2), (0, 3), (1, 2), (1, 3), (2, 3)];
        let ids = ["a", "b", "c", "d"].map(str::to_owned);
        for case in 0..3_usize.pow(6) {
            // Of each pair, one is the other's boss, or neither is.
            let mut bosses: [Vec<usize>; 4] = Default::default();
            for (n, (a, b)) in (0..).zip(PAIRS) {
                match case / 3_usize.pow(n) % 3 {
                    1 => bosses[a].push(b),
                    2 => bosses[b].push(a),
                    _ => {}
                }
            }
            bosses.iter_mut().for_each(|of| of.sort_unstable());
            let mut said: [Vec<String>; 4] = Default::default();
            let settled = (0..20).any(|_| {
                let now = std::array::from_fn(|me| {
                    let heard = bosses[me]
                        .iter()
                        .map(|&b| (ids[b].clone(), said[b].clone()));
                    leaves_to(&ids[me], &heard.collect::<Vec<_>>())
                });
                std::mem::replace(&mut said, now) == said
            });
            assert!(settled, "{bosses:?}: {said:?}");
            for (left, of) in said.iter().zip(&bosses) {
                assert!(!of.is_empty() || left.is_empty());
                if let Some(last) = left.last() {
                    let last = ids.iter().position(|id| id == last).unwrap();
                    assert!(said[last].is_empty(), "{bosses:?}: {said:?}");
                }
            }
        }
    }

    /// In a circle of more agents than a word names, whom each leaves a compaction to still
    /// settles, and one compacts.
    #[test]
    fn a_circle_longer_than_the_agents_a_word_names_still_has_one_that_compacts() {
        for agents in [MAX_LEFT + 1, MAX_LEFT + 2, MAX_LEFT + 3, 3 * MAX_LEFT] {
            // Their ids in no order along the circle: 37 is a prime that divides no `agents`.
            let ids: Vec<_> = (0..agents)
                .map(|n| format!("{:03}", n * 37 % agents))
                .collect();
            let mut said = vec![Vec::new(); agents];
            let settled = (0..500).any(|_| {
                let now: Vec<_> = (0..agents)
                    .map(|me| {
                        let boss = (me + 1) % agents;
                        let heard = at_most(said[boss].clone());
                        leaves_to(&ids[me], &[(ids[boss].clone(), heard)])
                    })
                    .collect();
                std::mem::replace(&mut said, now) == said
            });
            assert!(settled, "{agents}");
            let compact = said.iter().filter(|left| left.is_empty()).count();
            assert!(
                compact == 1 || (agents == 3 * MAX_LEFT && compact > 0),
                "{agents}: {compact}"
            );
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
        let peer = peers.get(&by)?;
        Some(peer.lessons_tended.keys().cloned().collect())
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

    /// Three agents that all tend a repository, each controlled by the next in a circle and
    /// running tasks for it: the one with the lowest id compacts, and the others leave it to it.
    #[tokio::test]
    async fn of_three_agents_that_control_each_other_in_a_circle_one_compacts() {
        let root = tempfile::tempdir().unwrap();
        let mut keys = [(); 3].map(|()| SecretKey::generate());
        keys.sort_by_key(|key| key.public().to_string());
        let ids = keys.each_ref().map(SecretKey::public);
        let mut agents = Vec::new();
        for (n, key) in keys.iter().enumerate() {
            let name = format!("agent{n}");
            let at = Profile::open_in(root.path(), &name).unwrap();
            gathered(&at, &[9]);
            let (next, last) = (ids[(n + 1) % 3], ids[(n + 2) % 3]);
            let config = agent(&name, key, &[(next, true, true), (last, true, false)]);
            let (bound, events) = Agent::bind(config).await.unwrap();
            bound.watch_lessons_tended(&at, Duration::from_millis(50));
            agents.push((bound, events));
        }
        for n in 0..3 {
            let next = agents[(n + 1) % 3].0.addr();
            agents[n].0.connect(next).await.unwrap();
        }
        let left = |n: usize| agents[n].0.inner.lessons_left_to(REPO);
        let [first, _, third] = ids.map(|id| id.to_string());
        once("they leave it to the first", || {
            left(0).is_empty()
                && left(1) == [third.clone(), first.clone()]
                && left(2) == [first.clone()]
        })
        .await;
        for (agent, _) in &agents {
            agent.shutdown().await;
        }
    }

    /// A worker left its compaction to a boss that its owner unmarked as their own while the two
    /// were apart. Connected again, the boss hears that the worker names none, and the worker
    /// takes it up only once the boss no longer says that it follows it.
    #[tokio::test]
    async fn a_worker_waits_until_a_boss_no_longer_its_owners_own_gives_its_compaction_back() {
        let root = tempfile::tempdir().unwrap();
        let open = |name: &str| Profile::open_in(root.path(), name).unwrap();
        let (at_boss, at_worker) = (open("boss"), open("worker"));
        let head = "ab".repeat(20);
        let [boss_key, worker_key] = [(); 2].map(|()| SecretKey::generate());
        let (boss_id, worker_id) = (boss_key.public(), worker_key.public());
        compacting(&at_boss, &head, Some((&worker_id.to_string(), 5)));
        compacting(&at_worker, &head, None);
        leaves(&at_worker, &boss_id.to_string(), 5);
        let config = agent("boss", &boss_key, &[(worker_id, true, false)]);
        let (boss, _be) = Agent::bind(config).await.unwrap();
        let config = agent("worker", &worker_key, &[(boss_id, false, true)]);
        let (worker, _we) = Agent::bind(config).await.unwrap();
        let every = Duration::from_millis(50);
        boss.watch_lessons_tended(&at_boss, every);
        worker.watch_lessons_tended(&at_worker, every);
        tokio::time::sleep(every * 4).await;
        assert_eq!(left_to(&at_worker), Some(boss_id.to_string()), "apart");

        boss.connect(worker.addr()).await.unwrap();
        once("the boss hears that the worker names none", || {
            let said = boss.lessons_opened();
            (said.iter()).any(|peer| peer.own && peer.compactions.is_empty())
        })
        .await;
        tokio::time::sleep(every * 4).await;
        assert_eq!(left_to(&at_worker), Some(boss_id.to_string()), "followed");

        compacting(&at_boss, &head, None);
        once("the worker takes it up again", || {
            left_to(&at_worker).is_none()
        })
        .await;
        boss.shutdown().await;
        worker.shutdown().await;
    }

    /// The boss's owner no longer marks a connected worker as their own: the worker goes on
    /// waiting with the compaction the boss took over from it until the boss's files say that
    /// its work on that ended.
    #[tokio::test]
    async fn a_connected_worker_no_longer_its_boss_owners_own_waits_until_the_boss_is_done() {
        let root = tempfile::tempdir().unwrap();
        let open = |name: &str| Profile::open_in(root.path(), name).unwrap();
        let (at_boss, at_worker) = (open("boss"), open("worker"));
        let head = "ab".repeat(20);
        let [boss_key, worker_key] = [(); 2].map(|()| SecretKey::generate());
        let (boss_id, worker_id) = (boss_key.public(), worker_key.public());
        compacting(&at_boss, &head, Some((&worker_id.to_string(), 5)));
        compacting(&at_worker, &head, None);
        let config = agent("boss", &boss_key, &[(worker_id, true, false)]);
        let (boss, _be) = Agent::bind(config).await.unwrap();
        let config = agent("worker", &worker_key, &[(boss_id, true, true)]);
        let (worker, _we) = Agent::bind(config).await.unwrap();
        let every = Duration::from_millis(50);
        boss.watch_lessons_tended(&at_boss, every);
        worker.watch_lessons_tended(&at_worker, every);
        boss.connect(worker.addr()).await.unwrap();
        once("the worker leaves it to its boss", || {
            left_to(&at_worker) == Some(boss_id.to_string())
        })
        .await;

        let mut peer = grant("peer0", worker_id, DATA_SHARE);
        peer.own = false;
        boss.inner.trust.lock().unwrap().allow(peer);
        once("the worker hears it is no longer the boss's own", || {
            heard(&worker, boss_id) == Some(Vec::new())
                && (boss.lessons_opened().iter()).all(|peer| !peer.own)
        })
        .await;
        tokio::time::sleep(every * 4).await;
        assert_eq!(left_to(&at_worker), Some(boss_id.to_string()));

        compacting(&at_boss, &head, None);
        once("the worker takes it up again", || {
            left_to(&at_worker).is_none()
        })
        .await;
        boss.shutdown().await;
        worker.shutdown().await;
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
