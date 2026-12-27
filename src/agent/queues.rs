//! Where this agent's tasks wait in its peers' queues for a slot (#1839): the rank it gives a
//! task while it waits there ([`Agent::rank_task`]), and each peer's queue as this agent knows
//! it ([`Agent::queue_at`]). A peer whose hello says `ranks` starts its queue by rank and its
//! load says where this agent's tasks are in it, and which of them it ranks as normal among
//! other bosses' tasks, this agent not being its owner's own; an older peer starts its queue
//! first in, first out, is never told a rank, and its queue is taken in the order this agent
//! sent them.

use iroh::EndpointId;
use serde::Serialize;

use super::Agent;
use crate::protocol::{Message, Origin, Rank};

/// This agent's tasks waiting in a peer's queue for one of its slots (see
/// [`Agent::queue_at`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PeerQueue {
    /// The peer, by this agent's name for it.
    pub peer: String,
    /// It starts its queue by rank and says where each task is. False: an older peer, which
    /// starts its queue first in, first out.
    pub ranked: bool,
    /// How many tasks wait there in all, other agents' counted, as its load last said.
    pub queued: u32,
    /// This agent's tasks there, the next to start first.
    pub tasks: Vec<QueuePlace>,
    /// What its machine holds the queue for while it has free slots, whoever's tasks wait there,
    /// as its load last said (#4247): what its next task waits for first, then the rest. Empty
    /// for nothing, for an older peer and for one that withholds its machine's readings.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub holds: Vec<String>,
    /// What holds the checks waiting on its machine, as its load last said (#4247). Empty for
    /// nothing, or when it doesn't say, as for `holds`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub check_holds: Vec<String>,
}

/// One of this agent's tasks in a peer's queue, and its place there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct QueuePlace {
    pub task_id: u64,
    /// Its place in line, 1 next: in the peer's whole queue as the peer says it, or, for an
    /// older peer, among this agent's tasks there.
    pub place: u32,
    /// The peer ranks it as normal among other bosses' tasks, though its priority is higher:
    /// this agent isn't its owner's own, so that priority orders only this agent's tasks there.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub as_normal: bool,
    /// What it is part of here: its run, plan and step.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<Origin>,
    /// The rank it waits at.
    pub rank: Rank,
}

impl Agent {
    /// Gives task `task_id`, sent to a peer and not answered yet, rank `rank` (#1839): its
    /// request carries it when it is sent again on a new connection, and a peer that starts
    /// its queue by rank is told, to give the task its new turn. Whether that peer was told:
    /// not for a rank the task has already, nor an older peer, which keeps its queue first in,
    /// first out, nor a peer this agent isn't connected to.
    pub fn rank_task(&self, task_id: u64, rank: Rank) -> bool {
        let peer = {
            let mut pending = self.inner.pending.lock().unwrap();
            let Some(task) = pending.get_mut(&task_id) else {
                return false;
            };
            let Some(Message::TaskRequest { rank: sent, .. }) = &mut task.request else {
                return false;
            };
            if *sent == rank {
                return false;
            }
            *sent = rank;
            task.peer
        };
        self.inner
            .peers
            .lock()
            .unwrap()
            .get(&peer)
            .is_some_and(|handle| {
                handle.ranks && handle.tx.send(Message::TaskRank { task_id, rank }).is_ok()
            })
    }

    /// This agent's tasks waiting in peer `peer`'s queue for one of its slots, in the order
    /// they start there (#1839): as the peer says, or, for an older peer, the tasks it said it
    /// queued, in the order this agent sent them. None while it isn't connected.
    pub fn queue_at(&self, peer: &EndpointId) -> Option<PeerQueue> {
        let (name, ranked, queued, reported, holds, check_holds) = {
            let peers = self.inner.peers.lock().unwrap();
            let handle = peers.get(peer)?;
            let queued = handle.load.map_or(0, |load| load.queued);
            (
                handle.name.clone(),
                handle.ranks,
                queued,
                handle.queue.clone(),
                handle.queue_holds.clone(),
                handle.check_holds.clone(),
            )
        };
        let pending = self.inner.pending.lock().unwrap();
        let order: Vec<(u64, u32, bool)> = if ranked {
            reported
                .iter()
                .map(|task| (task.task_id, task.place, task.as_normal))
                .collect()
        } else {
            let mut sent: Vec<u64> = pending
                .iter()
                .filter(|(_, task)| task.peer == *peer && task.queued)
                .map(|(task_id, _)| *task_id)
                .collect();
            // Task ids go up as tasks are sent.
            sent.sort_unstable();
            sent.into_iter()
                .zip(1..)
                .map(|(task_id, place)| (task_id, place, false))
                .collect()
        };
        let tasks = order
            .into_iter()
            .filter_map(|(task_id, place, as_normal)| {
                let task = pending.get(&task_id).filter(|task| task.peer == *peer)?;
                let Some(Message::TaskRequest { origin, rank, .. }) = &task.request else {
                    return None;
                };
                Some(QueuePlace {
                    task_id,
                    place,
                    as_normal,
                    origin: origin.clone(),
                    rank: *rank,
                })
            })
            .collect();
        Some(PeerQueue {
            peer: name,
            ranked,
            queued,
            tasks,
            holds,
            check_holds,
        })
    }
}

