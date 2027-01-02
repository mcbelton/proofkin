//! The tools a worker's models need in a shell, at its start (#4895): it brings those its
//! machine lacks ([`missing`](crate::brought_tools::missing)), tells its peers of each while it
//! is on its way and why one couldn't come, and removes the older copies. Whether one that is
//! there will do is for the agent's check in the sandbox to say ([`crate::tool_check`]). So the
//! first start after an upgrade brings the version the new release names. A tool that couldn't
//! be brought for a reason that may pass, such as no network or a full disk, is tried again
//! while the worker runs, the others at its next start. The machine's own Python that the check
//! finds not to start in the sandbox is replaced while it runs too ([`own_not_started`], #4894).
//! All of it goes on beside the worker, which serves meanwhile.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::Instant;

use crate::agent::Agent;
use crate::brought_tools::Again;
use crate::brought_tools::missing::{Machine, State};
use crate::llm::policy::tools::{Brought, Tool, own_not_started};
use crate::profile::Profile;
use crate::protocol::ToolReport;

/// How long an older copy that is still in use stays before its removal is tried again.
const REMOVE_AGAIN: Duration = Duration::from_secs(60 * 60);

/// How long after a tool couldn't be brought for a reason that may pass it is tried again. It
/// waits twice as long each time, up to the second, or that long from the start
/// ([`Again::Seldom`]).
const BRING_AGAIN: [Duration; 2] = [Duration::from_secs(5 * 60), Duration::from_secs(60 * 60)];

/// Brings what is missing, for the worker `agent` of `profile`.
pub fn spawn(agent: Agent, profile: Profile) {
    tokio::spawn(async move {
        let machine = Arc::new(Machine::here());
        if machine.tools().next().is_none() {
            return;
        }
        let not_started = own_not_started();
        serve(&machine, &profile, BRING_AGAIN, not_started, |tool| {
            agent.note_brought(tool)
        })
        .await;
    });
}

/// [`keep`], now and each time one of the machine's own tools turns out not to start in the
/// sandbox, as `not_started` says, so that Proofkin's copy has to take its place.
async fn serve(
    machine: &Arc<Machine>,
    profile: &Profile,
    waits: [Duration; 2],
    mut not_started: watch::Receiver<u64>,
    tell: impl Fn(ToolReport),
) {
    loop {
        keep(machine, profile, waits, &mut not_started, &tell).await;
        if not_started.changed().await.is_err() {
            return;
        }
    }
}

/// Brings what `machine` lacks and removes the older copies, until neither is left to try again.
/// What `not_started` says while it waits is seen to here, and isn't left for [`serve`].
async fn keep(
    machine: &Arc<Machine>,
    profile: &Profile,
    [first, longest]: [Duration; 2],
    not_started: &mut watch::Receiver<u64>,
    tell: impl Fn(ToolReport),
) {
    let start = Instant::now();
    // The tools still to bring: when each is tried, and how long it waits if that fails.
    // And whether it failed before.
    let mut due: Vec<_> = (machine.tools())
        .map(|tool| (tool, start, first, false))
        .collect();
    loop {
        let mut left = Vec::new();
        for (tool, at, wait, failed) in due {
            if at > Instant::now() {
                left.push((tool, at, wait, failed));
                continue;
            }
            match provide_tool(machine, profile, tool, failed, &tell).await {
                Some(Again::Soon) => {
                    left.push((tool, Instant::now() + wait, longest.min(wait * 2), true));
                }
                Some(Again::Seldom) => left.push((tool, Instant::now() + longest, wait, true)),
                None => {}
            }
        }
        due = left;
        let older_left = remove_older(machine).await;
        let remove = older_left.then(|| Instant::now() + REMOVE_AGAIN);
        let Some(next) = due.iter().map(|(_, at, ..)| *at).chain(remove).min() else {
            return;
        };
        tokio::select! {
            () = tokio::time::sleep_until(next) => {}
            _ = not_started.changed() => {
                // Those that wait to be tried again still do.
                let waits = |tool: &Tool| due.iter().any(|((one, _), ..)| one.name == tool.name);
                let others = machine.tools().filter(|(tool, _)| !waits(tool));
                let now = Instant::now();
                let others: Vec<_> = others.map(|tool| (tool, now, first, false)).collect();
                due.extend(others);
            }
        }
    }
}

