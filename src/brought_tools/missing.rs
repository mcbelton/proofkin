//! Brings the tools a Windows machine has none of that will do (#4895), of those the table says
//! Proofkin brings ([`TOOLS`]): at `proofkin setup` ([`crate::setup::bring_tools`]) and at a
//! worker's start ([`crate::workers::tools`]). After an upgrade that is the version the new
//! release names. Nothing is brought on Linux and macOS.

use std::path::Path;

use super::{BringError, Downloads, Older, Reason, bring_with, remove_older};
use crate::housekeeping::size_text;
use crate::llm::policy::tools::{Brought, FoundTool, Search, TOOLS, Tool};
use crate::resources::folder_size;

/// What became of a tool ([`Machine::provide`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Here {
        found: FoundTool,
        /// The disk space of a copy Proofkin brought, in bytes.
        size: Option<u64>,
        /// Whether it was brought just now.
        new: bool,
    },
    /// The machine has none that will do, and none was asked for or is made for it.
    Missing,
    Failed(BringError),
}

impl State {
    /// What the machine's owner is told of `tool`, whose copy is `brought`: nothing when it was
    /// there already.
    pub fn told(&self, tool: &Tool, brought: &Brought) -> Option<String> {
        Some(match self {
            Self::Here {
                found,
                size: Some(size),
                new: true,
            } => format!(
                "brought {} ({}): {} in {}",
                tool.name,
                brought.version,
                size_text(*size),
                found.folder.display()
            ),
            Self::Here { .. } => return None,
            Self::Missing => format!("{} is missing. What helps: {}", tool.name, tool.help),
            Self::Failed(error) => format!("{error}. Or do it yourself: {}", tool.help),
        })
    }
}

/// A machine, and the tools it needs.
pub struct Machine {
    table: Vec<&'static Tool>,
    search: Search<'static>,
    downloads: Downloads,
}

impl Machine {
    pub fn here() -> Self {
        Self {
            table: TOOLS.to_vec(),
            search: Search::here(),
            downloads: Downloads::default(),
        }
    }

    /// The tools Proofkin brings to this machine if it lacks them, each with the copy.
    pub fn tools(&self) -> impl Iterator<Item = (&'static Tool, &'static Brought)> {
        self.table
            .iter()
            .filter(|_| self.search.windows)
            .filter_map(|tool| Some((*tool, tool.brought.as_ref()?)))
    }

    /// `tool` for this machine: its own, or the copy that is there, or else, if it may `bring`
    /// one, a copy downloaded now, after calling `starts`. It brings the version this release
    /// names also where a copy of another serves until then.
    pub async fn provide(&self, tool: &'static Tool, bring: bool, starts: impl FnOnce()) -> State {
        let other = |found: &_| tool.brought.is_some_and(|brought| brought.is_other(found));
        let lacks = |state: &State| match state {
            State::Here { found, .. } => other(found),
            _ => true,
        };
        // One of the machine's that hangs in the sandbox stays the last resort.
        let hangs = |state: &State| match state {
            State::Here { found, .. } => tool.needs_copy(found, &self.search),
            _ => false,
        };
        let state = self.look(tool, false).await;
        if !(lacks(&state) || hangs(&state)) || !bring {
            return state;
        }
        let Some((brought, tools)) = tool.brought.as_ref().zip(self.search.tools.as_deref()) else {
            return state;
        };
        let Some(archive) = brought.archive(std::env::consts::ARCH) else {
            return state;
        };
        starts();
        let copy = super::Tool {
            name: brought.name,
            version: brought.version,
            url: archive.url,
            archive: archive.name,
            sha256: archive.sha256,
            folder: archive.root,
        };
        let held = match bring_with(copy, tools, self.downloads).await {
            Ok(held) => held,
            Err(error) => return State::Failed(error),
        };
        match self.look(tool, true).await {
            state if lacks(&state) => {
                State::Failed(without_program(brought, held.dir()).about(&copy))
            }
            state => state,
        }
    }

    /// `tool` as it is there now.
    async fn look(&self, tool: &'static Tool, new: bool) -> State {
        let search = self.search.clone();
        // It asks programs their version, and goes through a copy's thousands of files.
        let looked = tokio::task::spawn_blocking(move || {
            let found = tool.search(&search)?;
            let size = found.brought.then(|| folder_size(&found.folder));
            Some(State::Here { found, size, new })
        });
        looked.await.ok().flatten().unwrap_or(State::Missing)
    }

