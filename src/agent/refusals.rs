//! The models peers' providers refused when sessions of this agent's tasks started there
//! (#1963): kept by peer until the peer runs the model again, for placement to skip the peer
//! for a while (see [`crate::model_refusals`]) and its Peers pane to warn of it. A provider's
//! sign-in that failed there (#4476) is kept with them, until a task of the provider's succeeds.
//!
//! And this agent's own refusal of a task whose model gets a shell from the Copilot CLI, on a
//! Windows machine without a PowerShell 7 for it (#4895). Claude and Codex bring their own.

use std::time::Duration;

use iroh::EndpointId;

use super::{Agent, Event, Inner, PeerInfo};
use crate::factory::routing::Fallback;
use crate::llm::policy::tools::{NO_POWERSHELL, no_powershell};
use crate::llm::{Access, LlmTask, Provider};
use crate::model_refusals::{FailedSignIns, ModelRefused, Refusal};
use crate::protocol::{Message, Progress, RoundSignIn};

/// Whether a model may get the Copilot CLI's shell for `task` at `access`: the task's own, if
/// Copilot runs it, unless it only reads, or that of a pull request step's rounds, when it has
/// any, whose provider only the work they go on with says. A team step's lead and a lead turn
/// only read; the steps of its plan are tasks of their own.
pub(super) fn gets_shell(task: &LlmTask, access: Access) -> bool {
    if access < Access::Full {
        return false;
    }
    match &task.pull_request {
        Some(ask) => !(ask.update_off && ask.comments_off && ask.ci_off),
        None => {
            task.runs_model()
                && task.provider == Provider::Copilot
                && !task.question_only
                && !task.read_only
                && task.lead.is_none()
        }
    }
}

/// Whether `error` refused to run a model that gets a shell, before it was asked anything, for
/// want of a PowerShell 7 (#4895).
pub(super) fn no_powershell_to_run(error: &anyhow::Error) -> bool {
    crate::audit::refused_by(error) == Some("powershell")
}

impl Inner {
    /// Why this agent doesn't take `task`, which it would run with `access` (#4895): its model
    /// would get the Copilot CLI's shell, and by what this agent tells its peers of its tools
    /// ([`super::tool_reports`]) there is no PowerShell 7 for it. It never gets Windows
    /// PowerShell 5.1 instead. A pull request step's is [`Self::rounds_shell_refusal`].
    pub(super) fn shell_refusal(&self, task: &LlmTask, access: Access) -> Option<String> {
        if task.pull_request.is_some() || !gets_shell(task, access) {
            return None;
        }
        self.no_shell_refusal()
    }

    /// Why this agent doesn't take pull request step `task`, which follows work that `work` did:
    /// as [`Self::shell_refusal`], when its rounds run on Copilot here.
    pub(super) fn rounds_shell_refusal(
        &self,
        task: &LlmTask,
        access: Access,
        work: Option<Provider>,
    ) -> Option<String> {
        let serves = self.executor.as_deref()?.providers();
        let runs = crate::pulls::rounds_run_on(work, &serves);
        if runs != Some(Provider::Copilot) || !gets_shell(task, access) {
            return None;
        }
        self.no_shell_refusal()
    }

    fn no_shell_refusal(&self) -> Option<String> {
        let report = self.slots.lock().unwrap().tools.report();
        let help = no_powershell(report.as_deref())?.help();
        let name = &self.name;
        Some(format!(
            "{name} refused the task: its model gets a shell, and {name} {NO_POWERSHELL}: {help}"
        ))
    }
}

impl PeerInfo {
    /// Whether it says that it has no PowerShell 7 for the shell `task`'s model would get there,
    /// and so refuses it (#4895).
    pub fn lacks_shell_for(&self, task: &LlmTask) -> bool {
        let folder = task.share.as_deref().unwrap_or(crate::shares::DATA_SHARE);
        let share = self.shares.iter().find(|share| share.name == folder);
        self.load.is_some_and(|load| load.no_powershell.is_some())
            && share.is_some_and(|share| gets_shell(task, share.access))
    }
}

