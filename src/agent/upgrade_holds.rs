//! The boss holds back asking a peer to upgrade when idle while a pull request step of one of
//! its running plans is about to take a branch that peer holds (#2111). Idle, the peer would
//! install the release and restart at once, before the step took the branch, and the step
//! would have to wait for it to come back. The request waits here instead, the feed saying for
//! what, and goes to the peer once the step has taken the branch: the step's task then keeps
//! the peer busy, so it upgrades once that is done. Upgrade now isn't held back. A peer that
//! says it restarts onto an upgrade this boss asked for restarts until it connects again (see
//! [`Agent::restarts_for_upgrade`]): a pull request step whose branch it holds waits for it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use iroh::EndpointId;

use super::{Agent, Inner};
use crate::upgrade::Version;

/// A branch a pull request step of a running plan is about to take from the member that holds
/// it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchHold {
    /// The member that holds it, by name.
    pub peer: String,
    /// The pull request step about to take it.
    pub step: String,
    /// The step that made it.
    pub source: String,
}

/// The branches a plan run's pull request steps are about to take (see
/// [`Agent::branch_holds`]). Once it is dropped, with its run, none is.
pub struct BranchHolds {
    inner: Weak<Inner>,
    run: u64,
    plan: Option<u64>,
}

impl BranchHolds {
    /// The branches the run's pull request steps are about to take now. A member asked to
    /// upgrade when idle meanwhile is asked once no running plan's step is about to take a
    /// branch it holds.
    pub fn set(&self, holds: Vec<BranchHold>) {
        if let Some(inner) = self.inner.upgrade() {
            inner.set_branch_holds(self.run, self.plan, holds);
        }
    }
}

impl Drop for BranchHolds {
    fn drop(&mut self) {
        self.set(Vec::new());
    }
}

/// A request to upgrade when idle, held back until the branches its peer holds are taken, as
/// it was asked.
pub(super) struct HeldAsk {
    pub(super) name: String,
    pub(super) requested: Version,
    pub(super) automatic: bool,
    pub(super) retry: u32,
}

/// A run's branch holds, and the id of its plan, for the feed.
struct RunHolds {
    plan: Option<u64>,
    holds: Vec<BranchHold>,
}

/// What holds requests to upgrade back (#2111): the branches running plans' pull request steps
/// are about to take, by run; the requests held back, by peer; and the peers that said they
/// restart onto an upgrade, with their name and the connection they said it on.
#[derive(Default)]
pub(super) struct UpgradeHolds {
    next_run: AtomicU64,
    runs: Mutex<HashMap<u64, RunHolds>>,
    held: Mutex<HashMap<EndpointId, HeldAsk>>,
    restarting: Mutex<HashMap<EndpointId, (String, u64)>>,
}

impl UpgradeHolds {
    /// What a request to upgrade `name` when idle waits for, if it waits: "step ship has taken
    /// the branch it holds from step review" (with "of plan 4" for a plan with an id), or for
    /// several, "steps ship and docs-pr of plan 4 have taken the branches it holds".
    pub(super) fn waits_for(&self, name: &str) -> Option<String> {
        let runs = self.runs.lock().unwrap();
        let mut steps: Vec<(String, String)> = runs
            .values()
            .flat_map(|run| {
                run.holds
                    .iter()
                    .filter(|hold| hold.peer == name)
                    .map(|hold| match run.plan {
                        Some(plan) => (format!("{} of plan {plan}", hold.step), &hold.source),
                        None => (hold.step.clone(), &hold.source),
                    })
            })
            .map(|(step, source)| (step, source.clone()))
            .collect();
        steps.sort();
        steps.dedup();
        match steps.as_slice() {
            [] => None,
            [(step, source)] => Some(format!(
                "step {step} has taken the branch it holds from step {source}"
            )),
            many => {
                let names: Vec<&str> = many.iter().map(|(step, _)| step.as_str()).collect();
                Some(format!(
                    "steps {} have taken the branches it holds",
                    and_list(&names)
                ))
            }
        }
    }

    /// Holds back `peer`'s request to upgrade when idle (`ask`): false if one for that release
    /// is held back already.
    pub(super) fn hold(&self, peer: EndpointId, ask: HeldAsk) -> bool {
        let mut held = self.held.lock().unwrap();
        if held
            .get(&peer)
            .is_some_and(|earlier| earlier.requested == ask.requested)
        {
            return false;
        }
        held.insert(peer, ask);
        true
    }

    /// Whether a request to upgrade `peer` when idle is held back.
    pub(super) fn holds(&self, peer: EndpointId) -> bool {
        self.held.lock().unwrap().contains_key(&peer)
    }

    /// Forgets `peer`'s request held back: a request to upgrade now replaced it.
    pub(super) fn forget(&self, peer: EndpointId) {
        self.held.lock().unwrap().remove(&peer);
    }

