//! The agent's own housekeeping (#1614): a pass hourly and when one of its tasks ends (see
//! [`crate::housekeeping`]), keeping what its running and resumable work uses. It tells its
//! peers what its work keeps on disk and its last pass, measured after each pass and every 10
//! minutes between them, in its load with its machine's readings.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use iroh::EndpointId;
use tokio::time::Instant;

use super::{Agent, Event, Inner, Message};
use crate::branch_needs::BranchNeed;
use crate::housekeeping::{Hearing, Housekeeping, InUse, Report, SessionIds};
use crate::profile::Profile;

/// How often the agent cleans up when none of its tasks ends meanwhile.
const EVERY: Duration = Duration::from_secs(3600);
/// The least time between two passes, and before the first: tasks that end meanwhile share
/// the pass after it.
const GAP: Duration = Duration::from_secs(60);
/// How often the agent measures what its work keeps on disk between passes, for its peers.
const MEASURE_EVERY: Duration = Duration::from_secs(600);

/// What wakes the agent's housekeeping.
enum Wake {
    /// Its hourly pass is due.
    Due,
    /// One of its tasks ended.
    TaskEnded,
    /// Its footprint is to be measured again.
    Measure,
}

impl Agent {
    /// What this agent's running and resumable work uses, which housekeeping keeps: what
    /// `proofkin worktrees --clean` asks the running agent.
    pub fn housekeeping_in_use(&self) -> InUse {
        self.inner.in_use()
    }

    /// Each connected peer's footprint and last cleanup, as its load last said (#1614): none
    /// for an older peer, or one that withholds its machine's readings from this agent.
    pub fn peer_housekeeping(&self) -> HashMap<EndpointId, Report> {
        self.inner
            .peers
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(id, peer)| Some((*id, peer.housekeeping?)))
            .collect()
    }
}

impl Hearing for Inner {
    fn waiting(&self, boss: &str, task_id: u64) -> Option<BranchNeed> {
        self.heard.word(boss, task_id)
    }

    fn superseded(&self, boss: &str, task_id: u64) -> bool {
        let Ok(id) = boss.parse::<EndpointId>() else {
            return false;
        };
        // Held while the boss's words are looked at, so its connection is the current one.
        let peers = self.peers.lock().unwrap();
        let connected = peers.get(&id).map(|peer| (id, peer.conn_id));
        self.heard
            .superseded(&connected.into_iter().collect())
            .get(boss)
            .is_some_and(|tasks| tasks.contains(&task_id))
    }
}

impl Inner {
    /// Where the model sessions of served task `task_id` from `id` are told, so their logs stay
    /// while it runs and while its result waits for its requester.
    pub(super) fn task_sessions(&self, id: &EndpointId, task_id: u64) -> Option<SessionIds> {
        self.served
            .lock()
            .unwrap()
            .running
            .get(&(*id, task_id))
            .map(|task| task.sessions.clone())
    }

    /// What this agent's running and resumable work uses: the model sessions of its running
    /// tasks and of the plan steps and lessons repairs (#2848) whose results wait for their
    /// requesters, the branches its pull request steps follow, those its waiting results name,
    /// what its bosses said of their tasks' branches that it hasn't kept yet, and which of their
    /// tasks those connected now say later plans superseded the run of.
    pub(super) fn in_use(&self) -> InUse {
        let connected = {
            let peers = self.peers.lock().unwrap();
            peers.iter().map(|(id, p)| (*id, p.conn_id)).collect()
        };
        let mut in_use = InUse {
            // Before the words waiting: one that comes meanwhile and says otherwise is there.
            superseded: self.heard.superseded(&connected),
            said: self.heard.waiting(),
            ..InUse::default()
        };
        let served = self.served.lock().unwrap();
        for task in served.running.values() {
            in_use.sessions.extend(task.sessions.ids());
            if let Some(branch) = &task.branch {
                in_use
                    .branches
                    .entry(branch.clone())
                    .or_insert_with(|| "a running pull request step follows it".to_owned());
            }
        }
        let waiting = served.recent.values().filter(|result| {
            (result.plan_step || result.repair) && result.is_recent(self.step_retention)
        });
        for result in waiting {
            in_use.sessions.extend(result.sessions.ids());
            let followed = result.task.pull_request.as_ref().map(|ask| &ask.branch);
            let made = match &result.message {
                Message::TaskResult {
                    evidence: Some(evidence),
                    ..
                } => evidence.git.as_ref().map(|git| &git.branch),
                _ => None,
            };
            for branch in followed.into_iter().chain(made) {
                in_use.branches.entry(branch.clone()).or_insert_with(|| {
                    if result.plan_step {
                        "a plan step's result names it, waiting for its requester to resume"
                    } else {
                        "a lessons repair's result names it, waiting for its boss to come back"
                    }
                    .to_owned()
                });
            }
        }
        in_use
    }

