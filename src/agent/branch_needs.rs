//! Tells each worker what this agent's runs still need of the branches their steps' tasks left
//! there (#4182, see [`crate::branch_needs`]), in the `branches` of [`Message::KeptSteps`]: all
//! of it as the worker connects, and what changed since while it stays connected. As a worker,
//! it keeps what its bosses say.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use iroh::EndpointId;
use tokio::sync::Notify;

use super::{Agent, Inner, Message};
use crate::branch_needs::{self, BranchNeed, Need, PER_MESSAGE, Words};
use crate::profile::Profile;
use crate::runs::index::RunIndex;
use crate::ui::GoingPlan;

/// How often the boss looks whether its runs changed, for the workers connected meanwhile.
const LOOK_EVERY: Duration = Duration::from_millis(if cfg!(test) { 100 } else { 30_000 });
/// How long the worker waits before it tries again to keep words it couldn't.
const KEEP_AGAIN: Duration = LOOK_EVERY;
/// The most words waiting to be kept.
const MAX_HEARD: usize = 20_000;

/// The runs going on that resume a run and have no journal, each with the run it resumes.
pub(super) type Resuming = BTreeMap<String, String>;

/// A resumed run going on, until this is dropped (see [`Agent::resume_in_progress`]).
pub(crate) struct ResumeGoing {
    inner: Arc<Inner>,
    run: String,
}

impl Drop for ResumeGoing {
    fn drop(&mut self) {
        self.inner.resuming.send_modify(|resuming| {
            resuming.remove(&self.run);
        });
    }
}

impl Agent {
    /// Has run `run`, which resumes `earlier`, speak for that run's branches while it goes on.
    /// Only the web UI's runs have a journal that says so. Drop it once the run is saved.
    pub(crate) fn resume_in_progress(&self, run: &str, earlier: &str) -> ResumeGoing {
        self.inner.resuming.send_modify(|resuming| {
            resuming.insert(run.to_owned(), earlier.to_owned());
        });
        ResumeGoing {
            inner: self.inner.clone(),
            run: run.to_owned(),
        }
    }

    /// Has the workers told at once what changed as a run whose journal was just kept started,
    /// rather than at the next look.
    pub(crate) fn run_kept(&self) {
        self.inner.resuming.send_modify(|_| {});
    }

    /// Tells workers what `profile`'s runs need of their branches from now on, for an agent
    /// started without [`AgentConfig::branch_needs`](super::AgentConfig::branch_needs).
    pub(crate) fn say_branch_needs(&self, profile: &Profile) {
        tokio::spawn(self.inner.clone().watch_branch_needs(profile.clone()));
    }
}

/// What this agent's bosses said of its tasks' branches, until it is kept in its profile.
pub(super) struct Heard {
    /// None: it cleans no branches, so it keeps none of it.
    profile: Option<Profile>,
    /// The last word on each task: a newer one replaces it. A word waits until it is kept, so
    /// who looks here, then in the profile, misses none.
    waiting: Mutex<BTreeMap<(EndpointId, u64), BranchNeed>>,
    /// The connection each boss last spoke on, and its tasks whose last word there says later
    /// plans superseded their run. Such a run may be resumed while its boss is away, so the word
    /// frees no branch until the boss says it again.
    superseded: Mutex<HashMap<EndpointId, (u64, BTreeSet<u64>)>>,
    /// Wakes [`Inner::keep_branch_needs`] when a word came.
    came: Notify,
}

impl Heard {
    pub(super) fn new(profile: Option<Profile>) -> Self {
        Self {
            profile,
            waiting: Mutex::default(),
            superseded: Mutex::default(),
            came: Notify::new(),
        }
    }

    /// Hears `words` from `boss` on its current connection, `conn_id`. One there is no room for
    /// is dropped, and frees no branch: neither does what the boss said before of its task being
    /// superseded.
    fn hear(&self, boss: EndpointId, conn_id: u64, words: Vec<BranchNeed>) {
        let mut waiting = self.waiting.lock().unwrap();
        let mut superseded = self.superseded.lock().unwrap();
        let (on, tasks) = superseded.entry(boss).or_default();
        if *on != conn_id {
            (*on, *tasks) = (conn_id, BTreeSet::new());
        }
        for word in words {
            let (task_id, key) = (word.task_id, (boss, word.task_id));
            let fits = waiting.len() < MAX_HEARD || waiting.contains_key(&key);
            let heard = word.is_sound() && fits;
            if heard && matches!(word.need, Need::Superseded { .. }) && tasks.len() < MAX_HEARD {
                tasks.insert(task_id);
            } else {
                tasks.remove(&task_id);
            }
            if heard {
                waiting.insert(key, word);
            }
        }
    }

