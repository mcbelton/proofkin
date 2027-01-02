//! The tools a model's shell needs, told between agents (#4895). A worker checks its own in the
//! sandbox ([`crate::tool_check`]) when it starts, when Proofkin brought it one, and when its
//! machine has another PowerShell 7 or Python. Only that check makes a tool OK: a look beside the
//! sandbox and what its start brings ([`crate::workers::tools`]) say no more than that one isn't
//! there.
//! It tells its boss in its load, with its machine's readings (without them, of PowerShell 7
//! alone), and by the same report refuses Copilot's tasks whose model gets a shell
//! ([`Inner::shell_refusal`]).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use iroh::EndpointId;

use super::work_drive::Away;
use super::{Agent, Inner, TOOLCHAIN_POLL};
use crate::llm::policy::tools::{POWERSHELL, PYTHON, TOOLS, no_powershell};
use crate::protocol::ToolReport;
use crate::tool_check::{ToolCheck, explained};

/// How long after a check that didn't find in the sandbox the PowerShell 7 the machine has, found
/// no sandbox or got no answer of it or of Python, it is made again: what kept it from starting, such as a busy
/// machine, may have passed. It waits twice as long each time, up to the second.
const CHECK_AGAIN: [Duration; 2] = [Duration::from_secs(5 * 60), Duration::from_secs(60 * 60)];

/// What an agent knows of the tools its models' shells need.
#[derive(Debug, Default)]
pub(super) struct KnownTools {
    /// As its last check in the sandbox found them. None before the first ended.
    checked: Option<Vec<ToolReport>>,
    /// As it last looked for them beside the sandbox ([`super::AgentConfig::shell_tools`]).
    found: Option<Vec<ToolReport>>,
    /// Those Proofkin is bringing, until a check has seen them, and those it couldn't bring.
    brought: Vec<ToolReport>,
    /// The work drive that isn't there: its line stands for the tools it took away (#5056).
    drive: Option<Away>,
}

impl KnownTools {
    /// Takes in where the work drive is now. Once it went, what was found of the tools it took
    /// away no longer holds.
    pub(super) fn set_drive(&mut self, drive: Option<Away>) {
        if let (Some(away), Some(checked)) = (&drive, &mut self.checked) {
            checked.retain(|tool| !away.missing.explains(&tool.name) || !tool.ok);
        }
        self.drive = drive;
    }

    /// The line of the work drive that isn't there.
    pub(super) fn drive_line(&self) -> Option<ToolReport> {
        self.drive.as_ref().map(Away::line)
    }

    /// Its report to its peers, a line a tool. None while there is nothing to say of any.
    pub(super) fn report(&self) -> Option<Vec<ToolReport>> {
        let mut report = self.checked.clone().unwrap_or_default();
        let gone = self.found.iter().flatten().filter(|tool| !tool.ok);
        for tool in gone {
            match report.iter_mut().find(|line| line.name == tool.name) {
                Some(line) if line.no_sandbox => {}
                Some(line) if line.ok || line.unchecked => *line = tool.clone(),
                Some(_) => {}
                None => report.push(tool.clone()),
            }
        }
        for tool in &self.brought {
            match report.iter_mut().find(|line| line.name == tool.name) {
                // An older copy serves: it stays OK, with what became of the newer one.
                Some(line) if line.ok => {
                    if is_older_copy(line) {
                        line.bringing = tool.bringing;
                        line.failed.clone_from(&tool.failed);
                    }
                }
                Some(line) => {
                    line.bringing = tool.bringing;
                    line.failed.clone_from(&tool.failed);
                    line.brought = tool.brought;
                    line.version.clone_from(&tool.version);
                    line.size = tool.size;
                }
                // Until a check has seen the new version, another copy serves.
                None if self.has(&tool.name) => {}
                None => report.push(tool.clone()),
            }
        }
        if let Some(away) = &self.drive {
            report.retain(|tool| !explained(tool, &away.missing));
            report.insert(0, away.line());
        }
        (!report.is_empty()).then_some(report)
    }

    /// Whether the machine has the tool `name`, by the last look beside the sandbox.
    fn has(&self, name: &str) -> bool {
        let mut found = self.found.iter().flatten();
        found.any(|tool| tool.ok && tool.name == name)
    }