impl Inner {
    /// Keeps `refused`, which `peer` said of a task of this agent's, as of now, and asks the
    /// peer to list its models again: a list that offers the model is stale. Returns what it
    /// keeps.
    pub(super) fn model_refused(&self, peer: EndpointId, refused: ModelRefused) -> Refusal {
        let wait = *self.model_refusal_wait.lock().unwrap();
        let refusal = Refusal::new(refused, crate::runs::unix_now(), wait);
        {
            let mut kept = self.model_refusals.lock().unwrap();
            let list = kept.entry(peer).or_default();
            list.retain(|kept| {
                kept.sign_in
                    || kept.provider != refusal.provider
                    || !kept.model.eq_ignore_ascii_case(&refusal.model)
            });
            list.push(refusal.clone());
        }
        if let Some(handle) = self.peers.lock().unwrap().get(&peer) {
            let _ = handle.tx.send(Message::ModelsRequest {
                provider: refusal.provider,
            });
        }
        let _ = self.events.send(Event::PeerModels { id: peer });
        refusal
    }

    /// `peer` ran `model` for this agent (as a task's result names it, several
    /// comma-separated): its refusals of it are over.
    pub(super) fn model_ran(&self, peer: EndpointId, model: &str) {
        self.forget_refusals(peer, |refusal| refusal.ran(model));
    }

    /// Forgets `peer`'s refusals that are `over`, and says so when there were any.
    fn forget_refusals(&self, peer: EndpointId, over: impl Fn(&Refusal) -> bool) {
        let mut kept = self.model_refusals.lock().unwrap();
        let Some(list) = kept.get_mut(&peer) else {
            return;
        };
        let before = list.len();
        list.retain(|refusal| !over(refusal));
        if list.len() == before {
            return;
        }
        if list.is_empty() {
            kept.remove(&peer);
        }
        drop(kept);
        let _ = self.events.send(Event::PeerModels { id: peer });
    }

    /// Keeps that `provider`'s sign-in failed on `peer` (`name`) at `at` (#4476), once per
    /// provider, the latest. The feed hears of the first; more of them until a sign-in ends it
    /// only change its time. Returns what it keeps.
    fn sign_in_failed(&self, peer: EndpointId, name: &str, provider: Provider, at: u64) -> Refusal {
        self.keep_sign_in(peer, name, Refusal::signed_out(provider, at))
    }

    /// Keeps the failed sign-in `failure` of `peer` (`name`), as [`Self::sign_in_failed`] says.
    /// One that kept work from the peer still does, though the peer fell back since.
    fn keep_sign_in(&self, peer: EndpointId, name: &str, mut failure: Refusal) -> Refusal {
        let provider = failure.provider;
        let known = {
            let mut kept = self.model_refusals.lock().unwrap();
            let list = kept.entry(peer).or_default();
            let known = list
                .iter()
                .position(|kept| kept.sign_in && kept.provider == provider)
                .map(|index| list.remove(index));
            if let Some(known) = &known {
                failure = Refusal {
                    falls_back: failure.falls_back && known.falls_back,
                    ..Refusal::signed_out(provider, failure.at.max(known.at))
                };
            }
            list.push(failure.clone());
            known.is_some()
        };
        let _ = self.events.send(if known {
            Event::PeerModels { id: peer }
        } else {
            Event::PeerSignIn {
                text: failure.warning(name),
            }
        });
        failure
    }

