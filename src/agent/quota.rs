//! A requester's hourly task quota on this agent (#2205, `proofkin peers allow
//! --tasks-per-hour`): the tasks it admitted from the requester in the last hour, against the
//! limit its allowlist entry sets. A pull request step's rounds on its branch count once, as the
//! step's task. The requester learns where its quota stands with this agent's load and with
//! each answer to its tasks, and a refusal for the quota is marked apart from other refusals
//! (see [`TaskQuota`]).

use std::collections::VecDeque;
use std::time::Instant;

use anyhow::{Context, Result};
use iroh::EndpointId;

use super::{Agent, HOUR, Inner, TaskRun, dial};
use crate::llm::LlmTask;
use crate::protocol::{CountedStep, Message, Origin, TaskQuota};
use crate::trust::TrustStore;

/// A pull request step, by its run and its name on its requester's side and the branch its pull
/// request is on: its review, CI-fix and conflict rounds count once toward its requester's
/// quota, as the step's task. The requester names the run and the step, so a task on another
/// branch, another pull request, counts as a new task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct StepKey {
    run: Option<String>,
    step: String,
    branch: String,
}

impl StepKey {
    /// Pull request step `step` of run `run`, on branch `branch`.
    pub(super) fn new(run: Option<String>, step: String, branch: String) -> Self {
        Self { run, step, branch }
    }

    /// The pull request step `task` is, as `origin` names it, on the branch `task` follows;
    /// none for any other task.
    pub(super) fn of(task: &LlmTask, origin: Option<&Origin>) -> Option<Self> {
        let pull = task.pull_request.as_ref()?;
        let origin = origin?;
        Some(Self {
            run: origin.run.clone(),
            step: origin.step.clone()?,
            branch: pull.branch.clone(),
        })
    }

    /// The step a quota report names as counted already.
    pub(super) fn reported(step: &CountedStep) -> Self {
        Self::new(step.run.clone(), step.step.clone(), step.branch.clone())
    }

    fn counted(&self) -> CountedStep {
        CountedStep {
            run: self.run.clone(),
            step: self.step.clone(),
            branch: self.branch.clone(),
        }
    }
}

/// The tasks this agent admitted from one requester in the last hour: when, and the pull
/// request step each was, if one.
#[derive(Debug, Default)]
pub(super) struct TaskWindow {
    admitted: VecDeque<(Instant, Option<StepKey>)>,
}

impl TaskWindow {
    /// Forgets the tasks an hour old at `now`.
    fn prune(&mut self, now: Instant) {
        while self
            .admitted
            .front()
            .is_some_and(|(at, _)| now.saturating_duration_since(*at) >= HOUR)
        {
            self.admitted.pop_front();
        }
    }

    /// Whether a task of pull request step `step` (none: any other task) counts at `now`: not
    /// a round of a step already counted in the last hour.
    pub(super) fn counts(&mut self, step: Option<&StepKey>, now: Instant) -> bool {
        self.prune(now);
        step.is_none_or(|step| !self.admitted.iter().any(|(_, s)| s.as_ref() == Some(step)))
    }

    /// Counts a task admitted at `now`, unless it is a round of a step already counted.
    pub(super) fn admit(&mut self, step: Option<StepKey>, now: Instant) {
        if self.counts(step.as_ref(), now) {
            self.admitted.push_back((now, step));
        }
    }

    /// Takes back the task of `step` counted at `at`.
    fn take_back(&mut self, step: Option<&StepKey>, at: Instant) {
        let mut admitted = self.admitted.iter();
        let counted = admitted.position(|(when, of)| *when == at && of.as_ref() == step);
        if let Some(index) = counted {
            self.admitted.remove(index);
        }
    }

    /// The quota of `per_hour` tasks as it stands at `now`.
    pub(super) fn report(&mut self, per_hour: u32, now: Instant) -> TaskQuota {
        self.prune(now);
        let frees_in_secs = self.admitted.front().map(|(at, _)| {
            let left = HOUR.saturating_sub(now.saturating_duration_since(*at));
            left.as_secs() + u64::from(left.subsec_nanos() > 0)
        });
        TaskQuota {
            per_hour,
            used: u32::try_from(self.admitted.len()).unwrap_or(u32::MAX),
            frees_in_secs,
            refused: false,
            steps: self
                .admitted
                .iter()
                .filter_map(|(_, step)| Some(step.as_ref()?.counted()))
                .collect(),
        }
    }
}

/// A task refused because its requester reached its hourly quota here: its answer says so
/// apart from other refusals ([`TaskQuota::refused`]).
#[derive(Debug)]
pub(super) struct QuotaReached(pub(super) String);

