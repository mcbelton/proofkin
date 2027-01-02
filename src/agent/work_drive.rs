//! An agent whose work drive isn't mounted (#5056), by the one check of
//! [`crate::work_drive::missing_drive`]: it runs, but takes no work and tells its peers that one
//! line in place of the tools the drive took away. It looks again every [`LOOK_EVERY`], and as a
//! task is offered. Once the drive is back it measures its tools anew, tells its peers, and takes
//! work again. A step it took before the drive went starts no round meanwhile.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use iroh::EndpointId;

use super::{Agent, Event, Inner, Phase, Progress};
use crate::llm::policy::tools::{NODE, RUST};
use crate::profile::Profile;
use crate::protocol::ToolReport;
use crate::shares::ShareInfo;
use crate::tool_check::ToolCheck;
use crate::work_drive::{MissingDrive, missing_drive};

/// How long an agent that starts at sign-in waits for its drive before it starts without it.
const SIGN_IN_WAIT: Duration = Duration::from_secs(2 * 60);
/// How often it looks for the drive meanwhile.
const SIGN_IN_LOOK: Duration = Duration::from_secs(1);
/// How often a running agent looks whether its drive is there.
const LOOK_EVERY: Duration = Duration::from_secs(60);

/// What the line of a missing drive is called among an agent's tools ([`ToolReport::name`]).
pub const WORK_DRIVE: &str = "Work drive";

type Look = dyn Fn() -> Option<MissingDrive> + Send + Sync;
type Ready = dyn Fn() -> Result<()> + Send + Sync;

/// How an agent looks for the drive of its work folder and its toolchain caches.
#[derive(Clone)]
pub struct WorkDrive {
    look: Arc<Look>,
    /// Makes the work folder ready once its drive is there ([`crate::work_dir::ready`]).
    ready: Arc<Ready>,
    /// The drive it starts without.
    pub(super) missing: Option<MissingDrive>,
}

impl WorkDrive {
    pub fn of(profile: &Profile) -> Result<Self> {
        let home = std::path::absolute(crate::profile::data_root()?)
            .context("resolving the Proofkin home")?;
        let (looks, makes) = (profile.clone(), profile.clone());
        Ok(Self::new(
            move || missing_drive(&looks, &crate::work_folders::SystemFacts, &home),
            move || crate::work_dir::ready(&makes),
        ))
    }

    fn new(
        look: impl Fn() -> Option<MissingDrive> + Send + Sync + 'static,
        ready: impl Fn() -> Result<()> + Send + Sync + 'static,
    ) -> Self {
        Self {
            look: Arc::new(look),
            ready: Arc::new(ready),
            missing: None,
        }
    }

    async fn look(&self) -> Option<MissingDrive> {
        let look = self.look.clone();
        let looked = tokio::task::spawn_blocking(move || look()).await;
        looked.unwrap_or_default()
    }

    async fn make_ready(&self) -> Result<()> {
        let ready = self.ready.clone();
        tokio::task::spawn_blocking(move || ready()).await?
    }

    /// Readies the work folder as the agent starts. Without its drive, an agent that starts
    /// `at_sign_in` waits up to [`SIGN_IN_WAIT`] for it, then starts without.
    pub async fn start(&mut self, at_sign_in: bool) -> Result<()> {
        self.missing = self.look().await;
        if let Some(missing) = self.missing.clone()
            && at_sign_in
        {
            let minutes = SIGN_IN_WAIT.as_secs() / 60;
            println!("{missing}. Waiting up to {minutes} minutes for it.");
            let back = async {
                while self.missing.is_some() {
                    tokio::time::sleep(SIGN_IN_LOOK).await;
                    self.missing = self.look().await;
                }
            };
            let _ = tokio::time::timeout(SIGN_IN_WAIT, back).await;
        }
        let Some(missing) = &self.missing else {
            return self.make_ready().await;
        };
        eprintln!("{missing}. This agent takes no work until it is there.");
        Ok(())
    }

    /// Whether the agent starts without the drive its Node.js is on.
    pub fn took_node(&self) -> bool {
        (self.missing.as_ref()).is_some_and(|missing| missing.explains(NODE.name))
    }

