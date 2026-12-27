//! Tells each worker what this agent's runs still need of the branches their steps' tasks left
//! there (#4182, see [`crate::branch_needs`]), in the `branches` of [`Message::KeptSteps`]: all
//! of it as the worker connects, and what changed since while it stays connected. As a worker,
//! it keeps what its bosses say.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use iroh::EndpointId;

use super::{Inner, Message};
use crate::branch_needs::{self, BranchNeed, PER_MESSAGE, Words};
use crate::profile::Profile;
use crate::runs::index::RunIndex;

/// How often the boss looks whether its runs changed, for the workers connected meanwhile.
const LOOK_EVERY: Duration = Duration::from_millis(if cfg!(test) { 100 } else { 30_000 });
/// The most words waiting to be kept.
const MAX_HEARD: usize = 20_000;

/// What this agent's bosses said of its tasks' branches, until it is kept in its profile.
pub(super) struct Heard {
    /// None: it cleans no branches, so it keeps none of it.
    profile: Option<Profile>,
    /// The last word on each task: a newer one replaces it.
    waiting: Mutex<BTreeMap<(EndpointId, u64), BranchNeed>>,
    /// Held while words are kept, so an older one never replaces a newer one.
    keeping: Mutex<()>,
}

impl Heard {
    pub(super) fn new(profile: Option<Profile>) -> Self {
        Self {
            profile,
            waiting: Mutex::default(),
            keeping: Mutex::default(),
        }
    }

    /// Keeps the words waiting; those it can't keep wait for the next time. It blocks.
    fn keep(&self) {
        let Some(profile) = &self.profile else { return };
        let _keeping = self.keeping.lock().unwrap();
        let mut said: BTreeMap<EndpointId, Vec<BranchNeed>> = BTreeMap::new();
        for ((boss, _), word) in std::mem::take(&mut *self.waiting.lock().unwrap()) {
            said.entry(boss).or_default().push(word);
        }
        for (boss, words) in said {
            if let Err(e) = branch_needs::keep(profile, &boss.to_string(), words.clone()) {
                eprintln!("what a boss's runs need of branches here isn't kept: {e:#}");
                let mut waiting = self.waiting.lock().unwrap();
                for word in words {
                    waiting.entry((boss, word.task_id)).or_insert(word);
                }
            }
        }
    }
}

/// The boss's runs as last looked at, and what they need.
#[derive(Clone, Default)]
struct Looked {
    version: Option<u64>,
    going: Vec<(PathBuf, Option<SystemTime>, u64)>,
    words: Arc<Words>,
}

impl Looked {
    /// Looks again, working the words out anew only when a run changed. It blocks.
    fn again(self, index: &Arc<RunIndex>, profile: &Profile, boss: &str) -> Self {
        let (runs, progress) = (profile.runs_dir(), profile.runs_in_progress_dir());
        // The journals first: a run is saved before its journal goes.
        let going = journals(&progress);
        if self.version == Some(index.version()) && self.going == going {
            return self;
        }
        let plans = crate::ui::plans_going(&progress);
        let (version, saved) = index.kept();
        let words = branch_needs::words(boss, &saved, &plans, |run, step| {
            runs.join(run).join(format!("{step}.patch")).is_file()
        });
        Self {
            version: Some(version),
            going,
            words: Arc::new(words),
        }
    }
}

/// The journals of the runs going on, each with its modified time and size.
fn journals(dir: &Path) -> Vec<(PathBuf, Option<SystemTime>, u64)> {
    let mut found: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            Some((entry.path(), meta.modified().ok(), meta.len()))
        })
        .collect();
    found.sort();
    found
}

/// What each connected worker was told, and on which connection.
type Told = HashMap<EndpointId, (u64, Arc<Words>)>;