impl std::fmt::Display for QuotaReached {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for QuotaReached {}

impl QuotaReached {
    /// Whether `error` refused its task for its requester's quota.
    pub(super) fn is_in(error: &anyhow::Error) -> bool {
        error.chain().any(|e| e.is::<QuotaReached>())
    }
}

impl Inner {
    /// `peer`'s hourly quota here, as `trust` has it now: none when it may not delegate.
    pub(super) fn quota_in(&self, trust: &TrustStore, peer: &EndpointId) -> Option<TaskQuota> {
        let entry = trust.get(peer).filter(|p| p.can_delegate)?;
        let now = Instant::now();
        let mut log = self.task_log.lock().unwrap();
        Some(match log.get_mut(&entry.id) {
            Some(window) => window.report(entry.tasks_per_hour, now),
            None => TaskWindow::default().report(entry.tasks_per_hour, now),
        })
    }

    /// Takes back what admitting `run`, a task of `peer`'s, counted toward its hourly quota, as it
    /// is refused after all and nothing of it ran (#4895), and tells `peer` where that stands.
    pub(super) fn uncount(&self, peer: &EndpointId, run: &mut TaskRun) {
        let Some((entry, at)) = run.in_quota.take() else {
            return;
        };
        if let Some(window) = self.task_log.lock().unwrap().get_mut(&entry) {
            window.take_back(run.step.as_ref(), at);
        }
        self.announce_load_to(&self.slots.lock().unwrap(), peer);
    }