    /// Waits until the drive is there, and readies the work folder.
    pub async fn until_back(&mut self) -> Result<()> {
        while self.missing.is_some() {
            tokio::time::sleep(LOOK_EVERY).await;
            self.missing = self.look().await;
        }
        self.make_ready().await
    }
}

/// Why an agent takes no work: its drive is missing, or came back without a folder it can use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Away {
    pub(super) missing: MissingDrive,
    /// What its requesters and its owner read.
    why: String,
}

impl Away {
    pub(super) fn new(missing: MissingDrive) -> Self {
        let why = missing.to_string();
        Self { missing, why }
    }

    /// Its line among the tools this agent reports, which older bosses show too.
    pub(super) fn line(&self) -> ToolReport {
        ToolReport {
            name: WORK_DRIVE.to_owned(),
            why: Some(self.why.clone()),
            ..ToolReport::default()
        }
    }

    /// Takes from `share`, the folder at `path`, what was found of its checks' tools that the
    /// drive explains: all of it when the folder is on the drive.
    pub(super) fn clear(&self, share: &mut ShareInfo, path: Option<&std::path::Path>) {
        if path.is_some_and(|path| self.missing.holds(path)) {
            share.toolchain = None;
            share.tools.clear();
            return;
        }
        let rust_gone = self.missing.explains(RUST.name) || self.missing.has_toolchains();
        if rust_gone && (share.toolchain.as_ref()).is_some_and(|rust| rust.rustc.is_none()) {
            share.toolchain = None;
        }
        share.tools.retain(|tool| {
            let program = match tool.tool.as_str() {
                ".NET SDK" => "dotnet".to_owned(),
                "Maven" => "mvn".to_owned(),
                name => name.to_lowercase(),
            };
            tool.version.is_some() || !self.missing.explains_program(&program)
        });
    }
}

impl Agent {
    /// Waits until this agent's work drive is there, at once when it has none or it is.
    pub async fn work_drive_there(&self) {
        self.inner.drive_there().await;
    }
}

impl Inner {
    async fn drive_there(&self) {
        let mut away = self.drive_away.subscribe();
        let _ = away.wait_for(Option::is_none).await;
    }

    /// Holds `peer`'s step `task_id`, taken before the work drive went, such as one whose pull
    /// request needs another round, until the drive is there, and tells its requester why.
    pub(super) async fn wait_for_drive(&self, peer: &EndpointId, task_id: u64) {
        if let Err(missing) = self.refuse_without_drive().await {
            let why = missing.to_string();
            self.send_progress(peer, task_id, Progress::new(Phase::Queued, why));
            self.drive_there().await;
        }
    }

    /// Refuses a task while this agent's work drive isn't there, looking now whether it went.
    pub(super) async fn refuse_without_drive(&self) -> Result<()> {
        self.notice_missing_drive().await;
        let Some(why) = self.drive_away.borrow().as_ref().map(|a| a.why.clone()) else {
            return Ok(());
        };
        Err(anyhow::Error::new(crate::audit::Refusal {
            by: "work-drive",
            message: why,
        }))
    }

    /// Looks whether the drive went. That it is back is for [`Inner::watch_work_drive`] to say,
    /// which measures the tools first.
    pub(super) async fn notice_missing_drive(&self) {
        if let Some(drive) = &self.work_drive
            && let Some(missing) = drive.look().await
        {
            self.drive_is(Some(Away::new(missing)));
        }
    }

    /// Takes in where the drive is now, and tells the peers and the owner when that changed.
    fn drive_is(&self, away: Option<Away>) {
        let changed = self.drive_away.send_if_modified(|was| {
            let changed = *was != away;
            was.clone_from(&away);
            changed
        });
        if !changed {
            return;
        }
        let text = match &away {
            Some(away) => format!("{}. This agent takes no work until then.", away.why),
            None => "The work drive is there again: this agent takes work.".to_owned(),
        };
        let lost = away.is_some();
        // As it is by now, should another look have taken in something else meanwhile.
        self.know_tools(|known| known.set_drive(self.drive_away.borrow().clone()));
        self.send_shares();
        if lost {
            self.tools_due.notify_one();
        }
        eprintln!("{text}");
        let _ = self.events.send(Event::MachineNotice { text });
    }