impl Inner {
    /// Tells workers what the runs saved in `profile`, and those going on, need of their
    /// branches, until the agent stops.
    pub(super) async fn watch_branch_needs(self: Arc<Self>, profile: Profile) {
        let mut shutdown = self.shutdown.subscribe();
        let mut connected = self.peer_connected.subscribe();
        let index = RunIndex::open(&profile.runs_dir());
        let boss = self.endpoint.id().to_string();
        let (mut looked, mut told) = (Looked::default(), Told::new());
        loop {
            connected.borrow_and_update();
            let (last, index, profile, boss) =
                (looked.clone(), index.clone(), profile.clone(), boss.clone());
            let look = tokio::task::spawn_blocking(move || last.again(&index, &profile, &boss));
            match look.await {
                Ok(now) => {
                    looked = now;
                    self.tell_branch_needs(&looked.words, &mut told);
                }
                Err(e) => eprintln!("what runs need of workers' branches isn't known: {e}"),
            }
            tokio::select! {
                _ = shutdown.wait_for(|stopping| *stopping) => return,
                _ = connected.changed() => {}
                () = tokio::time::sleep(LOOK_EVERY) => {}
            }
        }
    }

    /// Sends each connected worker its words in `words` that it wasn't told on its connection.
    fn tell_branch_needs(&self, words: &Arc<Words>, told: &mut Told) {
        let peers = self.peers.lock().unwrap();
        told.retain(|peer, _| peers.contains_key(peer));
        for (peer, handle) in peers.iter() {
            let before = told
                .insert(*peer, (handle.conn_id, words.clone()))
                .filter(|(conn_id, _)| *conn_id == handle.conn_id)
                .map(|(_, words)| words);
            if before.as_ref().is_some_and(|b| Arc::ptr_eq(b, words)) {
                continue;
            }
            let before = before.as_ref().and_then(|words| words.get(peer));
            let new: Vec<BranchNeed> = words
                .get(peer)
                .into_iter()
                .flatten()
                .filter(|(task_id, word)| before.and_then(|b| b.get(task_id)) != Some(word))
                .map(|(_, word)| word.clone())
                .collect();
            for branches in new.chunks(PER_MESSAGE) {
                let _ = handle.tx.send(Message::KeptSteps {
                    task_ids: Vec::new(),
                    repairs: Vec::new(),
                    branches: branches.to_vec(),
                });
            }
        }
    }

    /// Keeps what boss `peer` said on connection `conn_id` of the branches its tasks left here.
    /// Its key is the connection's, never one the message names, so it speaks only for its own
    /// tasks.
    pub(super) fn hear_branch_needs(
        self: &Arc<Self>,
        peer: EndpointId,
        conn_id: u64,
        words: Vec<BranchNeed>,
    ) {
        if words.is_empty() || self.heard.profile.is_none() {
            return;
        }
        {
            // An old reader's words may be older than those of the current connection.
            let peers = self.peers.lock().unwrap();
            if peers.get(&peer).map(|handle| handle.conn_id) != Some(conn_id) {
                return;
            }
            let mut waiting = self.heard.waiting.lock().unwrap();
            for word in words {
                let key = (peer, word.task_id);
                if waiting.len() < MAX_HEARD || waiting.contains_key(&key) {
                    waiting.insert(key, word);
                }
            }
        }
        let inner = self.clone();
        tokio::task::spawn_blocking(move || inner.heard.keep());
    }
}

#[cfg(test)]
mod tests {
    use iroh::SecretKey;

    use super::*;
    use crate::agent::tests::{grant, local_peer};
    use crate::agent::{Agent, AgentConfig};
    use crate::audit::AuditLog;
    use crate::branch_needs::tests::{done, failed, merged, ran, run};
    use crate::branch_needs::{Kept, MergedPull, Need};
    use crate::housekeeping::tests::{keeper, task_branch};
    use crate::housekeeping::{Folder, Housekeeping, InUse};
    use crate::plan::StepState;
    use crate::shares::DATA_SHARE;

    const PLAN: &str = "fix @worker:app Fix it\nship after fix pr @worker:app";

    /// Agent `name` with `key`, which trusts `peer` and uses `profile` as boss and as worker.
    fn agent(
        name: &str,
        key: &SecretKey,
        peer: (&str, EndpointId),
        profile: &Profile,
    ) -> AgentConfig {
        let mut config = local_peer(name);
        config.secret_key = key.clone();
        config.trust.allow(grant(peer.0, peer.1, DATA_SHARE));
        config.housekeeping = Some(profile.clone());
        config.branch_needs = Some(profile.clone());
        config
    }