    /// The quota the answer to `peer`'s task carries: marked as what refused it when
    /// `error` is a refusal for it.
    pub(super) fn answer_quota(
        &self,
        peer: &EndpointId,
        error: Option<&anyhow::Error>,
    ) -> Option<TaskQuota> {
        let trust = self.trust.lock().unwrap();
        let mut quota = self.quota_in(&trust, peer)?;
        quota.refused = error.is_some_and(QuotaReached::is_in);
        Some(quota)
    }
}

impl Agent {
    /// Takes peer `id`'s allowlist entry as `saved` has it, which another process changed while
    /// this agent runs (`proofkin peers allow`, #2205): its grants and quota apply from its
    /// next task, a connected peer learns its folders and quota at once, and the agent dials
    /// it. Gives its name.
    pub fn take_saved_peer(&self, saved: &TrustStore, id: EndpointId) -> Result<String> {
        let name = self
            .inner
            .trust
            .lock()
            .unwrap()
            .take_saved(saved, &id)
            .with_context(|| format!("{} isn't on the saved allowlist", id.fmt_short()))?;
        let shares = self.inner.shares_for(&id);
        let reviews = self.inner.reviews_for(&id);
        if let Some(handle) = self.inner.peers.lock().unwrap().get(&id) {
            let _ = handle.tx.send(Message::Shares { shares });
            let _ = handle.tx.send(Message::Reviews { reviews });
        }
        self.inner.refresh_catalog();
        self.announce_load();
        if let Some(addr) = saved.get(&id).map(|p| p.addr()) {
            let inner = self.inner.clone();
            tokio::spawn(async move {
                let _ = dial(inner, addr).await;
            });
        }
        Ok(name)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use iroh::SecretKey;
    use tokio::sync::mpsc;

    use super::*;
    use crate::agent::connections::tests::connected_peer;
    use crate::agent::tests::{grant, local_peer};
    use crate::agent::workspace::Leftovers;
    use crate::agent::{Event, Served};
    use crate::evidence::{Evidence, EvidenceKind};
    use crate::llm::Provider;
    use crate::shares::{DATA_SHARE, ShareStore};

    /// A pull request step's task, on `branch`.
    fn pull_task_on(branch: &str) -> LlmTask {
        let mut task = LlmTask::new(Provider::Copilot, "follow the pull request");
        task.pull_request = Some(Box::new(
            serde_json::from_value(serde_json::json!({
                "branch": branch, "commit": "c0ffee", "title": "Ship it",
            }))
            .unwrap(),
        ));
        task
    }

    fn pull_task() -> LlmTask {
        pull_task_on(SHIP_BRANCH)
    }

    const SHIP_BRANCH: &str = "p2p/boss/1-1796000000";

    fn step_of(run: &str, step: &str) -> Origin {
        Origin {
            run: Some(run.into()),
            step: Some(step.into()),
            ..Origin::default()
        }
    }

    fn pull_step(run: &str, step: &str) -> Option<StepKey> {
        StepKey::of(&pull_task(), Some(&step_of(run, step)))
    }

    fn run(step: Option<StepKey>) -> TaskRun {
        TaskRun {
            granted: None,
            leftovers: Leftovers::new(),
            counted: None,
            sessions: None,
            step,
            in_quota: None,
            left: std::sync::Arc::default(),
        }
    }

    /// A worker that lets `boss` delegate `per_hour` tasks an hour in its data folder, with
    /// `boss` connected to it: what it sends `boss`.
    async fn worker_allowing(
        per_hour: u32,
    ) -> (
        Agent,
        EndpointId,
        mpsc::UnboundedReceiver<Message>,
        mpsc::UnboundedReceiver<Event>,
        tempfile::TempDir,
    ) {
        let data = tempfile::tempdir().unwrap();
        let boss = SecretKey::generate().public();
        let mut config = local_peer("worker");
        config.shares = ShareStore::with_data(data.path().to_path_buf());
        let mut entry = grant("boss", boss, DATA_SHARE);
        entry.tasks_per_hour = per_hour;
        config.trust.allow(entry);
        let (worker, events) = Agent::bind(config).await.unwrap();
        let sent = connected_peer(&worker, boss, 1);
        (worker, boss, sent, events, data)
    }

    /// The quota of the last load among what `sent` has.
    fn load_quota(sent: &mut mpsc::UnboundedReceiver<Message>) -> TaskQuota {
        std::iter::from_fn(|| sent.try_recv().ok())
            .filter_map(|message| match message {
                Message::Load { quota, .. } => Some(quota),
                _ => None,
            })
            .last()
            .expect("a load")
            .expect("with the quota")
    }

    fn served(boss: EndpointId) -> Served {
        let key = SecretKey::generate();
        Served {
            output: "done".into(),
            evidence: Evidence::new(EvidenceKind::Task, "worker", key.public(), boss, 1),
            patch: None,
            ok: true,
            stopped: None,
            model: None,
            fallback: None,
            failed_sign_ins: None,
            usage: None,
            timing: Vec::new(),
            answer: None,
        }
    }

    /// #2205: a pull request step's rounds count once, as the step's task: one of a step
    /// already counted in the hour isn't counted again, while a new step's task is. One
    /// leaves the window an hour after it was admitted.
    #[test]
    fn a_pull_request_steps_rounds_count_once_in_the_hourly_window() {
        let start = Instant::now();
        let mut window = TaskWindow::default();
        let ship = pull_step("r1", "ship");
        assert!(ship.is_some());
        assert!(
            StepKey::of(
                &LlmTask::new(Provider::Copilot, "edit"),
                Some(&step_of("r1", "edit"))
            )
            .is_none(),
            "only a pull request step's rounds count once"
        );
        window.admit(ship.clone(), start);
        window.admit(None, start + Duration::from_secs(60));
        let at = start + Duration::from_secs(120);
        assert_eq!(
            window.report(2, at),
            TaskQuota {
                per_hour: 2,
                used: 2,
                frees_in_secs: Some(3480),
                refused: false,
                // Its requester learns the step counted, as its rounds don't count again.
                steps: vec![CountedStep {
                    run: Some("r1".into()),
                    step: "ship".into(),
                    branch: SHIP_BRANCH.into(),
                }],
            }
        );
        assert!(window.report(2, at).reached());
        // Its CI-fix, review or conflict round: counted already.
        assert!(!window.counts(ship.as_ref(), at));
        window.admit(ship.clone(), at);
        assert_eq!(window.report(2, at).used, 2);
        // A new step's task, or the same step in another run, is a new task.
        assert!(window.counts(None, at));
        assert!(window.counts(pull_step("r2", "ship").as_ref(), at));
        // An hour after the first, its place frees, and the step's next round counts again.
        let later = start + HOUR;
        assert_eq!(window.report(2, later).used, 1);
        assert_eq!(window.report(2, later).frees_in_secs, Some(60));
        assert!(window.counts(ship.as_ref(), later));
    }

    /// #2205: a member tells the boss where its hourly quota stands with its load and in its
    /// answer to each task, admitted or refused, and marks a refusal for the quota apart from
    /// other refusals. A pull request step's round isn't refused at the quota, while a new
    /// step's task is.
    #[tokio::test]
    async fn answers_report_the_hourly_quota_and_mark_a_refusal_for_it() {
        let (worker, boss, mut sent, _events, _data) = worker_allowing(1).await;
        let inner = &worker.inner;
        let pull = pull_task();
        let ship = step_of("r1", "ship");
        inner
            .admit_task(&boss, &pull, &mut run(StepKey::of(&pull, Some(&ship))))
            .unwrap();
        let quota = load_quota(&mut sent);
        assert_eq!((quota.per_hour, quota.used, quota.refused), (1, 1, false));
        assert!(quota.frees_in_secs.is_some_and(|s| s > 3500 && s <= 3600));

        // Admitted: its answer says where the quota stands.
        let answer = inner.task_answer(&boss, 1, Ok(served(boss)), false, None, None);
        let Message::TaskResult {
            ok: true,
            quota: Some(answered),
            ..
        } = answer
        else {
            panic!("{answer:?}")
        };
        assert_eq!((answered.per_hour, answered.used), (1, 1));
        assert!(!answered.refused);

        // The step's next round counts once: at the quota, it isn't refused.
        inner
            .admit_task(&boss, &pull, &mut run(StepKey::of(&pull, Some(&ship))))
            .unwrap();
        // A new step's task is, and its answer marks the refusal as the quota's.
        let edit = LlmTask::new(Provider::Copilot, "edit");
        let error = inner.admit_task(&boss, &edit, &mut run(None)).unwrap_err();
        assert_eq!(
            error.to_string(),
            "worker refused the task: boss reached its limit of 1 tasks per hour"
        );
        let answer = inner.task_answer(&boss, 2, Err(error), true, None, None);
        let Message::TaskResult {
            ok: false,
            refused: true,
            quota: Some(answered),
            ..
        } = answer
        else {
            panic!("{answer:?}")
        };
        assert_eq!((answered.per_hour, answered.used), (1, 1));
        assert!(answered.refused && answered.frees_in_secs.is_some());

        // Any other refusal isn't the quota's.
        let mut elsewhere = edit.clone();
        elsewhere.share = Some("app".into());
        let error = inner
            .admit_task(&boss, &elsewhere, &mut run(None))
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("has not shared a folder named 'app'")
        );
        let answer = inner.task_answer(&boss, 3, Err(error), true, None, None);
        let Message::TaskResult {
            refused: true,
            quota: Some(answered),
            ..
        } = answer
        else {
            panic!("{answer:?}")
        };
        assert!(!answered.refused);
    }

