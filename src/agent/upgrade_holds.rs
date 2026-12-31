//! The boss holds back asking a peer to upgrade when idle while a pull request step of one of
//! its running plans is about to take a branch that peer holds (#2111). Idle, the peer would
//! install the release and restart at once, before the step took the branch, and the step
//! would have to wait for it to come back. The request waits here instead, the feed saying for
//! what, and goes to the peer once the step has taken the branch: the step's task then keeps
//! the peer busy, so it upgrades once that is done. Upgrade now isn't held back. A peer that
//! says it restarts onto an upgrade this boss asked for restarts until it connects again (see
//! [`Agent::restarts_for_upgrade`]): a pull request step whose branch it holds waits for it.
//! The runs' steps pinned to a peer that wait for its upgrade are kept here too, for the
//! peer's card (#4163).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use iroh::EndpointId;

use super::{Agent, Event, HeldBy, Inner};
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

/// A step of a running plan, pinned to a peer that drains, that waits for its upgrade (#4163).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedWait {
    /// The peer, by name.
    pub peer: String,
    pub step: String,
}

/// The branches a plan run's pull request steps are about to take (see
/// [`Agent::branch_holds`]), and its steps that wait for their peer's upgrade. Once it is
/// dropped, with its run, none is.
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

    /// The run's steps that wait for the upgrade of the peer they are pinned to now (#4163).
    pub fn set_waiting(&self, waits: Vec<PinnedWait>) {
        if let Some(inner) = self.inner.upgrade() {
            inner.set_pinned_waits(self.run, self.plan, waits);
        }
    }
}

impl Drop for BranchHolds {
    fn drop(&mut self) {
        self.set(Vec::new());
        self.set_waiting(Vec::new());
    }
}

/// Who has the boss ask a peer to upgrade.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AskedBy {
    Owner,
    /// Its setting to upgrade its peers.
    Setting,
    /// An automatic release (#4742). It checks its permission right before each request, so
    /// none is held back or sent again without it.
    Release,
}

/// A request to upgrade when idle, held back until the branches its peer holds are taken, as
/// it was asked.
pub(super) struct HeldAsk {
    pub(super) name: String,
    pub(super) requested: Version,
    pub(super) by: AskedBy,
    pub(super) retry: u32,
}

/// A run's branch holds, and the id of its plan, for the feed.
struct RunHolds {
    plan: Option<u64>,
    holds: Vec<BranchHold>,
}

/// A run's steps that wait for their peer's upgrade, and the id of its plan (#4163).
struct RunPinned {
    plan: Option<u64>,
    waits: Vec<PinnedWait>,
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
    /// The steps that wait for their peer's upgrade, by run (#4163).
    pinned: Mutex<HashMap<u64, RunPinned>>,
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