#[cfg(test)]
mod tests {
    use iroh::SecretKey;
    use serde::Deserialize;

    use super::*;
    use crate::agent::connections::tests::connected_peer;
    use crate::agent::tests::local_peer;
    use crate::llm::{LlmTask, Provider};
    use crate::plan::Priority;
    use crate::protocol::{Phase, Progress};

    /// The messages of a peer from before ranks (#1839).
    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(tag = "type", rename_all = "snake_case")]
    enum Older {
        TaskRequest {
            task_id: u64,
        },
        #[serde(other)]
        Unknown,
    }

    /// Issue #1839: a boss sends its plan's steps a, b and c to an older peer, whose hello
    /// doesn't say `ranks`, at their ranks: the peer reads each request as it always did, and
    /// starts them first in, first out. Step c moves up to urgent: a request sent again would
    /// carry it, but the older peer isn't told, and the boss takes its queue in the order it
    /// sent the steps. A peer that says `ranks` is told, once.
    #[tokio::test]
    async fn an_older_peer_keeps_first_in_first_out() {
        let (boss, _events) = Agent::bind(local_peer("boss")).await.unwrap();
        let (old, new) = (
            SecretKey::generate().public(),
            SecretKey::generate().public(),
        );
        let mut to_old = connected_peer(&boss, old, 1);
        let mut to_new = connected_peer(&boss, new, 2);
        boss.inner
            .peers
            .lock()
            .unwrap()
            .get_mut(&new)
            .unwrap()
            .ranks = true;
        let mut sent = Vec::new();
        for (place, step) in (0..).zip(["a", "b", "c"]) {
            for peer in [old, new] {
                let origin = Origin {
                    run: Some("20261209-run".into()),
                    plan: Some(1),
                    step: Some(step.into()),
                    task: None,
                    repair: None,
                };
                let rank = Rank {
                    priority: Priority::Normal,
                    place: Some(place),
                };
                let task = LlmTask::new(Provider::Copilot, step);
                let delegation = boss
                    .send_ranked_task(peer, task, Some(origin), rank, None)
                    .unwrap();
                sent.push((peer, step, delegation));
            }
        }
        for _ in 0..3 {
            let request = serde_json::to_string(&to_old.try_recv().unwrap()).unwrap();
            assert!(request.contains(r#""rank":{"place":"#), "{request}");
            assert!(
                matches!(
                    serde_json::from_str::<Older>(&request).unwrap(),
                    Older::TaskRequest { .. }
                ),
                "{request}"
            );
        }
        let task = |peer: EndpointId, name: &str| {
            sent.iter()
                .find(|(to, step, _)| *to == peer && *step == name)
                .map(|(_, _, delegation)| delegation.task_id())
                .unwrap()
        };
        for step in ["a", "b", "c"] {
            let queued = Progress::new(Phase::Queued, "waiting for a free slot on peer");
            boss.inner.progress_from(old, task(old, step), queued);
        }

        let urgent = Rank {
            priority: Priority::Urgent,
            place: Some(2),
        };
        assert!(!boss.rank_task(task(old, "c"), urgent), "not told");
        assert!(to_old.try_recv().is_err(), "nothing more goes to it");
        let queue = boss.queue_at(&old).unwrap();
        assert!(!queue.ranked);
        let order: Vec<(String, u32, Priority)> = queue
            .tasks
            .iter()
            .map(|task| {
                let step = task.origin.as_ref().and_then(|o| o.step.clone());
                (step.unwrap(), task.place, task.rank.priority)
            })
            .collect();
        assert_eq!(
            order,
            [
                ("a".to_owned(), 1, Priority::Normal),
                ("b".to_owned(), 2, Priority::Normal),
                ("c".to_owned(), 3, Priority::Urgent),
            ]
        );

        // A peer that starts its queue by rank is told, once.
        let c = task(new, "c");
        assert!(boss.rank_task(c, urgent));
        assert!(!boss.rank_task(c, urgent), "it has that rank");
        let mut told = Vec::new();
        while let Ok(message) = to_new.try_recv() {
            if let Message::TaskRank { task_id, rank } = message {
                told.push((task_id, rank));
            }
        }
        assert_eq!(told, [(c, urgent)]);
        // Sent to an older peer, it would be ignored.
        let wire = serde_json::to_string(&Message::TaskRank {
            task_id: c,
            rank: urgent,
        })
        .unwrap();
        assert_eq!(
            serde_json::from_str::<Older>(&wire).unwrap(),
            Older::Unknown
        );
    }
}