    /// #2205: the requester names a pull request step's run and step, so only a task on the
    /// step's branch is one of its rounds. Another person's peer (5 tasks an hour) that sends
    /// pull request tasks named as the same step, each on a new branch, is refused at the sixth,
    /// while a round of the step on a branch counted already still isn't counted.
    #[tokio::test]
    async fn a_pull_request_task_on_another_branch_counts_as_a_new_task() {
        let per_hour = crate::trust::OTHER_PERSON_TASKS_PER_HOUR;
        let (worker, boss, _sent, _events, _data) = worker_allowing(per_hour).await;
        let inner = &worker.inner;
        let ship = step_of("r1", "ship");
        let admit = |branch: &str| {
            let task = pull_task_on(branch);
            inner.admit_task(&boss, &task, &mut run(StepKey::of(&task, Some(&ship))))
        };
        for n in 1..=per_hour {
            admit(&format!("p2p/boss/{n}-1796000000")).unwrap();
        }
        let error = admit("p2p/boss/6-1796000000").unwrap_err();
        assert!(QuotaReached::is_in(&error), "{error:#}");
        admit(SHIP_BRANCH).unwrap();
        let quota = inner.answer_quota(&boss, None).unwrap();
        assert_eq!((quota.per_hour, quota.used), (per_hour, per_hour));
    }

    /// #2205: a running agent takes an allowlist entry `proofkin peers allow` changed: its
    /// connected peer learns its new quota at once, and the quota counts from the peer's next
    /// task, raised or lowered.
    #[tokio::test]
    async fn a_running_agent_takes_a_changed_quota_from_the_saved_allowlist() {
        let (worker, boss, mut sent, _events, _data) = worker_allowing(1).await;
        let inner = &worker.inner;
        let edit = LlmTask::new(Provider::Copilot, "edit");
        inner.admit_task(&boss, &edit, &mut run(None)).unwrap();
        assert!(inner.admit_task(&boss, &edit, &mut run(None)).is_err());

        let mut saved = worker.trusted();
        let mut set = |per_hour| {
            saved
                .peers
                .iter_mut()
                .find(|p| p.id == boss)
                .unwrap()
                .tasks_per_hour = per_hour;
            saved.clone()
        };
        let raised = set(3);
        let _ = std::iter::from_fn(|| sent.try_recv().ok()).count();
        assert_eq!(worker.take_saved_peer(&raised, boss).unwrap(), "boss");
        let quota = load_quota(&mut sent);
        assert_eq!((quota.per_hour, quota.used), (3, 1));
        inner.admit_task(&boss, &edit, &mut run(None)).unwrap();

        // Lowered, it refuses the peer's next task.
        let lowered = set(2);
        worker.take_saved_peer(&lowered, boss).unwrap();
        assert_eq!(load_quota(&mut sent).per_hour, 2);
        let error = inner.admit_task(&boss, &edit, &mut run(None)).unwrap_err();
        assert!(QuotaReached::is_in(&error), "{error:#}");

        // A peer the saved allowlist doesn't have isn't taken.
        let stranger = SecretKey::generate().public();
        assert!(worker.take_saved_peer(&lowered, stranger).is_err());
        assert!(worker.trusted().get(&stranger).is_none());
    }
}