    /// Sets run `run`'s branch holds: whether they changed.
    pub(super) fn set(&self, run: u64, plan: Option<u64>, holds: Vec<BranchHold>) -> bool {
        let mut runs = self.runs.lock().unwrap();
        if holds.is_empty() {
            return runs.remove(&run).is_some();
        }
        if runs.get(&run).is_some_and(|now| now.holds == holds) {
            return false;
        }
        runs.insert(run, RunHolds { plan, holds });
        true
    }

    /// The requests held back whose peers no longer hold a branch a step is about to take.
    pub(super) fn released(&self) -> Vec<(EndpointId, HeldAsk)> {
        let holding: Vec<String> = {
            let runs = self.runs.lock().unwrap();
            runs.values()
                .flat_map(|run| run.holds.iter().map(|hold| hold.peer.clone()))
                .collect()
        };
        let mut held = self.held.lock().unwrap();
        let released: Vec<EndpointId> = held
            .iter()
            .filter(|(_, ask)| !holding.contains(&ask.name))
            .map(|(peer, _)| *peer)
            .collect();
        released
            .into_iter()
            .filter_map(|peer| Some((peer, held.remove(&peer)?)))
            .collect()
    }

    /// `peer`, named `name`, said on its connection `conn` that it restarts onto an upgrade.
    pub(super) fn restarting(&self, peer: EndpointId, name: &str, conn: u64) {
        let mut restarting = self.restarting.lock().unwrap();
        restarting.insert(peer, (name.to_owned(), conn));
    }

    /// Whether `peer` said on its connection `conn` that it restarts onto an upgrade: that
    /// connection ends as it does.
    pub(super) fn restarts_on(&self, peer: EndpointId, conn: u64) -> bool {
        let restarting = self.restarting.lock().unwrap();
        restarting.get(&peer).is_some_and(|(_, on)| *on == conn)
    }

    /// Whether `name`, not connected, said it restarts onto an upgrade: it hasn't connected
    /// since.
    fn restarts_away(&self, name: &str) -> bool {
        let restarting = self.restarting.lock().unwrap();
        restarting.values().any(|(peer, _)| peer == name)
    }

    /// `peer` connected again: its restart is over, and a later absence is not one.
    pub(super) fn connected(&self, peer: EndpointId) {
        self.restarting.lock().unwrap().remove(&peer);
    }
}