    /// Removes the older copies of each tool this machine has now, once nothing uses them, and
    /// says for each tool what became of them. They stay while one of them is the copy in use,
    /// as the version this release names isn't there. It blocks.
    pub fn remove_older(&self) -> Vec<(&'static Tool, Older)> {
        let Some(tools) = self.search.tools.as_deref() else {
            return Vec::new();
        };
        self.tools()
            .filter(|(tool, brought)| {
                let found = tool.search(&self.search);
                found.is_some_and(|found| !brought.is_other(&found))
            })
            .filter_map(|(tool, brought)| {
                let older = remove_older(brought.name, brought.version, tools).ok()?;
                Some((tool, older))
            })
            .collect()
    }
}

fn without_program(brought: &Brought, folder: &Path) -> BringError {
    let (program, shown) = (brought.program, folder.display());
    let why = match folder.join(program).is_file() {
        true => format!("{shown} can't be used, as with a credential store in it"),
        false => format!("{program} isn't in {shown}: a security program may have removed it"),
    };
    let text = format!("{why}. Remove that folder, then try again");
    BringError::new(Reason::NoProgram, text)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::brought_tools::tests::{Server, leak, ok, tar_file, tar_gz, zip_of};
    use crate::evidence::sha256_hex;
    use crate::llm::policy::tools::tests::{FakeMachine, brought_from};
    use crate::llm::policy::tools::{NODE, POWERSHELL, PYTHON};

    /// A machine of a test, with the server its made-up archives of PowerShell 7 and Node.js
    /// come from.
    pub(crate) struct Fixture {
        pub(crate) fake: FakeMachine,
        pub(crate) server: Server,
        table: Vec<&'static Tool>,
        /// Node.js's archive.
        nodes: Vec<u8>,
    }

    impl Fixture {
        /// `node`: whether the server has Node.js's archive.
        pub(crate) async fn new(node: bool) -> Self {
            let pwsh = zip_of(&[("pwsh.exe", "seven"), ("LICENSE.txt", "MIT")]);
            let root = "node-made-up";
            let nodes = zip_of(&[("node-made-up/node.exe", "node")]);
            let mut answers = vec![("/pwsh.zip", ok(&pwsh))];
            if node {
                answers.push(("/node.zip", ok(&nodes)));
            }
            let server = Server::start(answers).await;
            let from = |tool, path, archive: &[u8], root| {
                let (url, sha256) = (leak(server.url(path)), leak(sha256_hex(archive)));
                brought_from(tool, url, sha256, root)
            };
            let table = vec![
                from(&POWERSHELL, "/pwsh.zip", &pwsh, None),
                from(&NODE, "/node.zip", &nodes, Some(root)),
            ];
            Self {
                fake: FakeMachine::new(),
                server,
                table,
                nodes,
            }
        }

        /// One that needs only Python, whose archive the server gives if it `serves` it.
        pub(crate) async fn python(serves: bool) -> Self {
            let python = tar_gz(&[
                tar_file("python/python.exe", "python"),
                tar_file("other/LICENSE.txt", "PSF"),
            ]);
            let answers = if serves {
                vec![("/python.tar.gz", ok(&python))]
            } else {
                Vec::new()
            };
            let server = Server::start(answers).await;
            let (url, sha256) = (
                leak(server.url("/python.tar.gz")),
                leak(sha256_hex(&python)),
            );
            Self {
                fake: FakeMachine::new(),
                server,
                table: vec![brought_from(&PYTHON, url, sha256, Some("python"))],
                nodes: Vec::new(),
            }
        }

        /// Has the server give Node.js's archive from now on.
        pub(crate) fn serve_node(&self) {
            self.server.answer("/node.zip", ok(&self.nodes));
        }

        /// As a process that starts now sees it.
        pub(crate) fn machine(&self, windows: bool) -> Machine {
            Machine {
                table: self.table.clone(),
                search: self.fake.search(windows),
                downloads: self.server.downloads(),
            }
        }

        async fn provide(&self, windows: bool, bring: bool) -> Vec<(&'static str, State)> {
            let machine = self.machine(windows);
            let mut states = Vec::new();
            for (tool, _) in machine.tools() {
                states.push((tool.name, machine.provide(tool, bring, || {}).await));
            }
            states
        }
    }

    /// What `state` says is there: whether Proofkin's copy, its size, and whether it is new.
    fn here(state: &State) -> (bool, Option<u64>, bool) {
        match state {
            State::Here { found, size, new } => (found.brought, *size, *new),
            other => panic!("not there: {other:?}"),
        }
    }

    #[tokio::test]
    async fn the_machines_own_tools_are_used_without_a_download() {
        let mut fixture = Fixture::new(true).await;
        let fake = &mut fixture.fake;
        fake.install("Program Files/PowerShell/7", "pwsh.exe", "PowerShell 7.4.0");
        fake.node_on_path("nodejs", "v18.0.0");
        let states = fixture.provide(true, true).await;
        assert_eq!(states.len(), 2);
        for (name, state) in &states {
            assert_eq!(here(state), (false, None, false), "{name}");
        }
        assert_eq!(fixture.server.asked(), 0);
    }

    #[tokio::test]
    async fn node_is_brought_only_when_the_machine_has_none() {
        for (own, brought) in [
            (Some("v18.0.0"), false),
            (Some("v16.20.2"), false),
            (None, true),
        ] {
            let mut fixture = Fixture::new(true).await;
            if let Some(own) = own {
                fixture.fake.node_on_path("nodejs", own);
            }
            let states = fixture.provide(true, true).await;
            // PowerShell 7 comes either way.
            assert_eq!(here(&states[0].1), (true, Some(8), true), "{own:?}");
            let size = brought.then_some(4);
            assert_eq!(here(&states[1].1), (brought, size, brought), "{own:?}");
            assert_eq!(fixture.server.asked(), 1 + usize::from(brought), "{own:?}");
        }
    }

    /// Issue #4894: Proofkin's Python comes only where none for all users will do, and it is
    /// never one of a user's folders.
    #[tokio::test]
    async fn python_is_brought_only_when_none_for_all_users_will_do() {
        for (own, brought) in [
            (Some(("Program Files/Python311", "Python 3.11.0")), false),
            (Some(("Program Files/Python310", "Python 3.10.11")), true),
            (Some(("Users/ann/Python313", "Python 3.13.1")), true),
            (None, true),
        ] {
            let mut fixture = Fixture::python(true).await;
            if let Some((at, says)) = own {
                let folder = fixture.fake.install(at, "python.exe", says);
                fixture.fake.path.push(folder);
            }
            let states = fixture.provide(true, true).await;
            let size = brought.then_some(6);
            assert_eq!(here(&states[0].1), (brought, size, brought), "{own:?}");
            assert_eq!(fixture.server.asked(), usize::from(brought), "{own:?}");
        }
        let fixture = Fixture::python(false).await;
        let states = fixture.provide(true, true).await;
        let State::Failed(error) = &states[0].1 else {
            panic!("{:?}", states[0]);
        };
        assert_eq!(error.reason, Reason::Refused);
        assert!(PYTHON.search(&fixture.fake.search(true)).is_none());
        assert_eq!(fixture.provide(false, true).await, []);
    }

    /// The copy an earlier release brought is used until the version this one names is there,
    /// and isn't removed before.
    #[tokio::test]
    async fn an_older_copy_serves_until_the_named_version_is_brought() {
        let fixture = Fixture::new(true).await;
        let older = fixture.fake.bring_version(&POWERSHELL, "7.5.0");
        let machine = fixture.machine(true);
        let removed = || -> Vec<String> {
            let tools = machine.remove_older().into_iter();
            tools.flat_map(|(_, older)| older.removed).collect()
        };
        let off = machine.provide(&POWERSHELL, false, || {}).await;
        assert!(matches!(&off, State::Here { found, .. } if found.version == [7, 5, 0]));
        assert!(removed().is_empty());
        assert!(older.join("pwsh.exe").is_file());

        let (tool, _) = machine.tools().next().unwrap();
        let named = machine.provide(tool, true, || {}).await;
        assert!(
            matches!(&named, State::Here { found, new: true, .. } if found.version == [7, 7, 1])
        );
        assert_eq!(removed(), ["7.5.0"]);
    }

    #[tokio::test]
    async fn nothing_is_brought_when_turned_off_nor_on_linux_and_macos() {
        let fixture = Fixture::new(true).await;
        let off = fixture.provide(true, false).await;
        let missing = [
            ("PowerShell 7", State::Missing),
            ("Node.js", State::Missing),
        ];
        assert_eq!(off, missing);
        assert_eq!(fixture.provide(false, true).await, []);
        assert_eq!(fixture.server.asked(), 0);
    }

    #[tokio::test]
    async fn a_copy_whose_program_is_gone_is_a_failure_that_says_so() {
        let fixture = Fixture::new(true).await;
        let folder = fixture.fake.bring(&POWERSHELL);
        std::fs::remove_file(folder.join("pwsh.exe")).unwrap();
        let states = fixture.provide(true, true).await;
        let State::Failed(error) = &states[0].1 else {
            panic!("{:?}", states[0]);
        };
        assert_eq!(error.reason, Reason::NoProgram);
        let shown = folder.display().to_string();
        assert!(error.to_string().contains(&shown), "{error}");
        assert!(!error.for_peers().contains(&shown), "{error:?}");
    }
}