    /// Reads what `peer` (`name`) answered this agent's task `task_id` with for its provider's
    /// sign-in (#4476): a failure of it is kept and returned, and a task the provider did ends
    /// one kept before. When `peer` fell back to another provider for a failed sign-in, that is
    /// kept too, for its warning only: `peer` still does the provider's work. A `peer` that says
    /// which sign-ins failed is taken at its word ([`Self::keep_sign_ins`]); an older one's error
    /// is read for it. It reads nothing of a team's, a check's or a pull request's task, which
    /// don't say whose sign-in they ran on, nor of one `peer` wasn't given.
    pub(super) fn sign_in_answered(
        &self,
        peer: EndpointId,
        name: &str,
        task_id: u64,
        answer: &Answer<'_>,
    ) -> Option<Refusal> {
        let (provider, kept_work) = {
            let pending = self.pending.lock().unwrap();
            let task = pending.get(&task_id).filter(|task| task.peer == peer)?;
            match &task.request {
                Some(Message::TaskRequest { task, .. }) if task.runs_model() => {
                    (task.provider, task.kept_work)
                }
                _ => return None,
            }
        };
        let said = answer
            .failed_sign_ins
            .map(|said| self.keep_sign_ins(peer, name, provider, said, answer));
        if said.is_none()
            && let Some(Fallback { from, to, error }) = answer.fallback
            && from.provider != to.provider
            && crate::model_refusals::sign_in_failed(from.provider, error, None, false)
        {
            let failure = Refusal {
                falls_back: true,
                ..Refusal::signed_out(from.provider, crate::runs::unix_now())
            };
            self.keep_sign_in(peer, name, failure);
        }
        if answer.ok {
            // Work kept from an earlier member may pass its checks with no model asked.
            if !kept_work || answer.model {
                let ran = answer.fallback.map_or(provider, |fell| fell.to.provider);
                self.forget_refusals(peer, |kept| kept.sign_in && kept.provider == ran);
            }
            return None;
        }
        if let Some(stopped) = said {
            return stopped;
        }
        let failed = crate::model_refusals::sign_in_failed(
            provider,
            answer.output,
            answer.stopped,
            answer.ran,
        );
        failed.then(|| self.sign_in_failed(peer, name, provider, crate::runs::unix_now()))
    }

    /// Keeps each sign-in `peer` (`name`) says failed as it ran a task on `provider` (#4476),
    /// `said`: for its warning only when another provider there did the work. Returns
    /// `provider`'s when the task stopped on failed sign-ins alone, so that it costs nothing and
    /// goes elsewhere. One that also failed for another reason is an ordinary failure.
    fn keep_sign_ins(
        &self,
        peer: EndpointId,
        name: &str,
        provider: Provider,
        said: &FailedSignIns,
        answer: &Answer<'_>,
    ) -> Option<Refusal> {
        let falls_back = answer
            .fallback
            .is_some_and(|fell| !said.providers.contains(&fell.to.provider));
        let mut own = None;
        for (index, failed) in said.providers.iter().enumerate() {
            if said.providers[..index].contains(failed) {
                continue;
            }
            let failure = Refusal {
                falls_back,
                ..Refusal::signed_out(*failed, crate::runs::unix_now())
            };
            let kept = self.keep_sign_in(peer, name, failure);
            if *failed == provider {
                own = Some(kept);
            }
        }
        // Only one that keeps the provider's work from `peer`, or the task could come back to it.
        own.filter(|kept| said.only && kept.stops(provider))
    }

    /// What `progress`, which `peer` said of this agent's task `task_id`, says of the sign-in of
    /// a pull request step's rounds' provider there (#4476), when `peer` didn't say it before:
    /// it repeats it with each progress. With it, whether it is the first this agent hears of
    /// it for that task, as after a restart of this agent.
    pub(super) fn new_round_sign_in(
        &self,
        peer: EndpointId,
        task_id: u64,
        progress: &Progress,
    ) -> Option<(RoundSignIn, bool)> {
        let said = progress.sign_in.as_ref()?;
        let mut pending = self.pending.lock().unwrap();
        let task = pending.get_mut(&task_id).filter(|task| task.peer == peer)?;
        match &task.request {
            Some(Message::TaskRequest { task, .. }) if task.pull_request.is_some() => {}
            _ => return None,
        }
        let seen = task.pull.sign_in.replace(said.clone());
        let first = seen.is_none();
        // Its files and whether they can go on may be told later than the failure.
        let known = seen.is_some_and(|seen| {
            (seen.provider, seen.failed, seen.at) == (said.provider, said.failed, said.at)
        });
        (!known).then(|| ((**said).clone(), first))
    }