    /// Sets run `run`'s steps that wait for their peer's upgrade: the peers whose waiting
    /// steps changed, by name.
    fn set_pinned(&self, run: u64, plan: Option<u64>, waits: Vec<PinnedWait>) -> Vec<String> {
        let mut pinned = self.pinned.lock().unwrap();
        let before = pinned.remove(&run).map(|run| run.waits);
        let before = before.unwrap_or_default();
        let mut changed: Vec<String> = before
            .iter()
            .filter(|wait| !waits.contains(wait))
            .chain(waits.iter().filter(|wait| !before.contains(wait)))
            .map(|wait| wait.peer.clone())
            .collect();
        changed.sort();
        changed.dedup();
        if !waits.is_empty() {
            pinned.insert(run, RunPinned { plan, waits });
        }
        changed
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

impl Inner {
    /// Sets run `run`'s steps that wait for their peer's upgrade (see
    /// [`BranchHolds::set_waiting`]): the peers' cards show them.
    fn set_pinned_waits(&self, run: u64, plan: Option<u64>, waits: Vec<PinnedWait>) {
        let changed = self.upgrades.holds.set_pinned(run, plan, waits);
        if changed.is_empty() {
            return;
        }
        let peers = self.peers.lock().unwrap();
        for (id, _) in peers.iter().filter(|(_, p)| changed.contains(&p.name)) {
            let _ = self.events.send(Event::PeerBusy { id: *id });
        }
    }
}

impl Agent {
    /// The running plans' steps pinned to peer `name` that wait for its upgrade (#4163).
    pub fn steps_waiting_for_upgrade(&self, name: &str) -> Vec<HeldBy> {
        let pinned = self.inner.upgrades.holds.pinned.lock().unwrap();
        let mut steps: Vec<HeldBy> = pinned
            .values()
            .flat_map(|run| {
                run.waits
                    .iter()
                    .filter(|wait| wait.peer == name)
                    .map(|wait| HeldBy::Step {
                        plan: run.plan,
                        step: wait.step.clone(),
                    })
            })
            .collect();
        steps.sort();
        steps
    }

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

    /// Issue #4163: the peer's card names the steps of every running plan that wait for its
    /// upgrade, is drawn again only when they change, and names none of a plan whose run ended.
    #[tokio::test]
    async fn a_peer_shows_the_steps_of_running_plans_that_wait_for_its_upgrade() {
        let mut config = crate::agent::tests::local_peer("boss");
        config.version = "0.40.0".into();
        let (boss, mut events) = Agent::bind(config).await.unwrap();
        let worker = SecretKey::generate().public();
        let _sent = worker_on(&boss, worker, 1, "0.39.0");
        let mut redrawn = || {
            let mut redrawn = false;
            while let Ok(event) = events.try_recv() {
                redrawn |= matches!(event, Event::PeerBusy { id } if id == worker);
            }
            redrawn
        };
        let wait = |peer: &str, step: &str| PinnedWait {
            peer: peer.into(),
            step: step.into(),
        };
        let step = |plan: Option<u64>, step: &str| HeldBy::Step {
            plan,
            step: step.into(),
        };
        redrawn();
        let run = boss.branch_holds(Some(4));
        run.set_waiting(vec![wait("worker", "docs"), wait("other", "build")]);
        assert!(redrawn());
        run.set_waiting(vec![wait("worker", "docs"), wait("other", "build")]);
        assert!(!redrawn(), "nothing changed");
        let second = boss.branch_holds(None);
        second.set_waiting(vec![wait("worker", "fix")]);
        let mut both = vec![step(Some(4), "docs"), step(None, "fix")];
        both.sort();
        assert_eq!(boss.steps_waiting_for_upgrade("worker"), both);
        redrawn();
        drop(second);
        assert!(redrawn());
        assert_eq!(
            boss.steps_waiting_for_upgrade("worker"),
            [step(Some(4), "docs")]
        );
        drop(run);
        assert!(boss.steps_waiting_for_upgrade("worker").is_empty());
        boss.shutdown().await;
    }

    /// Issue #4742: a release's request is neither held back for a branch nor sent later: the
    /// release asks again itself, once it has checked its permission. It goes only to the
    /// connection the release looked at.
    #[tokio::test]
    async fn a_releases_request_goes_at_once_on_the_connection_it_looked_at_or_not_at_all() {
        let mut config = crate::agent::tests::local_peer("boss");
        config.version = "0.40.0".into();
        let (boss, _events) = Agent::bind(config).await.unwrap();
        let worker = SecretKey::generate().public();
        let _before = worker_on(&boss, worker, 1, "0.39.0");
        let looked = boss.connection_to(&worker).unwrap();
        boss.inner.peers.lock().unwrap().remove(&worker);
        assert!(boss.request_release_upgrade(&worker, looked).is_err());
        let mut sent = worker_on(&boss, worker, 2, "0.39.0");
        assert!(boss.request_release_upgrade(&worker, looked).is_err());

        let looked = boss.connection_to(&worker).unwrap();
        let run = boss.branch_holds(Some(4));
        run.set(vec![BranchHold {
            peer: "worker".into(),
            step: "ship".into(),
            source: "review".into(),
        }]);
        let why = boss.request_release_upgrade(&worker, looked).unwrap_err();
        let waits = "step ship of plan 4 has taken the branch it holds from step review";
        assert!(why.to_string().contains(waits), "{why}");
        assert_eq!(boss.upgrade_waits_for("worker").as_deref(), Some(waits));
        assert_eq!(boss.peer_upgrade_status(worker), None);
        run.set(Vec::new());
        assert!(
            upgrade_requests(&mut sent).is_empty(),
            "nothing is sent later"
        );
        assert!(boss.upgrade_activity().is_empty());

        boss.request_release_upgrade(&worker, looked).unwrap();
        assert_eq!(upgrade_requests(&mut sent).len(), 1);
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