/// "a", "a and b", "a, b and c".
fn and_list(items: &[&str]) -> String {
    match items {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

impl Agent {
    /// The branches a plan run's pull request steps are about to take, as the run sets them
    /// (#2111), for plan `plan` (its id, none for a plan without one): while a member holds one,
    /// a request to upgrade it when idle waits for its step to take it.
    pub fn branch_holds(&self, plan: Option<u64>) -> BranchHolds {
        let holds = &self.inner.upgrades.holds;
        BranchHolds {
            inner: Arc::downgrade(&self.inner),
            run: holds.next_run.fetch_add(1, Ordering::Relaxed),
            plan,
        }
    }

    /// Whether peer `name` installs or restarts onto an upgrade this agent asked for (#2111):
    /// connected, it installs it, stops its tasks to install it now, or said it restarts onto it;
    /// not connected, it said it restarts onto it and hasn't connected since.
    pub fn restarts_for_upgrade(&self, name: &str) -> bool {
        let connected = {
            let peers = self.inner.peers.lock().unwrap();
            peers
                .iter()
                .find(|(_, handle)| handle.name == name)
                .map(|(id, _)| *id)
        };
        match connected {
            Some(id) => matches!(
                self.peer_upgrade_status(id),
                Some("stopping" | "installing" | "restarting")
            ),
            None => self.inner.upgrades.holds.restarts_away(name),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Message, UpgradeStatus};
    use iroh::SecretKey;
    use tokio::sync::mpsc;

    /// The upgrade requests among what `sent` has: their ids and the releases they ask for.
    fn upgrade_requests(sent: &mut mpsc::UnboundedReceiver<Message>) -> Vec<(u64, String)> {
        let mut asked = Vec::new();
        while let Ok(message) = sent.try_recv() {
            if let Message::UpgradeRequest {
                request_id,
                version,
            }
            | Message::UpgradeNow {
                request_id,
                version,
            } = message
            {
                asked.push((request_id, version));
            }
        }
        asked
    }

    /// Peer `worker` connected to `boss` as `conn`, named "worker", on `version`, that lets
    /// the boss upgrade and control it: what the boss sends it.
    fn worker_on(
        boss: &Agent,
        worker: EndpointId,
        conn: u64,
        version: &str,
    ) -> mpsc::UnboundedReceiver<Message> {
        let sent = crate::agent::connections::tests::connected_peer(boss, worker, conn);
        let mut peers = boss.inner.peers.lock().unwrap();
        let handle = peers.get_mut(&worker).unwrap();
        handle.name = "worker".into();
        handle.version = Some(version.into());
        handle.can_upgrade = true;
        handle.can_control = true;
        sent
    }

    /// Issue #2111: while a pull request step of a running plan is about to take a branch a
    /// peer holds, the boss doesn't ask the peer to upgrade when idle: the feed says what the
    /// request waits for, the peer's status says it waits to upgrade, and a person asking again
    /// is told it is asked already. Once the step has taken the branch, the boss asks it. A
    /// peer that installs the upgrade, or says it restarts onto it, restarts for it until it
    /// connects again.
    #[tokio::test]
    async fn the_boss_asks_a_peer_to_upgrade_only_once_the_branch_it_holds_is_taken() {
        let mut config = crate::agent::tests::local_peer("boss");
        config.version = "0.40.0".into();
        let (boss, _events) = Agent::bind(config).await.unwrap();
        let worker = SecretKey::generate().public();
        let mut sent = worker_on(&boss, worker, 1, "0.39.0");
        let run = boss.branch_holds(Some(4));
        run.set(vec![BranchHold {
            peer: "worker".into(),
            step: "ship".into(),
            source: "review".into(),
        }]);
        boss.request_peer_upgrade("worker").unwrap();
        assert!(upgrade_requests(&mut sent).is_empty(), "held back");
        assert_eq!(boss.peer_upgrade_status(worker), Some("waiting"));
        let again = boss.request_peer_upgrade("worker").unwrap_err();
        assert_eq!(
            again.to_string(),
            "worker already has a request to upgrade to v0.40.0"
        );
        // Another run's step about to take a branch it holds is named too.
        let other = boss.branch_holds(None);
        other.set(vec![BranchHold {
            peer: "worker".into(),
            step: "docs-pr".into(),
            source: "docs".into(),
        }]);
        assert_eq!(
            boss.inner.upgrades.holds.waits_for("worker").as_deref(),
            Some("steps docs-pr and ship of plan 4 have taken the branches it holds")
        );
        drop(other);
        assert!(upgrade_requests(&mut sent).is_empty(), "still held back");
        run.set(Vec::new());
        let asked = upgrade_requests(&mut sent);
        let [(request_id, version)] = asked.as_slice() else {
            panic!("{asked:?}");
        };
        assert_eq!(version, "0.40.0");
        let feed: Vec<String> = boss
            .upgrade_activity()
            .into_iter()
            .map(|note| note.text)
            .collect();
        assert_eq!(
            feed,
            [
                "Will ask worker to upgrade to v0.40.0 once step ship of plan 4 has taken the \
                 branch it holds from step review",
                "Asked worker to upgrade to v0.40.0",
            ]
        );

        assert!(!boss.restarts_for_upgrade("worker"));
        boss.inner
            .upgrade_status(worker, *request_id, UpgradeStatus::Installing);
        assert_eq!(boss.peer_upgrade_status(worker), Some("installing"));
        assert!(boss.restarts_for_upgrade("worker"));
        boss.inner
            .upgrade_status(worker, *request_id, UpgradeStatus::Restarting);
        assert_eq!(boss.peer_upgrade_status(worker), Some("restarting"));
        assert!(boss.restarts_for_upgrade("worker"));
        boss.inner.peers.lock().unwrap().remove(&worker);
        assert!(boss.restarts_for_upgrade("worker"), "away, it restarts");
        let _sent = worker_on(&boss, worker, 2, "0.40.0");
        assert!(!boss.restarts_for_upgrade("worker"), "connected again");
        boss.inner.peers.lock().unwrap().remove(&worker);
        assert!(
            !boss.restarts_for_upgrade("worker"),
            "away again, not for its upgrade"
        );
        boss.shutdown().await;
    }

    /// Upgrade now isn't held back: the peer is asked at once.
    #[tokio::test]
    async fn upgrade_now_isnt_held_back_for_a_branch_the_peer_holds() {
        let mut config = crate::agent::tests::local_peer("boss");
        config.version = "0.40.0".into();
        let (boss, _events) = Agent::bind(config).await.unwrap();
        let worker = SecretKey::generate().public();
        let mut sent = worker_on(&boss, worker, 1, "0.39.0");
        let run = boss.branch_holds(None);
        run.set(vec![BranchHold {
            peer: "worker".into(),
            step: "ship".into(),
            source: "review".into(),
        }]);
        boss.request_peer_upgrade_now("worker").unwrap();
        let asked = upgrade_requests(&mut sent);
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert_eq!(asked[0].1, "0.40.0");
        boss.shutdown().await;
    }
}