    /// Takes in how `peer` said a pull request step's round found its provider's sign-in there
    /// (#4476): a failed one is kept as a task's is, since when `peer` says, and a later one
    /// that worked ends it. The `first` this agent hears of a task can be old news, from before
    /// another step's round failed there: that ends nothing.
    pub(super) fn round_sign_in(&self, peer: EndpointId, said: &RoundSignIn, first: bool) {
        if said.failed {
            let name = self
                .peers
                .lock()
                .unwrap()
                .get(&peer)
                .map(|p| p.name.clone());
            // Its last connection can close with its progress still being read.
            let Some(name) = name else { return };
            let at = said.at.min(crate::runs::unix_now());
            self.sign_in_failed(peer, &name, said.provider, at);
        } else {
            self.forget_refusals(peer, |kept| {
                kept.sign_in && kept.provider == said.provider && !(first && kept.at > said.at)
            });
        }
    }
}

/// What [`Inner::sign_in_answered`] reads of a task's result.
pub(super) struct Answer<'a> {
    pub(super) ok: bool,
    pub(super) output: &'a str,
    pub(super) stopped: Option<&'a str>,
    /// Whether the task ran: it has evidence, or says where its model's answer is.
    pub(super) ran: bool,
    /// Whether it names the model that did the work.
    pub(super) model: bool,
    /// The route that did the work instead of the task's own, and why, as signed.
    pub(super) fallback: Option<&'a Fallback>,
    /// The sign-ins it says failed as the task ran: none from an older peer.
    pub(super) failed_sign_ins: Option<&'a FailedSignIns>,
}

impl Agent {
    /// How long this agent's plans' placement skips a peer for a model its provider refused
    /// (#1963).
    pub fn model_refusal_wait(&self) -> Duration {
        *self.inner.model_refusal_wait.lock().unwrap()
    }