/// Brings `tool` if `machine` lacks it, unless `profile` has that turned off now, and `tell`s
/// that it is on its way, then that it is there, not checked yet, or why it couldn't come. One
/// that `failed` before and is there by now, as when another agent brought it, is told too, so
/// that it is checked and the failure goes. Returns how soon to try again, if that can help.
async fn provide_tool(
    machine: &Machine,
    profile: &Profile,
    (tool, brought): (&'static Tool, &'static Brought),
    failed: bool,
    tell: impl Fn(ToolReport),
) -> Option<Again> {
    let line = ToolReport {
        name: tool.name.to_owned(),
        help: Some(tool.help.to_owned()),
        ..ToolReport::default()
    };
    let on_its_way = ToolReport {
        version: Some(brought.version.to_owned()),
        bringing: true,
        ..line.clone()
    };
    let starts = || {
        eprintln!("bringing {} ({})", tool.name, brought.version);
        tell(on_its_way.clone());
    };
    let state = machine.provide(tool, profile.brings_tools(), starts).await;
    if let Some(text) = state.told(tool, brought) {
        eprintln!("{text}");
    }
    match state {
        State::Here { found, size, new } if new || failed => {
            tell(ToolReport {
                version: Some(found.version.map(|number| number.to_string()).join(".")),
                brought: true,
                size,
                ..on_its_way
            });
            None
        }
        State::Failed(error) => {
            tell(ToolReport {
                failed: Some(error.for_peers()),
                ..line
            });
            error.reason.again()
        }
        State::Here { .. } | State::Missing => None,
    }
}

/// Brings each tool `machine` lacks, once ([`provide_tool`]).
#[cfg(test)]
pub(crate) async fn provide(machine: &Machine, profile: &Profile, tell: impl Fn(ToolReport)) {
    for tool in machine.tools() {
        provide_tool(machine, profile, tool, false, &tell).await;
    }
}

