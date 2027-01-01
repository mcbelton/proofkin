//! The tools a worker's models need in a shell, at its start (#4895): it brings those its
//! machine lacks ([`missing`](crate::brought_tools::missing)), tells its peers of each while it
//! is on its way and why one couldn't come, and removes the older copies. Whether one that is
//! there will do is for the agent's check in the sandbox to say ([`crate::tool_check`]). So the
//! first start after an upgrade brings the version the new release names. A tool that couldn't
//! be brought for a reason that may pass, such as no network, is tried again while the worker
//! runs, the others at its next start. All of it goes on beside the worker, which serves
//! meanwhile.

use std::sync::Arc;
use std::time::Duration;

use crate::agent::Agent;
use crate::brought_tools::missing::{Machine, State};
use crate::profile::Profile;
use crate::protocol::ToolReport;

/// How long an older copy that is still in use stays before its removal is tried again.
const REMOVE_AGAIN: Duration = Duration::from_secs(60 * 60);

/// How long after a tool couldn't be brought for a reason that may pass it is tried again. It
/// waits twice as long each time, up to the second.
const BRING_AGAIN: [Duration; 2] = [Duration::from_secs(5 * 60), Duration::from_secs(60 * 60)];

/// Brings what is missing, for the worker `agent` of `profile`.
pub fn spawn(agent: Agent, profile: Profile) {
    tokio::spawn(async move {
        let machine = Arc::new(Machine::here());
        if machine.tools().next().is_none() {
            return;
        }
        keep(&machine, &profile, BRING_AGAIN, |tool| {
            agent.note_brought(tool)
        })
        .await;
    });
}

/// Brings what `machine` lacks and removes the older copies, until neither is left to try again.
async fn keep(
    machine: &Arc<Machine>,
    profile: &Profile,
    [first, longest]: [Duration; 2],
    tell: impl Fn(ToolReport),
) {
    let mut wait = first;
    let mut lacks = true;
    loop {
        lacks = lacks && provide(machine, profile, &tell).await;
        let older_left = remove_older(machine).await;
        if lacks {
            tokio::time::sleep(wait).await;
            wait = longest.min(wait * 2);
        } else if older_left {
            tokio::time::sleep(REMOVE_AGAIN).await;
        } else {
            return;
        }
    }
}

/// Brings each tool `machine` lacks, unless `profile` has that turned off now, and `tell`s of
/// each that it is on its way, then that it is there, not checked yet, or why it couldn't come.
/// Returns whether one couldn't for a reason that may pass.
pub(crate) async fn provide(
    machine: &Machine,
    profile: &Profile,
    tell: impl Fn(ToolReport),
) -> bool {
    let mut again = false;
    let bring = profile.brings_tools();
    for (tool, brought) in machine.tools() {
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
        let state = machine.provide(tool, bring, starts).await;
        if let Some(text) = state.told(tool, brought) {
            eprintln!("{text}");
        }
        match state {
            State::Here {
                size, new: true, ..
            } => tell(ToolReport {
                brought: true,
                size,
                ..on_its_way
            }),
            State::Failed(error) => {
                again |= error.reason.may_pass();
                tell(ToolReport {
                    failed: Some(error.for_peers()),
                    ..line
                });
            }
            State::Here { .. } | State::Missing => {}
        }
    }
    again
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
    use crate::llm::policy::tools::{NODE, POWERSHELL, Tool};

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
        keep(&machine, &worker.profile, waits, tell).await;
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
        keep(&machine, &worker.profile, waits, tell).await;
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