    /// Has placement skip a peer for `wait` after its provider refused a model, from now on,
    /// for refusals kept already too.
    pub fn set_model_refusal_wait(&self, wait: Duration) {
        *self.inner.model_refusal_wait.lock().unwrap() = wait;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use iroh::SecretKey;

    use super::*;
    use crate::agent::connections::tests::connected_peer;
    use crate::agent::quota::StepKey;
    use crate::agent::tests::{grant, local_peer};
    use crate::agent::workspace::Leftovers;
    use crate::agent::{ShellToolsProbe, TaskRun};
    use crate::evidence::{Evidence, EvidenceKind, GitCommit};
    use crate::llm::policy::tools::{look, tests::FakeMachine};
    use crate::pulls::retry::PullRef;
    use crate::pulls::{PullRequestAsk, PullTakeover};
    use crate::shares::ShareStore;

    /// Serves Claude and Copilot.
    struct Serves;

    #[async_trait::async_trait]
    impl crate::llm::Executor for Serves {
        fn providers(&self) -> Vec<Provider> {
            vec![Provider::Claude, Provider::Copilot]
        }

        async fn execute(
            &self,
            _: &LlmTask,
            _: &crate::llm::TaskContext,
        ) -> anyhow::Result<crate::llm::Ran> {
            unreachable!("no task runs")
        }
    }

    /// Opens no pull request.
    struct NoPulls;

    #[async_trait::async_trait]
    impl crate::pulls::PullRequests for NoPulls {
        async fn open(
            &self,
            _: &str,
            _: &crate::pulls::PullRequestAsk,
            _: &[String],
            _: &crate::pulls::Asked,
        ) -> anyhow::Result<crate::pulls::Opened> {
            unreachable!("none is opened")
        }

        async fn find(
            &self,
            _: &str,
            _: &crate::pulls::PullRequestAsk,
        ) -> anyhow::Result<Option<crate::pulls::Opened>> {
            unreachable!("none is looked for")
        }

        async fn status(&self, _: &str, _: u64) -> anyhow::Result<crate::pulls::Status> {
            unreachable!("none is followed")
        }

        async fn request_reviews(
            &self,
            _: &str,
            _: u64,
            _: &[String],
        ) -> Vec<crate::pulls::Review> {
            unreachable!("none is reviewed")
        }
    }

    fn unused_run(step: Option<StepKey>) -> TaskRun {
        TaskRun {
            granted: None,
            leftovers: Leftovers::new(),
            counted: None,
            sessions: None,
            step,
            in_quota: None,
            left: Arc::default(),
        }
    }

    /// Whether [`Inner::admit_task`] takes `task` of `boss`'s, and why not.
    fn admitted(worker: &Agent, boss: &EndpointId, task: &LlmTask) -> Result<(), String> {
        let taken = worker.inner.admit_task(boss, task, &mut unused_run(None));
        taken.map(|_| ()).map_err(|error| error.to_string())
    }

    /// Issue #4895: without a PowerShell 7 a worker refuses each task whose model gets a shell,
    /// saying what helps, before it counts toward the hourly quota, and takes the others. A
    /// worker that reports nothing, as off Windows, takes them all.
    #[tokio::test]
    async fn a_worker_without_powershell_7_takes_only_tasks_whose_model_gets_no_shell() {
        let machine = FakeMachine::new();
        let windows = Arc::new(AtomicBool::new(false));
        let dir = tempfile::tempdir().unwrap();
        let boss = SecretKey::generate().public();
        let mut config = local_peer("worker");
        config.shares = ShareStore::with_data(dir.path().to_path_buf());
        config.shares.shares[0].max_access = Access::Full;
        let mut entry = grant("boss", boss, crate::shares::DATA_SHARE);
        entry.access = Access::Full;
        // As many as it takes below: a refusal doesn't count.
        entry.tasks_per_hour = 4;
        config.trust.allow(entry);
        let (search, on_windows) = (machine.search(true), windows.clone());
        let probe: ShellToolsProbe =
            Arc::new(move || look(&search).filter(|_| on_windows.load(Ordering::SeqCst)));
        config.shell_tools = Some(probe);
        let (worker, _events) = Agent::bind(config).await.unwrap();
        let mut sent = connected_peer(&worker, boss, 1);
        let edits = LlmTask::new(Provider::Copilot, "edit");

        worker.inner.find_shell_tools().await;
        assert_eq!(admitted(&worker, &boss, &edits), Ok(()), "no report");
        windows.store(true, Ordering::SeqCst);
        let seven = machine.install("Program Files/PowerShell/7", "pwsh.exe", "7.6.0");
        worker.inner.find_shell_tools().await;
        assert_eq!(admitted(&worker, &boss, &edits), Ok(()), "it has one");

        std::fs::remove_dir_all(seven).unwrap();
        worker.inner.find_shell_tools().await;
        let told = std::iter::from_fn(|| sent.try_recv().ok())
            .filter_map(|message| match message {
                Message::Load { tools, .. } => tools,
                _ => None,
            })
            .last();
        let missing = look(&machine.search(true));
        assert_eq!(told, missing, "its boss learns it at once");
        let refusal = "worker refused the task: its model gets a shell, and worker has no \
                       PowerShell 7 that starts in the sandbox: run `winget install --id \
                       Microsoft.PowerShell -e --source winget --installer-type wix` on it";
        for _ in 0..3 {
            assert_eq!(admitted(&worker, &boss, &edits), Err(refusal.to_owned()));
        }
        let mut reads = edits.clone();
        reads.read_only = true;
        assert_eq!(admitted(&worker, &boss, &reads), Ok(()));
        let mut asks = edits.clone();
        asks.question_only = true;
        assert_eq!(admitted(&worker, &boss, &asks), Ok(()));
        worker.shutdown().await;
    }

    /// Claude runs commands with its own Bash tool and Codex picks its own shell, so a worker
    /// without a PowerShell 7 refuses only what Copilot runs: of a pull request step, by the
    /// provider its rounds run on here.
    #[tokio::test]
    async fn a_worker_without_powershell_7_takes_claudes_tasks_and_rounds() {
        let machine = FakeMachine::new();
        let dir = tempfile::tempdir().unwrap();
        let boss = SecretKey::generate().public();
        let mut config = local_peer("worker");
        config.shares = ShareStore::with_data(dir.path().to_path_buf());
        config.shares.shares[0].max_access = Access::Full;
        let mut entry = grant("boss", boss, crate::shares::DATA_SHARE);
        entry.access = Access::Full;
        config.trust.allow(entry);
        config.executor = Some(Arc::new(Serves));
        let search = machine.search(true);
        config.shell_tools = Some(Arc::new(move || look(&search)));
        let (worker, _events) = Agent::bind(config).await.unwrap();
        worker.inner.find_shell_tools().await;

        let copilots = LlmTask::new(Provider::Copilot, "edit");
        assert!(admitted(&worker, &boss, &copilots).is_err());
        let claudes = LlmTask::new(Provider::Claude, "edit");
        assert_eq!(admitted(&worker, &boss, &claudes), Ok(()));

        let mut pull = copilots;
        pull.pull_request = Some(Box::new(
            serde_json::from_value(serde_json::json!({
                "branch": "p2p/boss/1", "commit": "c0ffee", "title": "Ship it",
            }))
            .unwrap(),
        ));
        assert_eq!(admitted(&worker, &boss, &pull), Ok(()), "its work says it");
        let refused = |work| {
            let refusal = worker.inner.rounds_shell_refusal(&pull, Access::Full, work);
            refusal.is_some()
        };
        assert!(refused(Some(Provider::Copilot)));
        assert!(!refused(Some(Provider::Claude)));
        assert!(!refused(Some(Provider::Codex)), "Claude runs them here");
        worker.shutdown().await;
    }

    /// Issue #4895: a pull request step whose work Copilot did is refused without a PowerShell 7
    /// only once its signed record is read, after it was admitted: it gives its place in the
    /// hourly quota back. A refused round of a step counted before leaves that step counted.
    #[tokio::test]
    async fn a_pull_request_step_refused_without_powershell_7_doesnt_count_toward_the_quota() {
        let machine = FakeMachine::new();
        let dir = tempfile::tempdir().unwrap();
        let boss = SecretKey::generate().public();
        let mut config = local_peer("worker");
        config.shares = ShareStore::with_data(dir.path().to_path_buf());
        let share = &mut config.shares.shares[0];
        share.max_access = Access::Full;
        share.worktrees = true;
        share.pull_requests = true;
        let mut entry = grant("boss", boss, crate::shares::DATA_SHARE);
        entry.access = Access::Full;
        config.trust.allow(entry);
        config.executor = Some(Arc::new(Serves));
        config.pulls = Some(Arc::new(NoPulls));
        let search = machine.search(true);
        config.shell_tools = Some(Arc::new(move || look(&search)));
        let (worker, _events) = Agent::bind(config).await.unwrap();
        worker.inner.find_shell_tools().await;

        // Another worker did the work, on Copilot, and followed its pull request until now.
        let first = SecretKey::generate();
        let mut signed = Evidence::new(EvidenceKind::Task, "first", first.public(), boss, 1);
        signed.provider = Some(Provider::Copilot);
        signed.git = Some(GitCommit {
            branch: "p2p/boss/1".into(),
            base: "ba5e".into(),
            commit: Some("c0ffee".into()),
            files: vec!["a.txt".into()],
            patch_sha256: None,
            merged: None,
            left_out: Vec::new(),
        });
        let mut ask: PullRequestAsk = serde_json::from_value(serde_json::json!({
            "branch": "p2p/boss/1", "commit": "c0ffee", "title": "Ship it",
        }))
        .unwrap();
        ask.takeover = Some(Box::new(PullTakeover {
            pull: PullRef {
                number: 7,
                url: "https://github.com/acme/app/pull/7".into(),
            },
            signed: signed.sign("", &first),
            from: "first".into(),
            why: "first went offline".into(),
            round: None,
            workers: Vec::new(),
        }));
        let mut task = LlmTask::new(Provider::Copilot, "follow the pull request");
        task.pull_request = Some(Box::new(ask.clone()));
        let refuse = async |step: Option<StepKey>| {
            let mut run = unused_run(step);
            let opened = worker
                .inner
                .open_pull_request(&boss, "boss", 1, &task, &ask, None, &mut run);
            let error = opened.await.err().expect("it is refused");
            assert_eq!(crate::audit::refused_by(&error), Some("powershell"));
            assert!(run.granted.is_none(), "its answer says it was refused");
        };
        let used = || worker.inner.answer_quota(&boss, None).unwrap().used;

        let ship = StepKey::new(Some("r1".into()), "ship".into(), ask.branch.clone());
        refuse(None).await;
        refuse(Some(ship.clone())).await;
        assert_eq!(used(), 0);

        let mut counted = unused_run(Some(ship.clone()));
        worker.inner.admit_task(&boss, &task, &mut counted).unwrap();
        refuse(Some(ship)).await;
        assert_eq!(used(), 1);
        worker.shutdown().await;
    }

    /// Issue #4895: a pull request step's own task runs no model, but its rounds do.
    #[test]
    fn a_pull_request_steps_model_gets_a_shell_only_when_it_has_rounds() {
        let pull = |off: bool| {
            let mut task = LlmTask::new(Provider::Copilot, "follow the pull request");
            task.pull_request = Some(Box::new(
                serde_json::from_value(serde_json::json!({
                    "branch": "p2p/boss/1", "commit": "c0ffee", "title": "Ship it",
                    "update_off": off, "comments_off": off, "ci_off": off,
                }))
                .unwrap(),
            ));
            task
        };
        assert!(gets_shell(&pull(false), Access::Full));
        assert!(!gets_shell(&pull(true), Access::Full));
        assert!(!gets_shell(&pull(false), Access::WorkspaceWrite));
        let check = LlmTask::check_run("app", vec!["test".into()], None);
        assert!(!gets_shell(&check, Access::Full), "no model runs");
    }

    /// Issue #1963: a peer's refusal of a model is kept, once per model (the latest, skipped
    /// for the boss's wait from when it came), until the peer runs that model again; running
    /// another model leaves it.
    #[tokio::test]
    async fn a_refusal_is_kept_until_its_peer_runs_the_model_again() {
        let mut config = local_peer("boss");
        config.model_refusal_wait = Duration::from_secs(600);
        let (boss, _events) = Agent::bind(config).await.unwrap();
        let peer = SecretKey::generate().public();
        let refused = |model: &str| ModelRefused {
            provider: Provider::Copilot,
            model: model.into(),
            default: false,
            said: format!("Model \"{model}\" is not available."),
        };
        let kept = || -> Vec<(String, u64)> {
            boss.inner.model_refusals.lock().unwrap()[&peer]
                .iter()
                .map(|refusal| (refusal.model.clone(), refusal.until - refusal.at))
                .collect()
        };
        boss.inner.model_refused(peer, refused("claude-opus-5.5"));
        boss.inner.model_refused(peer, refused("Claude-Opus-5.5"));
        boss.inner.model_refused(peer, refused("gpt-5.5"));
        assert_eq!(
            kept(),
            [
                ("Claude-Opus-5.5".to_owned(), 600),
                ("gpt-5.5".to_owned(), 600)
            ],
            "once per model, the latest"
        );
        boss.inner.model_ran(peer, "claude-sonnet-5.5");
        assert_eq!(kept().len(), 2, "another model ran");
        boss.inner
            .model_ran(peer, "claude-opus-5.5 (high reasoning), claude-haiku-4.5");
        assert_eq!(kept(), [("gpt-5.5".to_owned(), 600)]);
        boss.inner.model_ran(peer, "gpt-5.5");
        assert!(
            !boss
                .inner
                .model_refusals
                .lock()
                .unwrap()
                .contains_key(&peer)
        );
    }

    /// #4476: a failed sign-in is kept once per provider, the latest, beside the models its
    /// peer refuses: neither ends the other, and the feed hears only of the first until it ends.
    #[tokio::test]
    async fn a_failed_sign_in_is_kept_once_per_provider_beside_refused_models() {
        let (boss, mut events) = Agent::bind(local_peer("boss")).await.unwrap();
        let peer = SecretKey::generate().public();
        let refused = ModelRefused {
            provider: Provider::Copilot,
            model: String::new(),
            default: true,
            said: "The requested model is not supported.".into(),
        };
        let kept = || -> Vec<(Provider, bool)> {
            let kept = boss.inner.model_refusals.lock().unwrap();
            let list = kept.get(&peer).into_iter().flatten();
            list.map(|kept| (kept.provider, kept.sign_in)).collect()
        };
        let mut told = || {
            let mut told = Vec::new();
            while let Ok(event) = events.try_recv() {
                if let Event::PeerSignIn { text } = event {
                    told.push(text);
                }
            }
            told
        };
        let fails = |provider, at| boss.inner.sign_in_failed(peer, "w1", provider, at);
        let first = fails(Provider::Copilot, 100);
        assert_eq!(told(), [first.warning("w1")]);
        assert_eq!(fails(Provider::Copilot, 200).at, 200);
        assert_eq!(fails(Provider::Copilot, 150).at, 200, "the latest");
        assert!(told().is_empty(), "it stands already");
        fails(Provider::Claude, 200);
        boss.inner.model_refused(peer, refused);
        assert_eq!(
            kept(),
            [
                (Provider::Copilot, true),
                (Provider::Claude, true),
                (Provider::Copilot, false)
            ]
        );
        boss.inner.model_ran(peer, "claude-opus-5.5");
        assert_eq!(
            kept(),
            [(Provider::Copilot, true), (Provider::Claude, true)]
        );
        let ended = |kept: &Refusal| kept.sign_in && kept.provider == Provider::Copilot;
        boss.inner.forget_refusals(peer, ended);
        assert_eq!(kept(), [(Provider::Claude, true)]);
        assert_eq!(told().len(), 1, "Claude's");
        fails(Provider::Copilot, 300);
        assert_eq!(told().len(), 1, "it failed again once it had ended");
    }

    /// #4476: once this agent restarted, each pull request step's peer says again how its
    /// rounds' sign-in last went. A success from before another step's round failed there leaves
    /// the warning; a later one ends it, as does any news a step gives after its first.
    #[tokio::test]
    async fn a_rounds_old_success_leaves_the_warning_of_a_later_failed_sign_in() {
        let (boss, _events) = Agent::bind(local_peer("boss")).await.unwrap();
        let peer = SecretKey::generate().public();
        let worked = |at| RoundSignIn {
            provider: Provider::Copilot,
            failed: false,
            at,
            files: None,
            too_large: false,
            unread: false,
        };
        let warned = || {
            let kept = boss.inner.model_refusals.lock().unwrap();
            kept.contains_key(&peer)
        };
        for (at, first, stays) in [(100, true, true), (300, true, false), (100, false, false)] {
            boss.inner
                .sign_in_failed(peer, "w1", Provider::Copilot, 200);
            boss.inner.round_sign_in(peer, &worked(at), first);
            assert_eq!(warned(), stays, "at {at}, first: {first}");
        }
    }
}