/// Removes the older copies nothing uses, and says whether any is left.
async fn remove_older(machine: &Arc<Machine>) -> bool {
    let machine = machine.clone();
    let removed = tokio::task::spawn_blocking(move || machine.remove_older()).await;
    let mut left = false;
    for (tool, older) in removed.unwrap_or_default() {
        for version in older.removed {
            eprintln!("removed the older {} {version}", tool.name);
        }
        left |= !older.kept.is_empty();
    }
    left
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::brought_tools::hold;
    use crate::brought_tools::missing::tests::Fixture;
    use crate::brought_tools::tests::ok;
    use crate::llm::policy::tools::{NODE, POWERSHELL, PYTHON};

    /// A worker's profile.
    struct Worker {
        _home: tempfile::TempDir,
        profile: Profile,
    }

    impl Worker {
        fn new() -> Self {
            let home = tempfile::tempdir().unwrap();
            let profile = Profile::open_in(home.path(), "worker").unwrap();
            std::fs::create_dir_all(&profile.dir).unwrap();
            Self {
                _home: home,
                profile,
            }
        }

        /// What it told as its start provided the tools.
        async fn start(&self, machine: &Machine) -> Vec<ToolReport> {
            let told = RefCell::new(Vec::new());
            provide(machine, &self.profile, |tool| told.borrow_mut().push(tool)).await;
            told.into_inner()
        }
    }

    /// `tool`'s line while Proofkin brings it, and once it is there with `size` bytes: never OK.
    fn on_its_way(tool: &Tool, size: Option<u64>) -> ToolReport {
        ToolReport {
            name: tool.name.into(),
            version: Some(tool.brought.unwrap().version.into()),
            bringing: true,
            brought: size.is_some(),
            size,
            help: Some(tool.help.into()),
            ..ToolReport::default()
        }
    }

    #[tokio::test]
    async fn the_first_start_after_an_upgrade_brings_the_new_version_and_the_old_goes_once_unused()
    {
        let mut fixture = Fixture::new(true).await;
        fixture.fake.node_on_path("nodejs", "v24.1.0");
        let old = fixture.fake.bring_version(&POWERSHELL, "7.0.0");
        let tools = old.parent().unwrap().parent().unwrap();
        let in_use = hold("powershell", "7.0.0", tools).unwrap().unwrap();

        let worker = Worker::new();
        let machine = Arc::new(fixture.machine(true));
        let told = worker.start(&machine).await;
        let expected = [None, Some(8)].map(|size| on_its_way(&POWERSHELL, size));
        assert_eq!(told, expected, "nothing of the Node.js that was there");
        let new = old.with_file_name(POWERSHELL.brought.unwrap().version);
        assert!(new.join("pwsh.exe").is_file());

        assert!(remove_older(&machine).await, "a step still uses it");
        assert!(old.exists());
        drop(in_use);
        assert!(!remove_older(&machine).await);
        assert!(!old.exists());

        // The next start has it.
        assert_eq!(worker.start(&machine).await, []);
        assert_eq!(fixture.server.asked(), 1);
    }

    #[tokio::test]
    async fn a_tool_that_cant_be_brought_is_reported_with_the_reason_and_the_rest_still_comes() {
        let fixture = Fixture::new(false).await;
        let worker = Worker::new();
        let machine = fixture.machine(true);
        let told = worker.start(&machine).await;
        let [powershell, there, node, failed] = &told[..] else {
            panic!("{told:?}");
        };
        assert_eq!(*powershell, on_its_way(&POWERSHELL, None));
        assert_eq!(*there, on_its_way(&POWERSHELL, Some(8)));
        assert_eq!(*node, on_its_way(&NODE, None));
        assert!(!failed.bringing && !failed.ok, "{failed:?}");
        assert!(
            failed.failed.as_ref().unwrap().contains("404"),
            "{failed:?}"
        );
        assert_eq!(failed.help.as_deref(), Some(NODE.help));
        // Each try asks again.
        let asked = fixture.server.asked();
        assert_eq!(worker.start(&machine).await, told[2..]);
        assert_eq!(fixture.server.asked(), asked + 1);
    }

    /// Issue #4894: the worker's check finds that the machine's own Python doesn't start in the
    /// sandbox, or hangs there, once the start has brought what was missing, or while it waits for something else.
    #[tokio::test]
    async fn a_python_that_wont_start_in_the_sandbox_is_replaced_while_the_worker_runs() {
        for (waits_for_another, hangs) in [(false, false), (true, false), (false, true)] {
            let fixture = Fixture::python(true).await;
            let fake = &fixture.fake;
            fake.install("Program Files/Python313", "python.exe", "Python 3.13.1");
            let in_use = waits_for_another.then(|| {
                // An older copy in use is looked at again after an hour.
                let old = fake.bring_version(&PYTHON, "3.12.1");
                hold("python", "3.12.1", old.parent().unwrap().parent().unwrap()).unwrap()
            });
            let worker = Worker::new();
            let machine = Arc::new(fixture.machine(true));
            let (tell, mut told) = tokio::sync::mpsc::unbounded_channel();
            let not_started = own_not_started();
            let serves = serve(
                &machine,
                &worker.profile,
                BRING_AGAIN,
                not_started,
                |tool| {
                    tell.send(tool).unwrap();
                },
            );
            let replaced = async {
                tokio::time::sleep(Duration::from_millis(200)).await;
                assert!(told.try_recv().is_err(), "the machine's own serves");
                let own = PYTHON.search(&fake.search(true)).unwrap();
                let asked = PYTHON.asked(&own);
                match hangs {
                    true => PYTHON.note_hung(&asked),
                    false => PYTHON.note_start(&asked, false),
                }
                [told.recv().await.unwrap(), told.recv().await.unwrap()]
            };
            let told = tokio::select! {
                () = serves => unreachable!("it goes on while the worker runs"),
                told = tokio::time::timeout(Duration::from_secs(60), replaced) => told.unwrap(),
            };
            let expected = [None, Some(6)].map(|size| on_its_way(&PYTHON, size));
            assert_eq!(told, expected);
            assert_eq!(fixture.server.asked(), 1);
            assert!(PYTHON.search(&fake.search(true)).unwrap().brought);
            drop(in_use);
        }
    }

    /// Issue #4894: each pass downloads a tool again whose failure only a restart may help.
    #[tokio::test]
    async fn a_rejection_during_the_wait_for_an_older_copy_has_the_tools_looked_at_only_once() {
        let fixture = Fixture::new(false).await;
        fixture.server.answer("/node.zip", ok(b"another archive"));
        let old = fixture.fake.bring_version(&POWERSHELL, "7.0.0");
        let tools = old.parent().unwrap().parent().unwrap();
        let in_use = hold("powershell", "7.0.0", tools).unwrap().unwrap();
        let worker = Worker::new();
        let machine = Arc::new(fixture.machine(true));
        let (tell, mut told) = tokio::sync::mpsc::unbounded_channel();
        let (reject, not_started) = watch::channel(0);
        let serves = serve(
            &machine,
            &worker.profile,
            BRING_AGAIN,
            not_started,
            |tool| {
                tell.send(tool).unwrap();
            },
        );
        let a_moment = || tokio::time::sleep(Duration::from_millis(500));
        let rejected = async {
            let mut node_failed = async || while told.recv().await.unwrap().failed.is_none() {};
            node_failed().await;
            a_moment().await;
            reject.send_modify(|count| *count += 1);
            node_failed().await;
            a_moment().await;
            assert_eq!(fixture.server.asked(), 3, "Node.js twice");
            drop(in_use);
            tokio::time::pause();
            tokio::time::advance(REMOVE_AGAIN).await;
            tokio::time::resume();
            a_moment().await;
            assert!(!old.exists(), "the wait is over");
            a_moment().await;
            assert_eq!(fixture.server.asked(), 3);
        };
        tokio::select! {
            () = serves => unreachable!("it goes on while the worker runs"),
            done = tokio::time::timeout(Duration::from_secs(2 * 60 * 60), rejected) => done.unwrap(),
        }
    }

    /// A running worker tries a download that failed again, and has the tool once one works.
    #[tokio::test]
    async fn a_failed_download_is_tried_again_while_the_worker_runs_until_it_works() {
        let fixture = Fixture::new(false).await;
        let worker = Worker::new();
        let machine = Arc::new(fixture.machine(true));
        let told = RefCell::new(Vec::new());
        let tell = |tool: ToolReport| {
            if tool.failed.is_some() {
                fixture.serve_node();
            }
            told.borrow_mut().push(tool);
        };
        let waits = [Duration::from_millis(1); 2];
        keep(
            &machine,
            &worker.profile,
            waits,
            &mut own_not_started(),
            tell,
        )
        .await;
        let told = told.into_inner();
        let node: Vec<_> = told.iter().filter(|tool| tool.name == NODE.name).collect();
        let [starts, failed, again, there] = node[..] else {
            panic!("{node:?}");
        };
        assert!(failed.failed.is_some(), "{failed:?}");
        assert_eq!([starts, again], [&on_its_way(&NODE, None); 2]);
        assert_eq!(*there, on_its_way(&NODE, Some(4)));
        assert_eq!(fixture.server.asked(), 3, "PowerShell 7 came at the first");
    }

    /// The next try finds the copy another agent of the machine brought meanwhile: it is told as
    /// there, which has it checked and clears the failure.
    #[tokio::test]
    async fn a_tool_that_failed_and_another_agent_brought_is_told_as_there_at_the_next_try() {
        let fixture = Fixture::new(false).await;
        let worker = Worker::new();
        let machine = Arc::new(fixture.machine(true));
        let told = RefCell::new(Vec::new());
        let tell = |tool: ToolReport| {
            if tool.failed.is_some() {
                let folder = fixture.fake.bring(&NODE);
                std::fs::write(folder.join("node.exe"), "node").unwrap();
            }
            told.borrow_mut().push(tool);
        };
        let waits = [Duration::from_millis(1); 2];
        keep(
            &machine,
            &worker.profile,
            waits,
            &mut own_not_started(),
            tell,
        )
        .await;
        let mut told = told.into_inner();
        told.retain(|tool| tool.name == NODE.name);
        let [starts, failed, there] = &told[..] else {
            panic!("{told:?}");
        };
        assert_eq!(*starts, on_its_way(&NODE, None));
        assert!(failed.failed.is_some(), "{failed:?}");
        assert_eq!(*there, on_its_way(&NODE, Some(4)));
        assert_eq!(fixture.server.asked(), 2, "nothing is downloaded again");
    }

    /// A folder that can't be written, as while a virus scanner holds it, is tried again too, but
    /// at the longest wait from the start: a try may download the archive again.
    #[tokio::test]
    async fn a_folder_that_cant_be_written_is_tried_again_at_the_longest_wait_from_the_start() {
        let fixture = Fixture::new(true).await;
        let worker = Worker::new();
        let machine = Arc::new(fixture.machine(true));
        let tools = fixture.fake.root.path().join("proofkin").join("tools");
        std::fs::create_dir_all(&tools).unwrap();
        let in_the_way = tools.join(POWERSHELL.brought.unwrap().name);
        std::fs::write(&in_the_way, "").unwrap();
        let told = RefCell::new(Vec::new());
        let tell = |tool: ToolReport| {
            if tool.failed.is_some() {
                std::fs::remove_file(&in_the_way).unwrap();
            }
            told.borrow_mut().push(tool);
        };
        let waits = [Duration::from_secs(60 * 60), Duration::from_millis(1)];
        let mut not_started = own_not_started();
        let kept = keep(&machine, &worker.profile, waits, &mut not_started, tell);
        let in_time = tokio::time::timeout(Duration::from_secs(60), kept).await;
        in_time.expect("it waits the longest wait, here the shorter one");
        let mut told = told.into_inner();
        told.retain(|tool| tool.name == POWERSHELL.name);
        let [starts, failed, again, there] = &told[..] else {
            panic!("{told:?}");
        };
        let why = failed.failed.as_deref();
        assert_eq!(why, Some("its folder can't be written"));
        assert_eq!([starts, again], [&on_its_way(&POWERSHELL, None); 2]);
        assert_eq!(*there, on_its_way(&POWERSHELL, Some(8)));
    }

    /// The owner can turn it off while a worker waits to try again.
    #[tokio::test]
    async fn a_failed_download_is_not_tried_again_once_bring_tools_is_off() {
        let fixture = Fixture::new(false).await;
        let worker = Worker::new();
        let machine = Arc::new(fixture.machine(true));
        let tell = |tool: ToolReport| {
            if tool.failed.is_some() {
                worker.profile.clone().set_bring_tools(false).unwrap();
            }
        };
        let waits = [Duration::from_millis(1); 2];
        keep(
            &machine,
            &worker.profile,
            waits,
            &mut own_not_started(),
            tell,
        )
        .await;
        assert_eq!(fixture.server.asked(), 2);
    }

    #[tokio::test]
    async fn a_worker_whose_owner_turned_bring_tools_off_downloads_nothing() {
        let fixture = Fixture::new(true).await;
        let mut worker = Worker::new();
        let owner = worker.profile.clone();
        assert!(owner.brings_tools(), "on by default");
        owner.set_bring_tools(false).unwrap();
        let mut digital = Profile::open_in(owner.dir.parent().unwrap(), "digital").unwrap();
        std::fs::create_dir_all(&digital.dir).unwrap();
        digital.config.owner = Some(owner.name.clone());
        let config = serde_json::to_string(&digital.config).unwrap();
        std::fs::write(digital.dir.join("profile.json"), config).unwrap();
        for profile in [owner, digital] {
            worker.profile = profile;
            assert_eq!(worker.start(&fixture.machine(true)).await, []);
        }
        assert_eq!(fixture.server.asked(), 0);
    }
}