    /// Looks for the drive now and every [`LOOK_EVERY`], until the agent stops. `tools` checks
    /// the tools anew once it is back.
    pub(super) async fn watch_work_drive(self: Arc<Self>, tools: Option<Arc<dyn ToolCheck>>) {
        let Some(drive) = self.work_drive.clone() else {
            return;
        };
        let mut shutdown = self.shutdown.subscribe();
        let watch = async {
            loop {
                let away = self.drive_away.borrow().clone();
                match (drive.look().await, away) {
                    (Some(missing), _) => self.drive_is(Some(Away::new(missing))),
                    (None, Some(away)) => self.drive_returned(&drive, away, tools.as_deref()).await,
                    (None, None) => {}
                }
                tokio::time::sleep(LOOK_EVERY).await;
            }
        };
        tokio::select! {
            _ = shutdown.wait_for(|stopping| *stopping) => {}
            () = watch => {}
        }
    }

    async fn drive_returned(&self, drive: &WorkDrive, away: Away, tools: Option<&dyn ToolCheck>) {
        if let Err(error) = drive.make_ready().await {
            let why = format!(
                "The work folder can't be used: run `proofkin doctor --profile {}`",
                away.missing.profile
            );
            if away.why != why {
                eprintln!("{error:#}");
            }
            self.drive_is(Some(Away { why, ..away }));
            return;
        }
        if let Some(tools) = tools {
            self.check_tools(tools).await;
        }
        self.measure_toolchains(true).await;
        // It may have gone again meanwhile.
        let missing = drive.look().await;
        self.drive_is(missing.map(Away::new));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use futures_util::future::BoxFuture;
    use iroh::SecretKey;
    use tokio::sync::{mpsc, oneshot};
    use tokio::time::Instant;

    use super::*;
    use crate::agent::connections::tests::connected_peer;
    use crate::agent::tests::{grant, local_peer};
    use crate::llm::{Executor, LlmTask, Provider, Ran, TaskContext};
    use crate::protocol::{Message, ShareTool, ShareToolchain};
    use crate::pulls::peer_review::ReviewAsk;
    use crate::shares::{DATA_SHARE, ShareStore};
    use crate::work_drive::missing::tests::missing_w;
    use crate::work_folders::{Os, fake::Fake};

    const REASON: &str = "The work drive W: isn't mounted: restart Windows, or run `proofkin setup \
                          work-drive --profile p`";

    /// A pretend machine: whether its W: is mounted, and how often that was looked for.
    #[derive(Default)]
    struct Machine {
        mounted: AtomicBool,
        unusable: AtomicBool,
        looks: AtomicUsize,
    }

    impl Machine {
        fn mount(&self, there: bool) {
            self.mounted.store(there, Ordering::SeqCst);
        }

        fn looks(&self) -> usize {
            self.looks.load(Ordering::SeqCst)
        }

        /// The real check on pretend facts: the work folder, or else Rust's caches, on W:.
        fn drive(self: &Arc<Self>, work_folder: bool) -> WorkDrive {
            let (machine, folder) = (self.clone(), self.clone());
            let home = tempfile::tempdir().unwrap();
            let mut profile = Profile::open_in(&home.path().join("profiles"), "p").unwrap();
            profile.config.work_dir = work_folder.then(|| r"W:\proofkin".into());
            let look = move || {
                machine.looks.fetch_add(1, Ordering::SeqCst);
                let mut facts = Fake::new(Os::Windows).exists(&[r"C:\Windows"]);
                if !work_folder {
                    facts = facts
                        .var("CARGO_HOME", r"W:\cargo")
                        .var("RUSTUP_HOME", r"W:\rustup")
                        .var("PATH", r"W:\cargo\bin;W:\node");
                }
                if machine.mounted.load(Ordering::SeqCst) {
                    facts = facts.exists(&[r"W:\"]);
                }
                missing_drive(&profile, &facts, home.path())
            };
            WorkDrive::new(look, move || {
                anyhow::ensure!(!folder.unusable.load(Ordering::SeqCst), "W: is read-only");
                Ok(())
            })
        }
    }

    fn tool(name: &str, ok: bool) -> ToolReport {
        ToolReport {
            name: name.to_owned(),
            ok,
            why: (!ok).then(|| "not found".to_owned()),
            ..ToolReport::default()
        }
    }

    /// Finds Rust and Node.js only while W: is mounted, Git always and PowerShell 7 never.
    struct Tools(Arc<Machine>, Mutex<usize>);

    impl ToolCheck for Tools {
        fn check(&self) -> BoxFuture<'_, Vec<ToolReport>> {
            Box::pin(async {
                *self.1.lock().unwrap() += 1;
                let there = self.0.mounted.load(Ordering::SeqCst);
                vec![
                    tool("Rust", there),
                    tool("Node.js", there),
                    tool("Git", true),
                    tool("PowerShell 7", false),
                ]
            })
        }
    }

    struct Works;

    #[async_trait::async_trait]
    impl Executor for Works {
        fn providers(&self) -> Vec<Provider> {
            vec![Provider::Claude]
        }

        async fn execute(&self, _: &LlmTask, _: &TaskContext) -> Result<Ran> {
            Ok(Ran::new("worked".to_owned(), None))
        }
    }

    struct Worker {
        agent: Agent,
        boss: EndpointId,
        sent: mpsc::UnboundedReceiver<Message>,
        tools: Arc<Tools>,
        _data: tempfile::TempDir,
    }

    impl Worker {
        async fn start(machine: &Arc<Machine>, drive: Option<WorkDrive>) -> Self {
            let data = tempfile::tempdir().unwrap();
            let boss = SecretKey::generate().public();
            let tools = Arc::new(Tools(machine.clone(), Mutex::new(0)));
            let mut config = local_peer("worker");
            config.trust.allow(grant("boss", boss, DATA_SHARE));
            config.shares = ShareStore::with_data(data.path().to_path_buf());
            config.executor = Some(Arc::new(Works));
            config.tool_check = Some(tools.clone());
            config.work_drive = drive;
            let (agent, _events) = Agent::bind(config).await.unwrap();
            let sent = connected_peer(&agent, boss, 1);
            Self {
                agent,
                boss,
                sent,
                tools,
                _data: data,
            }
        }

        /// What it answers a task of its boss's with.
        async fn answers(&self) -> Result<String, String> {
            let (_cancel, cancelled) = oneshot::channel();
            let task = LlmTask::new(Provider::Claude, "look");
            let served = self
                .agent
                .inner
                .serve_task(&self.boss, "boss", 1, task, None, cancelled);
            let (result, refused, ..) = served.await;
            assert_eq!(refused, result.is_err(), "it never ran");
            result
                .map(|served| served.output)
                .map_err(|e| format!("{e:#}"))
        }

        /// The tools it last told its boss, once they are `names`.
        async fn told(&mut self, names: &[&str]) -> Vec<ToolReport> {
            let mut last = Vec::new();
            let wait = async {
                while last.iter().map(|t: &ToolReport| &t.name).ne(names) {
                    if let Message::Load { tools, .. } = self.sent.recv().await.unwrap() {
                        last = tools.unwrap_or_default();
                    }
                }
            };
            let waited = tokio::time::timeout(Duration::from_secs(600), wait).await;
            waited.unwrap_or_else(|_| panic!("not {names:?}: {last:?}"));
            last
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_agent_waits_two_minutes_at_sign_in_for_its_drive_and_no_longer_than_it_takes() {
        for work_folder in [true, false] {
            let machine = Arc::new(Machine::default());
            let mut drive = machine.drive(work_folder);
            let began = Instant::now();
            drive.start(true).await.unwrap();
            assert_eq!(began.elapsed(), SIGN_IN_WAIT);
            assert_eq!(drive.missing.as_ref().unwrap().to_string(), REASON);
            assert_eq!(drive.took_node(), !work_folder);

            let began = Instant::now();
            drive.start(false).await.unwrap();
            assert_eq!(began.elapsed(), Duration::ZERO, "only at sign-in");

            let mounts = machine.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(30_500)).await;
                mounts.mount(true);
            });
            let began = Instant::now();
            drive.start(true).await.unwrap();
            assert_eq!(began.elapsed(), Duration::from_secs(31));
            assert_eq!(drive.missing, None);

            machine.unusable.store(true, Ordering::SeqCst);
            let error = drive.start(true).await.unwrap_err();
            assert_eq!(error.to_string(), "W: is read-only");
        }
    }

    /// From a start without the drive: refused, looked for each minute, then measured and taken.
    #[tokio::test]
    async fn a_worker_refuses_work_without_its_drive_and_takes_it_once_it_is_back() {
        let machine = Arc::new(Machine::default());
        let mut drive = machine.drive(false);
        drive.start(false).await.unwrap();
        let mut worker = Worker::start(&machine, Some(drive)).await;
        let told = worker.told(&[WORK_DRIVE, "Git", "PowerShell 7"]).await;
        // As tests/peer-toolchain.test.cjs has it.
        assert_eq!(
            serde_json::to_value(&told[0]).unwrap(),
            serde_json::json!({ "name": "Work drive", "ok": false, "why": REASON })
        );
        assert_eq!(worker.answers().await, Err(REASON.to_owned()));

        tokio::time::pause();
        let looks = machine.looks();
        while machine.looks() == looks {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        tokio::time::sleep(LOOK_EVERY * 5 + LOOK_EVERY / 2).await;
        assert_eq!(machine.looks() - looks, 1 + 5, "once a minute");

        let checks = *worker.tools.1.lock().unwrap();
        machine.unusable.store(true, Ordering::SeqCst);
        machine.mount(true);
        tokio::time::sleep(LOOK_EVERY).await;
        let refused = worker.answers().await.unwrap_err();
        assert!(refused.contains("proofkin doctor --profile p"), "{refused}");

        machine.unusable.store(false, Ordering::SeqCst);
        let told = worker
            .told(&["Rust", "Node.js", "Git", "PowerShell 7"])
            .await;
        assert!(told[0].ok && told[1].ok && !told[3].ok, "{told:?}");
        assert!(*worker.tools.1.lock().unwrap() > checks, "measured anew");
        tokio::time::resume();
        assert_eq!(worker.answers().await, Ok("worked".to_owned()));
        worker.agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_worker_notices_that_its_drive_went_when_a_task_is_offered() {
        let machine = Arc::new(Machine::default());
        machine.mount(true);
        let mut drive = machine.drive(true);
        drive.start(true).await.unwrap();
        let mut worker = Worker::start(&machine, Some(drive)).await;
        let all = ["Rust", "Node.js", "Git", "PowerShell 7"];
        worker.told(&all).await;
        assert_eq!(worker.answers().await, Ok("worked".to_owned()));

        machine.mount(false);
        assert_eq!(worker.answers().await, Err(REASON.to_owned()));
        // Nothing says that these are on it, so each keeps its own line.
        let told = worker
            .told(&[WORK_DRIVE, "Rust", "Node.js", "Git", "PowerShell 7"])
            .await;
        assert_eq!(told[0].why.as_deref(), Some(REASON));
        worker.agent.shutdown().await;
    }

    /// What it took or was asked before the drive went: a step that waits for a slot is refused,
    /// as a review is, and the next round of a step that runs waits for the drive.
    #[tokio::test]
    async fn a_worker_whose_drive_went_refuses_waiting_steps_and_reviews_and_holds_rounds() {
        let machine = Arc::new(Machine::default());
        machine.mount(true);
        let mut worker = Worker::start(&machine, Some(machine.drive(true))).await;
        let all = ["Rust", "Node.js", "Git", "PowerShell 7"];
        worker.told(&all).await;
        let (inner, boss) = (worker.agent.inner.clone(), worker.boss);
        let one = crate::protocol::ResourceLimits {
            tasks: Some(1),
            ..Default::default()
        };
        inner.update_slots(|slots| {
            slots.set_limits(&one);
        });
        let load = || (inner.slots.lock().unwrap()).load_without_machine(&boss, true, false);
        let busy = inner.take_slot(&boss, 8, None).await;
        let goes = async {
            while !matches!(load(), Message::Load { queued: 1, .. }) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            machine.mount(false);
            drop(busy);
        };
        let (answer, ()) = tokio::join!(worker.answers(), goes);
        assert_eq!(answer, Err(REASON.to_owned()));
        // A boss that its machine's readings are withheld from hears why too.
        let Message::Load { tools, room, .. } = load() else {
            unreachable!()
        };
        assert_eq!(tools.unwrap()[0].why.as_deref(), Some(REASON));
        assert_eq!(room, Some(false));

        let review = || {
            let ask = ReviewAsk {
                url: "https://github.com/o/r/pull/1".into(),
                host: "github.com".into(),
                repo: "o/r".into(),
                number: 1,
                base: "main".into(),
                head: None,
                since: None,
                paths: Vec::new(),
                owners: Vec::new(),
                evidence: None,
                deadline_ms: 0,
                round: 0,
            };
            inner.clone().review_for(boss, ask, Box::new(|| {}))
        };
        assert_eq!(review().await.error.as_deref(), Some(REASON));

        let mut round = Box::pin(inner.take_round_slot(&boss, 9, DATA_SHARE, "CI fix 1", None));
        let soon = tokio::time::timeout(Duration::from_millis(100), &mut round).await;
        assert!(soon.is_err(), "it waits for the drive");
        let why = std::iter::from_fn(|| worker.sent.try_recv().ok()).find_map(|sent| match sent {
            Message::TaskProgress {
                task_id: 9,
                progress,
            } => Some(progress.text),
            _ => None,
        });
        assert_eq!(why.as_deref(), Some(REASON));
        machine.mount(true);
        tokio::time::pause();
        let back = tokio::time::timeout(LOOK_EVERY * 2, round).await;
        drop(back.expect("the round goes on once the drive is there"));
        tokio::time::resume();
        let answered = review().await.error.unwrap();
        assert!(answered.contains("doesn't review"), "{answered}");
        worker.agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_worker_without_a_work_drive_works_and_reports_its_tools_as_before() {
        let machine = Arc::new(Machine::default());
        let mut worker = Worker::start(&machine, None).await;
        let all = ["Rust", "Node.js", "Git", "PowerShell 7"];
        let told = worker.told(&all).await;
        assert_eq!(told[0], tool("Rust", false));
        assert_eq!(worker.answers().await, Ok("worked".to_owned()));
        worker.agent.work_drive_there().await;
        assert_eq!(machine.looks(), 0);
        worker.agent.shutdown().await;
    }

    #[test]
    fn a_missing_drive_clears_only_the_folder_findings_it_explains() {
        let away = Away::new(missing_w(true));
        let gone = |name: &str| ShareTool {
            tool: name.to_owned(),
            failing: vec!["test".into()],
            ..ShareTool::default()
        };
        let old_node = ShareTool {
            version: Some("18.0.0".into()),
            ..gone("Node")
        };
        let rust = |rustc: Option<&str>| {
            Some(ShareToolchain {
                rustc: rustc.map(str::to_owned),
                failing: vec!["test".into()],
                ..ShareToolchain::default()
            })
        };
        let cleared = |rustc, path: &str| {
            let mut share = ShareInfo {
                toolchain: rust(rustc),
                tools: vec![gone("Node"), old_node.clone(), gone("Go")],
                ..ShareInfo::default()
            };
            away.clear(&mut share, Some(std::path::Path::new(path)));
            (share.toolchain, share.tools)
        };
        let kept = vec![old_node.clone(), gone("Go")];
        assert_eq!(cleared(None, r"C:\app"), (None, kept.clone()));
        let old = Some("1.80.0");
        assert_eq!(cleared(old, r"C:\app"), (rust(old), kept));
        assert_eq!(cleared(old, r"w:\app"), (None, Vec::new()));
    }
}