    /// The tasks of each boss connected now, by `connected`'s connection ids, whose last word on
    /// that connection says later plans superseded their run.
    pub(super) fn superseded(
        &self,
        connected: &HashMap<EndpointId, u64>,
    ) -> BTreeMap<String, BTreeSet<u64>> {
        let superseded = self.superseded.lock().unwrap();
        superseded
            .iter()
            .filter(|(boss, (on, tasks))| connected.get(*boss) == Some(on) && !tasks.is_empty())
            .map(|(boss, (_, tasks))| (boss.to_string(), tasks.clone()))
            .collect()
    }

    /// The words waiting to be kept, each with its boss's endpoint id.
    pub(super) fn waiting(&self) -> Vec<(String, BranchNeed)> {
        let waiting = self.waiting.lock().unwrap();
        waiting
            .iter()
            .map(|((boss, _), word)| (boss.to_string(), word.clone()))
            .collect()
    }

    /// The word of the boss with endpoint id `boss` on its task `task_id`, if one waits.
    pub(super) fn word(&self, boss: &str, task_id: u64) -> Option<BranchNeed> {
        let boss = boss.parse().ok()?;
        self.waiting.lock().unwrap().get(&(boss, task_id)).cloned()
    }

    /// Keeps the words waiting; those it can't keep go on waiting. It blocks. Only one call
    /// runs at a time, so an older word never replaces a newer one.
    fn keep(&self) -> anyhow::Result<()> {
        let Some(profile) = &self.profile else {
            return Ok(());
        };
        let mut said: BTreeMap<EndpointId, Vec<BranchNeed>> = BTreeMap::new();
        for ((boss, _), word) in self.waiting.lock().unwrap().iter() {
            said.entry(*boss).or_default().push(word.clone());
        }
        let mut all = Ok(());
        for (boss, words) in said {
            if let Err(e) = branch_needs::keep(profile, &boss.to_string(), words.clone()) {
                all = Err(e);
                continue;
            }
            let mut waiting = self.waiting.lock().unwrap();
            for word in words {
                let key = (boss, word.task_id);
                // A newer one that came meanwhile waits still.
                if waiting.get(&key) == Some(&word) {
                    waiting.remove(&key);
                }
            }
        }
        all
    }
}

/// The boss's runs as last looked at, and what they need.
#[derive(Clone, Default)]
struct Looked {
    version: Option<u64>,
    going: Vec<(PathBuf, Option<SystemTime>, u64)>,
    resuming: Resuming,
    peers: BTreeMap<String, String>,
    words: Arc<Words>,
}

impl Looked {
    /// Looks again, with the runs `resuming` others and the endpoint ids of `peers` by name now,
    /// working the words out anew only when any of it changed. It blocks.
    fn again(
        self,
        index: &Arc<RunIndex>,
        profile: &Profile,
        boss: &str,
        resuming: Resuming,
        peers: BTreeMap<String, String>,
    ) -> Self {
        let (runs, progress) = (profile.runs_dir(), profile.runs_in_progress_dir());
        // The journals first, as `resuming`: a run is saved before its journal goes.
        let going = journals(&progress);
        if self.version == Some(index.version())
            && self.going == going
            && self.resuming == resuming
            && self.peers == peers
        {
            return self;
        }
        let mut plans = crate::ui::plans_going(&progress);
        // The steps it reuses are told from the saved run it resumes.
        plans.extend(resuming.iter().map(|(run, earlier)| GoingPlan {
            run_id: run.clone(),
            resumes: Some(earlier.clone()),
            plan: 0,
            text: String::new(),
            started: 0,
            tracked: None,
            finished: BTreeMap::new(),
            running: BTreeMap::new(),
            retries: crate::plan::Retries::default(),
        }));
        let (version, saved) = index.kept();
        let words = branch_needs::words(boss, &saved, &plans, &peers, |run, step| {
            runs.join(run).join(format!("{step}.patch")).is_file()
        });
        Self {
            version: Some(version),
            going,
            resuming,
            peers,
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
        let mut resuming = self.resuming.subscribe();
        let index = RunIndex::open(&profile.runs_dir());
        let boss = self.endpoint.id().to_string();
        let (mut looked, mut told) = (Looked::default(), Told::new());
        loop {
            connected.borrow_and_update();
            let resumes = resuming.borrow_and_update().clone();
            let peers: BTreeMap<String, String> = {
                let trust = self.trust.lock().unwrap();
                let ids = trust
                    .peers
                    .iter()
                    .map(|p| (p.name.clone(), p.id.to_string()));
                ids.collect()
            };
            let (last, index, profile, boss) =
                (looked.clone(), index.clone(), profile.clone(), boss.clone());
            let look = tokio::task::spawn_blocking(move || {
                last.again(&index, &profile, &boss, resumes, peers)
            });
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
                _ = resuming.changed() => {}
                () = tokio::time::sleep(LOOK_EVERY) => {}
            }
        }
    }