    /// The words `worker` keeps, once the one from `boss` on each of `tasks` is as `is` wants.
    async fn kept_once(
        worker: &Profile,
        boss: EndpointId,
        tasks: impl Iterator<Item = u64> + Clone,
        is: impl Fn(&Need) -> bool,
    ) -> Kept {
        let (path, boss) = (worker.branch_needs_path(), boss.to_string());
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let kept = Kept::load(&path).unwrap_or_default();
                let mut all = tasks.clone();
                if all.all(|task| kept.of(&boss, task).is_some_and(|word| is(&word.need))) {
                    return kept;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("the worker keeps the boss's word")
    }

    /// Issue #4182: a worker connected as a run failed keeps that the run may be resumed. It is
    /// offline as the run that resumes it merges its pull request, and has that word once it is
    /// back, with the pull request and when it merged: its next pass removes the branch, which
    /// it kept until then.
    #[tokio::test]
    async fn a_worker_offline_when_the_run_ended_has_the_word_once_it_is_back() {
        let root = tempfile::tempdir().unwrap();
        let open = |name: &str| Profile::open_in(root.path(), name).unwrap();
        let (at_boss, at_worker) = (open("boss"), open("worker"));
        let (boss_key, worker_key) = (SecretKey::generate(), SecretKey::generate());
        let (boss_id, worker_id) = (boss_key.public(), worker_key.public());
        let serve = || agent("worker", &worker_key, ("boss", boss_id), &at_worker);
        ran(&at_worker, boss_id, &[1, 2]);
        let log = AuditLog::read(&at_worker.audit_path(), usize::MAX).unwrap();
        let ran_at = log.iter().find(|e| e.task_id == 1).unwrap().ts_ms / 1000;
        let repo = crate::worktree::tests::repo().await;
        let branch = format!("p2p/boss/1-{ran_at}");
        task_branch(repo.path(), &branch, "Fix it");
        let keeper = Housekeeping {
            folders: vec![Folder {
                name: DATA_SHARE.into(),
                repo: repo.path().to_owned(),
                base: None,
            }],
            audit: Some(at_worker.audit_path()),
            branch_needs: Some(at_worker.branch_needs_path()),
            ..keeper(root.path())
        };
        let (worker, _we) = Agent::bind(serve()).await.unwrap();
        let config = agent("boss", &boss_key, ("worker", worker_id), &at_boss);
        let (boss, _be) = Agent::bind(config).await.unwrap();
        boss.connect(worker.addr()).await.unwrap();

        let mut did = done(worker_id, boss_id, 1, Some("patch"));
        if let StepState::Done { evidence, .. } = &mut did {
            evidence.as_mut().unwrap().finished_unix = ran_at;
        }
        let fix = ("fix", did);
        let broke = run("r1", PLAN, &[fix.clone(), ("ship", failed())], 10);
        broke.save(&at_boss.runs_dir()).unwrap();
        let may_resume = Need::MayResume {
            stopped: false,
            patch_not_kept: false,
            strict: false,
        };
        kept_once(&at_worker, boss_id, 1..=1, |need| *need == may_resume).await;

        worker.shutdown().await;
        let ship = ("ship", merged(worker_id, boss_id, 2, 9));
        let mut ended = run("r2", PLAN, &[fix, ship], 2_000);
        ended.resumes = Some("r1".into());
        ended.save(&at_boss.runs_dir()).unwrap();
        let plan = keeper.plan(&InUse::default(), SystemTime::now());
        assert_eq!(plan.items().count(), 0);
        assert_eq!(plan.kept[0].why, "run r1 failed and may be resumed");

        let (worker, _we) = Agent::bind(serve()).await.unwrap();
        boss.connect(worker.addr()).await.unwrap();
        let landed = Need::Merged {
            pulls: vec![MergedPull {
                number: 9,
                at: 1_002,
            }],
        };
        let kept = kept_once(&at_worker, boss_id, 1..=2, |need| *need == landed).await;
        assert_eq!(kept.of(&boss_id.to_string(), 1).unwrap().run, "r2");
        let record = keeper.run(&InUse::default());
        assert_eq!(record.removed.len(), 1, "{record:?}");
        let removed = &record.removed[0];
        assert!(removed.name.ends_with(&branch), "{removed:?}");
        let landed = "its plan's pull request #9 merged ";
        assert!(removed.why.starts_with(landed), "{removed:?}");
        boss.shutdown().await;
        worker.shutdown().await;
    }

    /// Issue #4182: runs that ended before their boss's agent started, as those before this
    /// release did, are told from their saved records, for more tasks than one message takes.
    #[tokio::test]
    async fn runs_that_ended_before_the_boss_started_are_told_in_several_messages() {
        let root = tempfile::tempdir().unwrap();
        let open = |name: &str| Profile::open_in(root.path(), name).unwrap();
        let (at_boss, at_worker) = (open("boss"), open("worker"));
        let (boss_key, worker_key) = (SecretKey::generate(), SecretKey::generate());
        let (boss_id, worker_id) = (boss_key.public(), worker_key.public());
        let tasks = 1..=(2 * PER_MESSAGE as u64 + 50);
        ran(&at_worker, boss_id, &tasks.clone().collect::<Vec<_>>());
        for fix in tasks.clone().step_by(2) {
            let states = [
                ("fix", done(worker_id, boss_id, fix, None)),
                ("ship", merged(worker_id, boss_id, fix + 1, 9)),
            ];
            let ended = run(&format!("r{fix}"), PLAN, &states, 2_000 + fix);
            ended.save(&at_boss.runs_dir()).unwrap();
        }

        let config = agent("worker", &worker_key, ("boss", boss_id), &at_worker);
        let (worker, _we) = Agent::bind(config).await.unwrap();
        let config = agent("boss", &boss_key, ("worker", worker_id), &at_boss);
        let (boss, _be) = Agent::bind(config).await.unwrap();
        boss.connect(worker.addr()).await.unwrap();
        let landed = |need: &Need| matches!(need, Need::Merged { .. });
        kept_once(&at_worker, boss_id, tasks, landed).await;
        boss.shutdown().await;
        worker.shutdown().await;
    }

    /// Issue #4182: a peer's word on a task another boss gave the worker is refused, though its
    /// word on its own task, told with it, is kept.
    #[tokio::test]
    async fn a_word_from_another_peer_than_the_tasks_boss_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let open = |name: &str| Profile::open_in(root.path(), name).unwrap();
        let (at_other, at_worker) = (open("other"), open("worker"));
        let (other_key, worker_key) = (SecretKey::generate(), SecretKey::generate());
        let (other_id, worker_id) = (other_key.public(), worker_key.public());
        let boss_id = SecretKey::generate().public();
        ran(&at_worker, boss_id, &[1]);
        ran(&at_worker, other_id, &[2]);
        // Its record claims it gave both tasks.
        let states = [
            ("fix", done(worker_id, other_id, 1, None)),
            ("ship", merged(worker_id, other_id, 2, 9)),
        ];
        let claimed = run("r1", PLAN, &states, 10);
        claimed.save(&at_other.runs_dir()).unwrap();

        let config = agent("worker", &worker_key, ("other", other_id), &at_worker);
        let (worker, _we) = Agent::bind(config).await.unwrap();
        let config = agent("other", &other_key, ("worker", worker_id), &at_other);
        let (other, _oe) = Agent::bind(config).await.unwrap();
        other.connect(worker.addr()).await.unwrap();
        let landed = |need: &Need| matches!(need, Need::Merged { .. });
        let kept = kept_once(&at_worker, other_id, 2..=2, landed).await;
        assert_eq!(kept.of(&other_id.to_string(), 1), None);
        assert_eq!(kept.of(&boss_id.to_string(), 1), None);
        other.shutdown().await;
        worker.shutdown().await;
    }
}