    /// Whether the machine has a PowerShell 7 that the last check didn't find in the sandbox, or
    /// that check got no answer or found no sandbox, which an update of the Copilot CLI may bring.
    /// Or whether it has a Python that wasn't OK in that check, by no answer or as `python3`
    /// didn't run it, say (#4894): one of its own that didn't start isn't among what it has.
    fn in_doubt(&self) -> bool {
        let mut checked = self.checked.iter().flatten();
        let has = self.has(POWERSHELL.name);
        let doubt = |tool: &ToolReport| !tool.ok && (has || tool.no_sandbox || tool.no_answer);
        checked.any(|tool| match &*tool.name {
            name if name == POWERSHELL.name => doubt(tool),
            name => name == PYTHON.name && !tool.ok && self.has(name),
        })
    }

    /// Takes in what a check found. One that got no answer of any tool doesn't say that the host
    /// has a sandbox, so an earlier check that found none still holds.
    fn take_check(&mut self, mut reports: Vec<ToolReport>) {
        let had_no_sandbox = self.checked.iter().flatten().any(|tool| tool.no_sandbox);
        if had_no_sandbox && reports.iter().all(|tool| tool.no_answer) {
            for tool in &mut reports {
                tool.no_sandbox = true;
                tool.unchecked = true;
            }
        }
        self.checked = Some(reports);
    }
}

/// Whether `line` is of a copy Proofkin brought in another version than this release names.
fn is_older_copy(line: &ToolReport) -> bool {
    let tool = TOOLS.iter().find(|tool| tool.name == line.name);
    let named = tool.and_then(|tool| tool.brought).map(|copy| copy.version);
    line.brought && named.is_some_and(|named| line.version.as_deref() != Some(named))
}

impl Agent {
    /// What each connected peer last said of its tools: none for an older peer or one that hasn't
    /// checked them yet. One that withholds its machine's readings from this agent says only
    /// whether it has a PowerShell 7, and what helps.
    pub fn peer_tools(&self) -> HashMap<EndpointId, Vec<ToolReport>> {
        let peers = self.inner.peers.lock().unwrap();
        let told = |(id, peer): (&EndpointId, &super::PeerHandle)| Some((*id, peer.tools.clone()?));
        peers.iter().filter_map(told).collect()
    }

    /// Notes a tool Proofkin is bringing or couldn't bring, by its line. One that is there
    /// (`brought`) is checked in the sandbox now, and its line goes with that check's.
    pub(crate) fn note_brought(&self, tool: ToolReport) {
        let there = tool.brought;
        let checks = self.inner.checks_tools;
        self.inner.know_tools(|known| {
            known.brought.retain(|line| line.name != tool.name);
            // With no check, nothing says that it starts in the sandbox, nor that it doesn't.
            if checks || !there {
                known.brought.push(tool);
            }
        });
        if there {
            self.inner.tools_due.notify_one();
        }
    }
}

impl Inner {
    /// Takes in what `learn` learned of the tools, and tells the peers when that changes the
    /// report.
    pub(super) fn know_tools(&self, learn: impl FnOnce(&mut KnownTools)) {
        let mut slots = self.slots.lock().unwrap();
        let before = slots.tools.report();
        learn(&mut slots.tools);
        if slots.tools.report() != before {
            self.announce_load(&slots);
        }
    }

    /// Checks this agent's tools with `tools` now and each time that is due, until it stops.
    pub(super) async fn watch_tools(self: Arc<Self>, tools: Arc<dyn ToolCheck>) {
        let mut shutdown = self.shutdown.subscribe();
        let check = async {
            let [first, longest] = CHECK_AGAIN;
            let mut wait = first;
            loop {
                self.check_tools(&*tools).await;
                let in_doubt = self.slots.lock().unwrap().tools.in_doubt();
                tokio::select! {
                    () = self.tools_due.notified() => wait = first,
                    () = tokio::time::sleep(wait), if in_doubt => wait = longest.min(wait * 2),
                }
            }
        };
        tokio::select! {
            _ = shutdown.wait_for(|stopping| *stopping) => {}
            () = check => {}
        }
    }

    /// One check at a time: what one that began before the work drive came back found never
    /// replaces what a later one did.
    pub(super) async fn check_tools(&self, tools: &dyn ToolCheck) {
        let _measuring = self.measuring.lock().await;
        // What the check finds is there, so an earlier look mustn't say that it isn't.
        self.look_for_shell_tools().await;
        let there: Vec<String> = {
            let slots = self.slots.lock().unwrap();
            let brought = slots.tools.brought.iter().filter(|tool| tool.brought);
            brought.map(|tool| tool.name.clone()).collect()
        };
        let reports = tools.check().await;
        // Before its peers hear of tools that only went with the drive.
        self.notice_missing_drive().await;
        self.know_tools(|known| {
            known.take_check(reports);
            let seen = |tool: &ToolReport| tool.brought && there.contains(&tool.name);
            known.brought.retain(|tool| !seen(tool));
        });
    }