    /// Keeps the bosses' words in the profile as they come, until the agent stops. Those it
    /// couldn't keep it tries again on its own: a boss says a word once on a connection.
    pub(super) async fn keep_branch_needs(self: Arc<Self>) {
        let mut shutdown = self.shutdown.subscribe();
        let mut failing = false;
        loop {
            let stopping = tokio::select! {
                _ = shutdown.wait_for(|stopping| *stopping) => true,
                () = self.heard.came.notified() => false,
                () = tokio::time::sleep(KEEP_AGAIN), if failing => false,
            };
            let inner = self.clone();
            let kept = tokio::task::spawn_blocking(move || inner.heard.keep()).await;
            let kept = kept.unwrap_or_else(|e| Err(e.into()));
            if let Err(e) = &kept
                && !failing
            {
                eprintln!(
                    "what a boss's runs need of branches here isn't kept yet, and is tried \
                     again: {e:#}"
                );
            }
            failing = kept.is_err();
            if stopping {
                return;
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
    pub(super) fn hear_branch_needs(&self, peer: EndpointId, conn_id: u64, words: Vec<BranchNeed>) {
        if words.is_empty() || self.heard.profile.is_none() {
            return;
        }
        {
            // An old reader's words may be older than those of the current connection.
            let peers = self.peers.lock().unwrap();
            if peers.get(&peer).map(|handle| handle.conn_id) != Some(conn_id) {
                return;
            }
            self.heard.hear(peer, conn_id, words);
        }
        self.heard.came.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use iroh::SecretKey;

    use super::*;
    use crate::agent::tests::{grant, local_peer};
    use crate::agent::{Agent, AgentConfig};
    use crate::audit::{AuditEntry, AuditLog, Outcome};
    use crate::branch_needs::tests::{
        UNFINISHED, cut_short, done, failed, merged, on_issue_10, ran, run, timed_out,
    };
    use crate::branch_needs::{Kept, MergedPull};
    use crate::housekeeping::tests::{keeper, task_branch};
    use crate::housekeeping::{Folder, Housekeeping, InUse, Policy};
    use crate::llm::{Access, LlmTask, Provider};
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

    /// Issue #4837: a worker keeps the branch of a step whose timeout ended its run, past the
    /// limit for unfinished work, as its boss says a resume may go on from it. Its boss's word
    /// has it removed once the step passed in a resume, once a resume's newer kept work replaced
    /// it, and once its run can't be resumed any more; the newer work's branch stays.
    #[tokio::test]
    async fn a_timed_out_steps_branch_stays_until_its_boss_says_no_resume_needs_it() {
        let root = tempfile::tempdir().unwrap();
        let open = |name: &str| Profile::open_in(root.path(), name).unwrap();
        let (at_boss, at_worker) = (open("boss"), open("worker"));
        let (boss_key, worker_key) = (SecretKey::generate(), SecretKey::generate());
        let (boss_id, worker_id) = (boss_key.public(), worker_key.public());
        let repo = crate::worktree::tests::repo().await;
        let log = AuditLog::new(at_worker.audit_path());
        let now = SystemTime::now();
        let mut left = Vec::new();
        for (task_id, run) in [(1, "r1"), (2, "r2"), (3, "r3"), (4, "r2-again")] {
            let task = LlmTask::new(Provider::Copilot, "Fix it");
            let stopped = Ok("It was cancelled.".to_owned());
            let access = Some(Access::Full);
            let mut entry =
                AuditEntry::new("boss", &boss_id, task_id, &task, access, &stopped, now);
            entry.outcome = Outcome::Cancelled;
            entry.timed_out = true;
            entry.origin = Some(format!("step fix of run {run}"));
            log.record(&entry);
            let branch = format!("p2p/boss/{task_id}-{}", entry.ts_ms / 1000);
            task_branch(repo.path(), &branch, "Fix it (unfinished)");
            left.push(format!("{DATA_SHARE}: {branch}"));
        }
        // No limit, so only what the boss says keeps a branch.
        let keeper = Housekeeping {
            policy: Policy {
                branches: Duration::ZERO,
                ..Policy::default()
            },
            folders: vec![Folder {
                name: DATA_SHARE.into(),
                repo: repo.path().to_owned(),
                base: None,
            }],
            audit: Some(at_worker.audit_path()),
            branch_needs: Some(at_worker.branch_needs_path()),
            ..keeper(root.path())
        };
        let ended = |id: &str, states: &[(&str, StepState)], cut: &[(u64, u64)]| {
            timed_out(id, (boss_id, worker_id), states, cut_short(cut))
        };
        let broke = [("fix", failed())];
        for (task_id, id) in [(1, "r1"), (2, "r2"), (3, "r3")] {
            let run = ended(id, &broke, &[(task_id, 3)]);
            run.save(&at_boss.runs_dir()).unwrap();
        }
        let config = agent("worker", &worker_key, ("boss", boss_id), &at_worker);
        let (worker, _we) = Agent::bind(config).await.unwrap();
        let config = agent("boss", &boss_key, ("worker", worker_id), &at_boss);
        let (boss, _be) = Agent::bind(config).await.unwrap();
        boss.connect(worker.addr()).await.unwrap();
        kept_once(&at_worker, boss_id, 1..=3, |need| *need == UNFINISHED).await;
        let record = keeper.run(&InUse::default());
        assert!(record.removed.is_empty(), "{record:?}");

        let passed = [
            ("fix", done(worker_id, boss_id, 9, Some("patch"))),
            ("ship", failed()),
        ];
        let mut again = [
            ended("r1-again", &passed, &[]),
            ended("r2-again", &broke, &[(4, 2)]),
            ended("r3-again", &broke, &[]),
        ];
        for (run, earlier) in again.iter_mut().zip(["r1", "r2", "r3"]) {
            run.resumes = Some(earlier.into());
        }
        again[2].plan_text = "fix @worker:app no-longer-an-option=1 colour\nfix twice".into();
        for run in again {
            run.save(&at_boss.runs_dir()).unwrap();
        }
        for (task_id, need) in [
            (1, Need::StepPassed),
            (2, Need::Replaced),
            (3, Need::NotResumable),
            (4, UNFINISHED),
        ] {
            kept_once(&at_worker, boss_id, task_id..=task_id, |said| *said == need).await;
        }
        let record = keeper.run(&InUse::default());
        let removed: Vec<&str> = record.removed.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(removed, left[..3], "{record:?}");
        let plan = keeper.plan(&InUse::default(), SystemTime::now());
        assert_eq!(plan.kept.len(), 1, "{plan:?}");
        assert_eq!(plan.kept[0].name, left[3]);
        boss.shutdown().await;
        worker.shutdown().await;
    }

    /// Issue #4182: a word the worker can't write to its profile counts in its housekeeping
    /// meanwhile, and is kept once it can, though its boss says nothing more.
    #[tokio::test]
    async fn a_word_that_could_not_be_kept_is_kept_later_without_another_message() {
        let root = tempfile::tempdir().unwrap();
        let open = |name: &str| Profile::open_in(root.path(), name).unwrap();
        let (at_boss, at_worker) = (open("boss"), open("worker"));
        let (boss_key, worker_key) = (SecretKey::generate(), SecretKey::generate());
        let (boss_id, worker_id) = (boss_key.public(), worker_key.public());
        ran(&at_worker, boss_id, &[1]);
        let fix = ("fix", done(worker_id, boss_id, 1, None));
        let broke = run("r1", PLAN, &[fix, ("ship", failed())], 10);
        broke.save(&at_boss.runs_dir()).unwrap();
        // A folder where the words' file goes: they can't be written.
        let path = at_worker.branch_needs_path();
        std::fs::create_dir_all(path.join("in-the-way")).unwrap();

        let config = agent("worker", &worker_key, ("boss", boss_id), &at_worker);
        let (worker, _we) = Agent::bind(config).await.unwrap();
        let config = agent("boss", &boss_key, ("worker", worker_id), &at_boss);
        let (boss, _be) = Agent::bind(config).await.unwrap();
        boss.connect(worker.addr()).await.unwrap();
        tokio::time::timeout(Duration::from_secs(20), async {
            while worker.housekeeping_in_use().said.is_empty() {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("the worker hears the boss's word");
        let inner = worker.inner.clone();
        let tried = tokio::task::spawn_blocking(move || inner.heard.keep()).await;
        tried.unwrap().expect_err("it can't be written");
        let said = worker.housekeeping_in_use().said;
        assert_eq!((said.len(), said[0].1.task_id), (1, 1));

        std::fs::remove_dir_all(&path).unwrap();
        let may_resume = |need: &Need| matches!(need, Need::MayResume { .. });
        let kept = kept_once(&at_worker, boss_id, 1..=1, may_resume).await;
        assert_eq!(kept.of(&boss_id.to_string(), 1), Some(&said[0].1));
        boss.shutdown().await;
        worker.shutdown().await;
    }

    /// Issue #4182: once as many words wait as the worker holds, one more is dropped, and what
    /// the boss said before of that task being superseded frees its branch no longer. What it
    /// said on an earlier connection doesn't either.
    #[test]
    fn a_word_there_is_no_room_for_leaves_its_branch_kept() {
        let heard = Heard::new(None);
        let boss = SecretKey::generate().public();
        let word = |task_id, need| BranchNeed {
            task_id,
            run: "r1".into(),
            step: "fix".into(),
            ended: 1_000,
            need,
        };
        let superseded = |task_id| {
            let run = "r2".to_owned();
            word(task_id, Need::Superseded { run, at: 2_000 })
        };
        let freed = |conn_id| heard.superseded(&HashMap::from([(boss, conn_id)]));
        let tasks = |ids: &[u64]| {
            BTreeMap::from([(
                boss.to_string(),
                ids.iter().copied().collect::<BTreeSet<_>>(),
            )])
        };
        heard.hear(boss, 1, vec![superseded(1), superseded(2)]);
        assert_eq!(freed(1), tasks(&[1, 2]));
        // Those are kept in the profile, and others wait.
        heard.waiting.lock().unwrap().clear();
        let others = (10..).take(MAX_HEARD);
        heard.hear(boss, 1, others.map(|id| word(id, Need::Going)).collect());
        heard.hear(boss, 1, vec![word(1, Need::Going)]);
        assert_eq!(heard.word(&boss.to_string(), 1), None, "it is dropped");
        assert_eq!(freed(1), tasks(&[2]));

        assert_eq!(freed(2), BTreeMap::new());
        assert_eq!(heard.superseded(&HashMap::new()), BTreeMap::new());
        heard.hear(boss, 2, vec![word(10, Need::Going)]);
        assert_eq!(freed(2), BTreeMap::new());
    }

    /// Issue #4182: a worker's kept word that a run was superseded frees no branch until its
    /// boss, connected, says it again. As a resume of that run starts it no longer does, and
    /// does again once that resume ended; once the boss is gone it doesn't.
    #[tokio::test]
    async fn a_superseded_run_frees_its_branches_only_while_its_boss_is_connected_and_says_so() {
        let root = tempfile::tempdir().unwrap();
        let open = |name: &str| Profile::open_in(root.path(), name).unwrap();
        let (at_boss, at_worker) = (open("boss"), open("worker"));
        let (boss_key, worker_key) = (SecretKey::generate(), SecretKey::generate());
        let (boss_id, worker_id) = (boss_key.public(), worker_key.public());
        ran(&at_worker, boss_id, &[1, 2, 3]);
        let text = "fix @worker:app issue=#10 Fix it\nship after fix pr @worker:app";
        let fix = |task_id| ("fix", done(worker_id, boss_id, task_id, Some("patch")));
        let broke = run("r1", text, &[fix(1), ("ship", failed())], 10);
        let ship = ("ship", merged(worker_id, boss_id, 3, 9));
        let landed = run("r2", text, &[fix(2), ship], 2_000);
        for record in [on_issue_10(broke, 11, false), on_issue_10(landed, 12, true)] {
            record.save(&at_boss.runs_dir()).unwrap();
        }
        let known = BranchNeed {
            task_id: 1,
            run: "r1".into(),
            step: "fix".into(),
            ended: 1_001,
            need: Need::Superseded {
                run: "r2".into(),
                at: 2_000,
            },
        };
        let boss_name = boss_id.to_string();
        branch_needs::keep(&at_worker, &boss_name, vec![known]).unwrap();

        let config = agent("worker", &worker_key, ("boss", boss_id), &at_worker);
        let (worker, _we) = Agent::bind(config).await.unwrap();
        let none = BTreeMap::new();
        assert_eq!(worker.housekeeping_in_use().superseded, none);
        let once = async |wanted: &BTreeMap<String, BTreeSet<u64>>| {
            tokio::time::timeout(Duration::from_secs(20), async {
                while worker.housekeeping_in_use().superseded != *wanted {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            })
            .await
            .expect("the worker hears what its boss says")
        };
        let config = agent("boss", &boss_key, ("worker", worker_id), &at_boss);
        let (boss, _be) = Agent::bind(config).await.unwrap();
        boss.connect(worker.addr()).await.unwrap();
        let freed = BTreeMap::from([(boss_name, BTreeSet::from([1]))]);
        once(&freed).await;
        let resumed = boss.resume_in_progress("r3", "r1");
        once(&none).await;
        kept_once(&at_worker, boss_id, 1..=1, |need| *need == Need::Going).await;
        drop(resumed);
        once(&freed).await;
        boss.shutdown().await;
        once(&none).await;
        worker.shutdown().await;
    }

    /// Issue #4182: a boss that disconnects after a pass planned to delete a superseded run's
    /// branch may resume that run unheard, so the pass keeps the branch. One that runs once the
    /// boss is back and said again that the run was superseded deletes it.
    #[tokio::test]
    async fn a_boss_gone_since_a_pass_planned_a_superseded_runs_removal_keeps_the_branch() {
        let root = tempfile::tempdir().unwrap();
        let open = |name: &str| Profile::open_in(root.path(), name).unwrap();
        let (at_boss, at_worker) = (open("boss"), open("worker"));
        let (boss_key, worker_key) = (SecretKey::generate(), SecretKey::generate());
        let (boss_id, worker_id) = (boss_key.public(), worker_key.public());
        ran(&at_worker, boss_id, &[1, 2, 3]);
        let log = AuditLog::read(&at_worker.audit_path(), usize::MAX).unwrap();
        let ran_at = log.iter().find(|e| e.task_id == 1).unwrap().ts_ms / 1000;
        let repo = crate::worktree::tests::repo().await;
        task_branch(repo.path(), &format!("p2p/boss/1-{ran_at}"), "Fix it");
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
        let text = "fix @worker:app issue=#10 Fix it\nship after fix pr @worker:app";
        let mut did = done(worker_id, boss_id, 1, Some("patch"));
        if let StepState::Done { evidence, .. } = &mut did {
            evidence.as_mut().unwrap().finished_unix = ran_at;
        }
        let broke = run("r1", text, &[("fix", did), ("ship", failed())], 10);
        let redone = ("fix", done(worker_id, boss_id, 2, Some("patch")));
        let ship = ("ship", merged(worker_id, boss_id, 3, 9));
        let landed = run("r2", text, &[redone, ship], 2_000);
        for record in [on_issue_10(broke, 11, false), on_issue_10(landed, 12, true)] {
            record.save(&at_boss.runs_dir()).unwrap();
        }

        let config = agent("worker", &worker_key, ("boss", boss_id), &at_worker);
        let (worker, _we) = Agent::bind(config).await.unwrap();
        let says_so = async |wanted: bool| {
            tokio::time::timeout(Duration::from_secs(20), async {
                while worker.housekeeping_in_use().superseded.is_empty() == wanted {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            })
            .await
            .expect("the worker hears its boss, or that it is gone")
        };
        let serve = || agent("boss", &boss_key, ("worker", worker_id), &at_boss);
        let (boss, _be) = Agent::bind(serve()).await.unwrap();
        boss.connect(worker.addr()).await.unwrap();
        says_so(true).await;
        let planned = worker.housekeeping_in_use();
        let plan = keeper.plan(&planned, SystemTime::now());
        assert_eq!(plan.items().count(), 1, "{:?}", plan.kept);
        boss.shutdown().await;
        says_so(false).await;
        let record = keeper.run_hearing(&planned, &*worker.inner);
        assert!(record.removed.is_empty(), "{record:?}");

        let (boss, _be) = Agent::bind(serve()).await.unwrap();
        boss.connect(worker.addr()).await.unwrap();
        says_so(true).await;
        let record = keeper.run_hearing(&worker.housekeeping_in_use(), &*worker.inner);
        assert_eq!(record.removed.len(), 1, "{record:?}");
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