    /// Runs a pass when one of its tasks ended, and hourly, by the owner's limits in
    /// `profile`, until the agent stops; and measures its footprint again every 10 minutes
    /// between passes.
    pub(super) async fn watch_housekeeping(self: Arc<Self>, profile: Profile) {
        let mut shutdown = self.shutdown.subscribe();
        let mut next = Instant::now() + GAP;
        let mut measured = Instant::now();
        let mut last: Option<Instant> = None;
        loop {
            let wake = tokio::select! {
                _ = shutdown.wait_for(|stopping| *stopping) => return,
                () = tokio::time::sleep_until(next) => Wake::Due,
                () = self.housekeeping_due.notified() => Wake::TaskEnded,
                () = tokio::time::sleep_until(measured + MEASURE_EVERY) => Wake::Measure,
            };
            match wake {
                Wake::Measure => {
                    self.measure_footprint(&profile).await;
                    measured = Instant::now();
                    continue;
                }
                Wake::TaskEnded => {
                    if let Some(last) = last {
                        tokio::select! {
                            _ = shutdown.wait_for(|stopping| *stopping) => return,
                            () = tokio::time::sleep_until(last + GAP) => {}
                        }
                    }
                }
                Wake::Due => {}
            }
            self.housekeep(&profile).await;
            measured = Instant::now();
            last = Some(Instant::now());
            next = Instant::now() + EVERY;
        }
    }

    /// One pass, keeping what this agent's running and resumable work uses now; what it
    /// removed goes to the agent's feed too, and what its work keeps on disk then to its peers.
    async fn housekeep(self: &Arc<Self>, profile: &Profile) {
        let in_use = self.in_use();
        let inner = self.clone();
        let (profile, worktrees) = (profile.clone(), self.worktrees_dir.clone());
        let pass = tokio::task::spawn_blocking(move || {
            let profile = profile.reload()?;
            let keeper = Housekeeping::of(&profile, &worktrees)?;
            let record = keeper.run_hearing(&in_use, &*inner);
            anyhow::Ok((record, keeper.report()))
        })
        .await;
        match pass {
            Ok(Ok((record, report))) => {
                if !record.removed.is_empty() || !record.deferred.is_empty() {
                    let text = record.summary();
                    eprintln!("{text}");
                    let _ = self.events.send(Event::MachineNotice { text });
                }
                self.report_housekeeping(report);
            }
            Ok(Err(error)) => eprintln!("housekeeping could not run: {error:#}"),
            Err(error) => eprintln!("housekeeping stopped: {error}"),
        }
    }

    /// Measures what this agent's work keeps on disk again, and reads its last pass (which
    /// `proofkin worktrees --clean` may have run), for its peers.
    async fn measure_footprint(&self, profile: &Profile) {
        let (profile, worktrees) = (profile.clone(), self.worktrees_dir.clone());
        let measured = tokio::task::spawn_blocking(move || {
            let profile = profile.reload()?;
            anyhow::Ok(Housekeeping::of(&profile, &worktrees)?.report())
        })
        .await;
        match measured {
            Ok(Ok(report)) => self.report_housekeeping(report),
            Ok(Err(error)) => {
                eprintln!("housekeeping could not measure this agent's footprint: {error:#}");
            }
            Err(error) => eprintln!("housekeeping stopped measuring: {error}"),
        }
    }

    /// Tells this agent's peers `report` in its load, with its machine's readings, when it
    /// changed.
    fn report_housekeeping(&self, report: Report) {
        let mut slots = self.slots.lock().unwrap();
        if slots.housekeeping != Some(report) {
            slots.housekeeping = Some(report);
            self.announce_load(&slots);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::tests::{grant, local_peer};
    use crate::housekeeping::{Cleanup, Footprint, Removed};
    use crate::shares::DATA_SHARE;

    /// Issue #1614: what an agent's work keeps on disk and its last cleanup reach the boss in
    /// the agent's load, as the boss's peers data gives them for each peer.
    #[tokio::test]
    async fn an_agents_footprint_and_last_cleanup_reach_the_boss() {
        let mut boss = local_peer("boss");
        let mut worker = local_peer("worker");
        boss.trust
            .allow(grant("worker", worker.secret_key.public(), DATA_SHARE));
        worker
            .trust
            .allow(grant("boss", boss.secret_key.public(), DATA_SHARE));
        let (worker, _we) = Agent::bind(worker).await.unwrap();
        let (boss, _be) = Agent::bind(boss).await.unwrap();
        boss.connect(worker.addr()).await.unwrap();

        let report = Report {
            at: 1_796_000_000,
            footprint: Footprint {
                worktrees: 3,
                worktree_bytes: 2 << 30,
                build_cache_bytes: 30 << 30,
                task_branches: 14,
                session_logs: 40,
                session_log_bytes: 3 << 30,
            },
            last_cleanup: Some(Cleanup {
                at: 1_795_998_500,
                session_logs: Removed {
                    count: 2,
                    bytes: 1 << 30,
                },
                task_branches: Removed { count: 1, bytes: 0 },
                ..Cleanup::default()
            }),
        };
        worker.inner.report_housekeeping(report);
        let id = worker.id();
        tokio::time::timeout(Duration::from_secs(10), async {
            while boss.peer_housekeeping().get(&id) != Some(&report) {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("the boss has the worker's footprint and last cleanup");
        boss.shutdown().await;
        worker.shutdown().await;
    }
}