    /// Looks for the tools a model's shell needs beside the sandbox. Whether it has another
    /// PowerShell 7 or Python than at the last look, which only a check can say to start in it.
    async fn look_for_shell_tools(&self) -> bool {
        let Some(probe) = &self.shell_tools else {
            return false;
        };
        let looking = probe.lock().await;
        let probe = looking.clone();
        let Ok(found) = tokio::task::spawn_blocking(move || probe()).await else {
            return false;
        };
        let mut other = false;
        self.know_tools(|known| {
            let there = no_powershell(found.as_deref()).is_none();
            other = there && known.found.is_some() && known.found != found;
            known.found = found;
        });
        other
    }

    /// Looks for the tools a model's shell needs, as before a task that has one is judged, and
    /// has them checked if that is due.
    pub(super) async fn find_shell_tools(&self) {
        if self.look_for_shell_tools().await {
            self.tools_due.notify_one();
        }
    }

    /// Looks for the tools a model's shell needs at start and every [`TOOLCHAIN_POLL`]: a boss
    /// then knows before it sends a task.
    pub(super) async fn watch_shell_tools(self: Arc<Self>) {
        let mut shutdown = self.shutdown.subscribe();
        loop {
            self.find_shell_tools().await;
            tokio::select! {
                _ = tokio::time::sleep(TOOLCHAIN_POLL) => {}
                _ = shutdown.wait_for(|stopped| *stopped) => return,
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use futures_util::future::BoxFuture;

    use super::*;
    use crate::agent::connections::tests::connected_peer;
    use crate::agent::slots::Slots;
    use crate::agent::tests::{grant, local_peer};
    use crate::agent::{Message, ShellToolsProbe};
    use crate::shares::DATA_SHARE;

    /// A tool's line: OK with `version`, or not found.
    fn line(name: &str, version: Option<&str>) -> ToolReport {
        ToolReport {
            name: name.to_owned(),
            ok: version.is_some(),
            version: version.map(str::to_owned),
            why: version.is_none().then(|| "not found".to_owned()),
            help: version.is_none().then(|| POWERSHELL.help.to_owned()),
            ..ToolReport::default()
        }
    }

    fn powershell(version: Option<&str>) -> ToolReport {
        line("PowerShell 7", version)
    }

    /// What a machine has now: as a check in the sandbox finds it, and as a look beside it does.
    pub(crate) struct FakeTools {
        checked: Mutex<Vec<ToolReport>>,
        found: Mutex<Vec<ToolReport>>,
        checks: AtomicUsize,
    }

    impl FakeTools {
        fn new(checked: Vec<ToolReport>, found: Vec<ToolReport>) -> Arc<Self> {
            Arc::new(Self {
                checked: Mutex::new(checked),
                found: Mutex::new(found),
                checks: AtomicUsize::new(0),
            })
        }

        /// The machine has `found` now, of which the sandbox starts what `checked` says.
        fn are(&self, checked: Vec<ToolReport>, found: Vec<ToolReport>) {
            *self.checked.lock().unwrap() = checked;
            *self.found.lock().unwrap() = found;
        }

        fn probe(self: &Arc<Self>) -> ShellToolsProbe {
            let tools = self.clone();
            Arc::new(move || Some(tools.found.lock().unwrap().clone()))
        }
    }

    impl ToolCheck for FakeTools {
        fn check(&self) -> BoxFuture<'_, Vec<ToolReport>> {
            Box::pin(async {
                self.checks.fetch_add(1, Ordering::SeqCst);
                self.checked.lock().unwrap().clone()
            })
        }
    }

    /// Waits until `boss` was told `reports` of `worker`'s tools.
    pub(crate) async fn told(boss: &Agent, worker: &Agent, reports: &[ToolReport]) {
        let id = worker.id();
        let last = || boss.peer_tools().get(&id).cloned();
        let wait = async {
            while last().as_deref() != Some(reports) {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        };
        let waited = tokio::time::timeout(Duration::from_secs(20), wait).await;
        waited.unwrap_or_else(|_| panic!("the boss was told {:?}, not {reports:?}", last()));
    }

    /// Whether `boss` takes `worker` for one without a PowerShell 7.
    pub(crate) fn no_shell(boss: &Agent, worker: &Agent) -> bool {
        let peers = boss.peers();
        let peer = peers.iter().find(|peer| peer.id == worker.id()).unwrap();
        peer.load.unwrap().no_powershell.is_some()
    }

    /// A worker that checks its tools with `check` and looks for them with `probe`, connected to
    /// its boss.
    pub(crate) async fn connected(
        check: Arc<dyn ToolCheck>,
        probe: ShellToolsProbe,
    ) -> (Agent, Agent) {
        let mut boss = local_peer("boss");
        let mut worker = local_peer("worker");
        boss.trust
            .allow(grant("worker", worker.secret_key.public(), DATA_SHARE));
        worker
            .trust
            .allow(grant("boss", boss.secret_key.public(), DATA_SHARE));
        worker.tool_check = Some(check);
        worker.shell_tools = Some(probe);
        let (worker, _we) = Agent::bind(worker).await.unwrap();
        let (boss, _be) = Agent::bind(boss).await.unwrap();
        boss.connect(worker.addr()).await.unwrap();
        (boss, worker)
    }

    #[tokio::test]
    async fn a_worker_tells_its_boss_its_tools_at_its_start_and_again_when_one_was_brought() {
        let git = line("Git", Some("2.56.1"));
        let none = vec![powershell(None), git.clone()];
        let tools = FakeTools::new(none.clone(), vec![powershell(None)]);
        let (boss, worker) = connected(tools.clone(), tools.probe()).await;
        told(&boss, &worker, &none).await;
        assert!(no_shell(&boss, &worker));
        assert!(worker.peer_tools().is_empty(), "the boss checks none");

        // On its way, then there but not checked yet: neither is OK.
        let bringing = ToolReport {
            bringing: true,
            version: Some("7.7.1".into()),
            ..powershell(None)
        };
        worker.note_brought(bringing.clone());
        told(&boss, &worker, &[bringing.clone(), git.clone()]).await;
        assert!(no_shell(&boss, &worker));

        let seven = ToolReport {
            brought: true,
            size: Some(256),
            ..powershell(Some("7.7.1"))
        };
        tools.are(vec![seven.clone(), git.clone()], vec![seven.clone()]);
        let there = ToolReport {
            brought: true,
            ..bringing
        };
        worker.note_brought(there);
        told(&boss, &worker, &[seven, git]).await;
        assert!(!no_shell(&boss, &worker));
        boss.shutdown().await;
        worker.shutdown().await;
    }

    /// Another agent of the machine may bring what this one couldn't. With an OK PowerShell 7 no
    /// other check is due, so the word that the tool is there has it made.
    #[tokio::test]
    async fn a_tool_that_failed_and_then_is_there_is_checked_and_its_failure_goes() {
        let seven = powershell(Some("7.7.1"));
        let none = vec![seven.clone(), line("Node.js", None)];
        let tools = FakeTools::new(none, vec![seven.clone()]);
        let (boss, worker) = connected(tools.clone(), tools.probe()).await;
        let failed = ToolReport {
            failed: Some("no network".into()),
            ..line("Node.js", None)
        };
        worker.note_brought(failed.clone());
        told(&boss, &worker, &[seven.clone(), failed]).await;

        let node = ToolReport {
            brought: true,
            ..line("Node.js", Some("26.15.1"))
        };
        tools.are(vec![seven.clone(), node.clone()], vec![seven.clone()]);
        worker.note_brought(ToolReport {
            bringing: true,
            brought: true,
            ..line("Node.js", None)
        });
        told(&boss, &worker, &[seven, node]).await;
        boss.shutdown().await;
        worker.shutdown().await;
    }

    /// From the download to what placement goes by: a worker on a Windows machine without a
    /// PowerShell 7 refuses a task with a shell until Proofkin brought one, and takes it then,
    /// without a restart.
    #[tokio::test]
    async fn a_worker_takes_tasks_with_a_shell_once_it_brought_powershell_7_without_a_restart() {
        use crate::brought_tools::missing::tests::Fixture;
        use crate::llm::policy::tools::{NoPowershell, Search, look};
        use crate::llm::{Access, LlmTask, Provider};

        /// A sandbox that starts each PowerShell 7 there is.
        struct Starts(Search<'static>);
        impl ToolCheck for Starts {
            fn check(&self) -> BoxFuture<'_, Vec<ToolReport>> {
                Box::pin(async { look(&self.0).unwrap() })
            }
        }

        let fixture = Fixture::new(true).await;
        let search = fixture.fake.search(true);
        let check = Arc::new(Starts(search.clone()));
        let (boss, worker) = connected(check, Arc::new(move || look(&search))).await;
        let edit = LlmTask::new(Provider::Copilot, "edit");
        let refusal = || worker.inner.shell_refusal(&edit, Access::Full);
        let missing = look(&fixture.fake.search(true)).unwrap();
        told(&boss, &worker, &missing).await;
        let load = boss.peers()[0].load.unwrap();
        assert_eq!(load.no_powershell, Some(NoPowershell::Missing));
        assert!(refusal().unwrap().contains("winget install"));

        let home = tempfile::tempdir().unwrap();
        let profile = crate::profile::Profile::open_in(home.path(), "worker").unwrap();
        let machine = fixture.machine(true);
        crate::workers::tools::provide(&machine, &profile, |tool| {
            if tool.name == POWERSHELL.name && !tool.brought {
                worker.note_brought(tool.clone());
                let refused = refusal().unwrap();
                assert!(
                    refused.ends_with("Proofkin is bringing it there"),
                    "{refused}"
                );
            }
            worker.note_brought(tool);
        })
        .await;
        let there = look(&fixture.fake.search(true)).unwrap();
        assert!(there[0].ok && there[0].brought, "{there:?}");
        let ok = |tools: &Vec<ToolReport>| tools[0] == there[0];
        let wait = async {
            while !boss.peer_tools().get(&worker.id()).is_some_and(ok) {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        };
        let waited = tokio::time::timeout(Duration::from_secs(20), wait).await;
        waited.unwrap_or_else(|_| panic!("{:?}", boss.peer_tools()));
        assert!(!no_shell(&boss, &worker));
        assert_eq!(refusal(), None);
        boss.shutdown().await;
        worker.shutdown().await;
    }

    /// One installed since is noticed without a restart, and one that goes at once.
    #[tokio::test]
    async fn another_powershell_7_is_ok_only_once_checked_in_the_sandbox_and_a_gone_one_never() {
        let tools = FakeTools::new(vec![powershell(None)], vec![powershell(None)]);
        let (boss, worker) = connected(tools.clone(), tools.probe()).await;
        told(&boss, &worker, &[powershell(None)]).await;

        // The machine has it, but it doesn't start in the sandbox.
        let store = ToolReport {
            why: Some("it can't be started in the sandbox".into()),
            ..powershell(None)
        };
        tools.are(vec![store.clone()], vec![powershell(Some("7.6.0"))]);
        worker.inner.find_shell_tools().await;
        told(&boss, &worker, std::slice::from_ref(&store)).await;
        assert!(no_shell(&boss, &worker));
        let in_doubt = worker.inner.slots.lock().unwrap().tools.in_doubt();
        assert!(in_doubt, "it is checked again later");

        let seven = powershell(Some("7.7.1"));
        tools.are(vec![seven.clone()], vec![seven.clone()]);
        worker.inner.find_shell_tools().await;
        told(&boss, &worker, std::slice::from_ref(&seven)).await;
        assert!(!no_shell(&boss, &worker));
        let checks = tools.checks.load(Ordering::SeqCst);
        worker.inner.find_shell_tools().await;

        tools.are(vec![seven], vec![powershell(None)]);
        worker.inner.find_shell_tools().await;
        told(&boss, &worker, &[powershell(None)]).await;
        assert_eq!(tools.checks.load(Ordering::SeqCst), checks, "none was due");
        boss.shutdown().await;
        worker.shutdown().await;
    }

    /// Issue #4894: a check says whether a Python installed since starts in the sandbox, and that
    /// again when another one takes its place in the same folder.
    #[tokio::test]
    async fn another_python_is_checked_in_the_sandbox_without_a_restart() {
        use crate::llm::policy::tools::{PYTHON, look, tests::FakeMachine};

        let machine = FakeMachine::new();
        machine.install("Program Files/PowerShell/7", "pwsh.exe", "PowerShell 7.6.0");
        machine.bring(&PYTHON);
        let seven = powershell(Some("7.6.0"));
        let has = |version| vec![seven.clone(), line("Python", version)];
        let tools = FakeTools::new(has(Some("3.13.18")), Vec::new());
        let search = machine.search(true);
        let (boss, worker) = connected(tools.clone(), Arc::new(move || look(&search))).await;
        told(&boss, &worker, &has(Some("3.13.18"))).await;

        tools.are(has(None), Vec::new());
        let own = machine.install("Program Files/Python313", "python.exe", "Python 3.13.1");
        worker.inner.find_shell_tools().await;
        told(&boss, &worker, &has(None)).await;

        tools.are(has(Some("3.13.1")), Vec::new());
        let program = std::fs::File::options();
        let program = program.clone().write(true).open(own.join("python.exe"));
        let later = std::time::SystemTime::now() + Duration::from_secs(60);
        program.unwrap().set_modified(later).unwrap();
        worker.inner.find_shell_tools().await;
        told(&boss, &worker, &has(Some("3.13.1"))).await;
        boss.shutdown().await;
        worker.shutdown().await;
    }

    /// Issue #4894: a busy machine may have been why, or a `python3` that couldn't be made. One
    /// of its own that didn't start isn't found anymore until it changes.
    #[test]
    fn a_python_that_gave_a_check_no_answer_is_checked_again_later() {
        let seven = powershell(Some("7.7.1"));
        let no_answer = ToolReport {
            no_answer: true,
            ..line("Python", None)
        };
        let in_doubt = |python: ToolReport, found: Option<&str>| {
            let known = KnownTools {
                checked: Some(vec![seven.clone(), python]),
                found: Some(vec![seven.clone(), line("Python", found)]),
                ..KnownTools::default()
            };
            known.in_doubt()
        };
        let own = Some("3.13.1");
        assert!(in_doubt(no_answer.clone(), own));
        assert!(!in_doubt(no_answer, None), "the machine has none");
        assert!(in_doubt(line("Python", None), own));
        assert!(!in_doubt(line("Python", None), None));
        assert!(!in_doubt(line("Python", own), own));
    }

    #[test]
    fn only_the_check_in_the_sandbox_makes_a_tool_ok() {
        let mut known = KnownTools::default();
        assert_eq!(known.report(), None);
        known.found = Some(vec![powershell(Some("7.7.1"))]);
        assert_eq!(known.report(), None, "it may not start in the sandbox");
        let there = ToolReport {
            ok: false,
            bringing: true,
            brought: true,
            ..powershell(Some("7.7.1"))
        };
        known.brought = vec![there];
        known.checked = Some(vec![powershell(None)]);
        assert!(no_powershell(known.report().as_deref()).is_some());

        // Why it couldn't be brought goes with why it isn't there.
        let failed = ToolReport {
            failed: Some("no network".into()),
            ..powershell(None)
        };
        let git = line("Git", Some("2.56.1"));
        known.brought = vec![failed.clone()];
        known.checked = Some(vec![powershell(None), git.clone()]);
        assert_eq!(known.report(), Some(vec![failed, git]));
        // The owner installed one instead.
        known.checked = Some(vec![powershell(Some("7.4.0"))]);
        assert_eq!(known.report(), Some(vec![powershell(Some("7.4.0"))]));
    }

    /// How an upgrade goes shows beside the older copy that serves until it is there, and stops
    /// no work that copy can do.
    #[test]
    fn an_older_copy_stays_ok_and_says_that_a_newer_is_on_its_way_or_why_it_didnt_come() {
        let copy = |version: &str| ToolReport {
            brought: true,
            size: Some(256),
            ..powershell(Some(version))
        };
        let bringing = ToolReport {
            bringing: true,
            version: Some("7.7.1".into()),
            ..powershell(None)
        };
        let failed = ToolReport {
            failed: Some("no network".into()),
            ..powershell(None)
        };
        let report = |version: &str, tool: &ToolReport| {
            let known = KnownTools {
                checked: Some(vec![copy(version)]),
                found: Some(vec![copy(version)]),
                brought: vec![tool.clone()],
                ..KnownTools::default()
            };
            let report = known.report();
            assert_eq!(no_powershell(report.as_deref()), None);
            report.unwrap().remove(0)
        };
        let on_its_way = ToolReport {
            bringing: true,
            ..copy("7.5.0")
        };
        assert_eq!(report("7.5.0", &bringing), on_its_way);
        let didnt_come = ToolReport {
            failed: failed.failed.clone(),
            ..copy("7.5.0")
        };
        assert_eq!(report("7.5.0", &failed), didnt_come);
        // Another agent on the machine brought it since.
        assert_eq!(report("7.7.1", &failed), copy("7.7.1"));
    }

    /// What the check in the sandbox couldn't ask refuses no work while the machine has it, nor
    /// does a newer version on its way while another copy serves.
    #[test]
    fn a_powershell_7_that_is_there_serves_while_the_check_or_a_download_says_nothing_of_it() {
        let lacks = |known: &KnownTools| no_powershell(known.report().as_deref()).is_some();
        let unchecked = ToolReport {
            unchecked: true,
            why: Some("the sandbox didn't start".into()),
            ..powershell(None)
        };
        let mut known = KnownTools {
            checked: Some(vec![unchecked.clone()]),
            found: Some(vec![powershell(Some("7.7.0"))]),
            ..KnownTools::default()
        };
        assert_eq!(known.report(), Some(vec![unchecked]), "it is still MISS");
        assert!(!lacks(&known));
        assert!(known.in_doubt(), "it is checked again later");
        known.found = Some(vec![powershell(None)]);
        assert_eq!(known.report(), Some(vec![powershell(None)]));
        assert!(lacks(&known), "it is gone since");

        let bringing = ToolReport {
            bringing: true,
            ..powershell(None)
        };
        // There, before the first check is done.
        let there = ToolReport {
            brought: true,
            version: Some("7.7.1".into()),
            ..bringing.clone()
        };
        for brought in [bringing, there] {
            known = KnownTools {
                found: Some(vec![powershell(Some("7.7.0"))]),
                brought: vec![brought],
                ..KnownTools::default()
            };
            assert!(!lacks(&known), "{known:?}");
            known.found = Some(vec![powershell(None)]);
            assert!(lacks(&known), "{known:?}");
        }
    }

    /// Without a sandbox a model gets no shell: that the machine has no PowerShell 7, or couldn't
    /// be brought one, is no reason to refuse work.
    #[test]
    fn a_host_without_a_sandbox_takes_work_when_no_powershell_7_is_found_or_brought() {
        let no_sandbox = ToolReport {
            unchecked: true,
            no_sandbox: true,
            ..powershell(None)
        };
        let failed = ToolReport {
            failed: Some("no network".into()),
            ..powershell(None)
        };
        let known = KnownTools {
            checked: Some(vec![no_sandbox]),
            found: Some(vec![powershell(None)]),
            brought: vec![failed],
            ..KnownTools::default()
        };
        let report = known.report().unwrap();
        assert!(!report[0].ok && report[0].failed.is_some(), "{report:?}");
        assert_eq!(no_powershell(Some(&report)), None);
        assert!(known.in_doubt(), "it is checked again later");
    }

    /// What checks say of PowerShell 7 on a host without one: that there is no sandbox, and
    /// nothing, as no shell started.
    fn no_sandbox_and_no_answer() -> [ToolReport; 2] {
        let no_answer = ToolReport {
            no_answer: true,
            why: Some("a model's shell didn't start".into()),
            help: Some("run `proofkin doctor` on it: it says why".into()),
            ..powershell(None)
        };
        let no_sandbox = ToolReport {
            unchecked: true,
            no_sandbox: true,
            why: Some("the sandbox of a model's shell doesn't start".into()),
            ..no_answer.clone()
        };
        [no_sandbox, no_answer]
    }

    /// Checks the tools of a worker on a host without a PowerShell 7 once for each of `checks`:
    /// whether it refuses a Copilot task with a shell after each. Each leaves another check due.
    async fn refuses_after(checks: &[&ToolReport]) -> Vec<bool> {
        use crate::llm::{Access, LlmTask, Provider};

        let mut config = local_peer("worker");
        config.shell_tools = Some(Arc::new(|| Some(vec![powershell(None)])));
        let (worker, _events) = Agent::bind(config).await.unwrap();
        let edit = LlmTask::new(Provider::Copilot, "edit");
        let mut refuses = Vec::new();
        for check in checks {
            let tools = FakeTools::new(vec![(*check).clone()], Vec::new());
            worker.inner.check_tools(&*tools).await;
            refuses.push(worker.inner.shell_refusal(&edit, Access::Full).is_some());
            let in_doubt = worker.inner.slots.lock().unwrap().tools.in_doubt();
            assert!(in_doubt, "it is checked again after {check:?}");
        }
        worker.shutdown().await;
        refuses
    }

    #[tokio::test]
    async fn a_host_without_a_sandbox_still_takes_work_after_checks_that_get_no_answer() {
        let [no_sandbox, no_answer] = no_sandbox_and_no_answer();
        let checks = [&no_sandbox, &no_answer, &no_answer, &no_sandbox];
        assert_eq!(refuses_after(&checks).await, [false; 4]);
    }

    #[tokio::test]
    async fn a_first_check_that_gets_no_answer_is_made_again_and_no_sandbox_then_takes_work() {
        let [no_sandbox, no_answer] = no_sandbox_and_no_answer();
        let checks = [&no_answer, &no_sandbox];
        assert_eq!(refuses_after(&checks).await, [true, false]);
    }

    /// A worker of another person's tells its boss no more of its tools than that PowerShell 7
    /// is on its way, which is enough for a step pinned there to wait for it, then run.
    #[tokio::test]
    async fn a_step_waits_for_another_persons_worker_to_bring_powershell_7_then_runs() {
        use crate::llm::{Access, Executor, LlmTask, Provider, Ran, TaskContext};
        use crate::plan::{Plan, SquadStore, StepState, run_plan};

        struct Works;
        #[async_trait::async_trait]
        impl Executor for Works {
            fn providers(&self) -> Vec<Provider> {
                vec![Provider::Copilot]
            }

            async fn execute(&self, _: &LlmTask, _: &TaskContext) -> anyhow::Result<Ran> {
                Ok(Ran::new("worked".to_owned(), None))
            }
        }

        let data = tempfile::tempdir().unwrap();
        let mut boss = local_peer("boss");
        let mut worker = local_peer("worker");
        let boss_id = boss.secret_key.public();
        boss.trust
            .allow(grant("worker", worker.secret_key.public(), DATA_SHARE));
        let mut entry = grant("boss", boss_id, DATA_SHARE);
        entry.access = Access::Full;
        worker.trust.allow(entry);
        worker.trust.set_other_person(boss_id, true);
        worker.shares = crate::shares::ShareStore::with_data(data.path().to_path_buf());
        worker.shares.shares[0].max_access = Access::Full;
        worker.executor = Some(Arc::new(Works));
        let (worker, _we) = Agent::bind(worker).await.unwrap();
        let (boss, _be) = Agent::bind(boss).await.unwrap();
        let bringing = ToolReport {
            bringing: true,
            size: Some(256),
            ..powershell(Some("7.7.1"))
        };
        let bringing = ToolReport {
            ok: false,
            ..bringing
        };
        worker.note_brought(bringing.clone());
        boss.connect(worker.addr()).await.unwrap();
        let only = ToolReport {
            version: None,
            size: None,
            ..bringing.clone()
        };
        told(&boss, &worker, &[only]).await;

        let plan = Plan::parse("work @worker do it").unwrap();
        let mut waited = false;
        let squads = SquadStore::default();
        let run = run_plan(&boss, &squads, &plan, |_, state| {
            if let StepState::WaitingForPeer { progress } = state
                && progress.text.contains("Proofkin is bringing it there")
                && !waited
            {
                waited = true;
                worker.note_brought(ToolReport {
                    brought: true,
                    ..bringing.clone()
                });
            }
        });
        let states = tokio::time::timeout(Duration::from_secs(60), run).await;
        let states = states.expect("the step runs once it is there");
        assert!(
            matches!(&states["work"], StepState::Done { output, .. } if output == "worked"),
            "{states:?}"
        );
        assert!(waited);
        boss.shutdown().await;
        worker.shutdown().await;
    }

    /// Issue #1214: another person's agent is told only whether there is a PowerShell 7, and what
    /// helps, by what a load is made of and by what is sent.
    #[tokio::test]
    async fn a_load_tells_the_tools_only_to_peers_that_get_the_machines_readings() {
        let peer = iroh::SecretKey::generate().public();
        let mut slots = Slots::default();
        slots.tools.checked = Some(vec![line("Git", Some("2.56.1")), powershell(None)]);
        let tools = |load: Message| match load {
            Message::Load { tools, .. } => tools,
            other => panic!("a load report: {other:?}"),
        };
        assert_eq!(
            tools(slots.load_for(&peer, true, false)),
            slots.tools.checked
        );
        let only = ToolReport {
            why: None,
            ..powershell(None)
        };
        assert_eq!(
            tools(slots.load_without_machine(&peer, true, false)),
            Some(vec![only.clone()])
        );
        slots.tools.checked = Some(vec![line("Git", Some("2.56.1"))]);
        assert_eq!(tools(slots.load_without_machine(&peer, true, false)), None);

        for withheld in [false, true] {
            let mut worker = local_peer("worker");
            worker.trust.allow(grant("boss", peer, DATA_SHARE));
            worker.trust.set_other_person(peer, withheld);
            let fake = FakeTools::new(Vec::new(), vec![powershell(None)]);
            worker.shell_tools = Some(fake.probe());
            let (worker, _events) = Agent::bind(worker).await.unwrap();
            let mut sent = connected_peer(&worker, peer, 1);
            worker.inner.find_shell_tools().await;
            worker.inner.update_slots(|_| {});
            let last = std::iter::from_fn(|| sent.try_recv().ok())
                .filter(|message| matches!(message, Message::Load { .. }))
                .last();
            let expected = if withheld {
                only.clone()
            } else {
                powershell(None)
            };
            assert_eq!(
                tools(last.unwrap()),
                Some(vec![expected]),
                "withheld: {withheld}"
            );
            worker.shutdown().await;
        }
    }
}
