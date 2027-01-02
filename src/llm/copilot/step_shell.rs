//! The shell a model step gets, without a model ([`StepShell`]): a session of the Copilot CLI
//! with a step's sandbox, environment and permission checks, in which Proofkin runs commands of
//! its own ([`crate::tool_check`]). It is signed in as nobody and asks no model anything.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use copilot_sdk::Client;
use copilot_sdk::rpc::{ToolResult, ToolsExecuteRequest};
use copilot_sdk::session::Session;
use serde_json::{Value, json};

use super::cli::shell_env_granted;
use super::{
    AccessPolicy, SandboxSupport, client_options, command_output, denied_paths, exit_code,
    granted_folders, said_shell, sandbox_granting, saving_outputs_in, session_options, shell_temp,
    start_client, task_workspace,
};
use crate::brought_tools::InUse;
use crate::llm::policy::tools::FoundTool;
use crate::llm::policy::{BuildTools, RustToolchain, home_secret_paths};
use crate::llm::{Access, LlmTask, Provider};

/// How long a command may take. The CLI waits at least 30 seconds for one.
pub(crate) const RUN_LIMIT: Duration = Duration::from_secs(60);
/// How long the CLI and its session may take to start.
const START_LIMIT: Duration = Duration::from_secs(120);
/// How long the CLI may take to stop a command or itself.
const STOP_LIMIT: Duration = Duration::from_secs(10);

/// The CLI's tools that run a command and that stop one.
const SHELL: (&str, &str) = if cfg!(windows) {
    ("powershell", "stop_powershell")
} else {
    ("bash", "stop_bash")
};

/// PowerShell looks for a command it doesn't find in every module there is, which takes half a
/// minute in the sandbox. This has it say at once that there is none.
const BEFORE_COMMAND: &str = if cfg!(windows) {
    "$PSModuleAutoLoadingPreference = 'None'; "
} else {
    ""
};

/// A shell as a step's model gets it. Its CLI ends, and its folder goes, once it is dropped.
pub(crate) struct StepShell {
    session: Session,
    client: Client,
    limit: Duration,
    /// The Python its sandbox may run, whose folder its `PATH` has before any other's.
    python: Option<FoundTool>,
    /// Last but for the copies it uses, so that it goes when nothing runs in it anymore.
    _scratch: Scratch,
    /// Keeps the copies Proofkin brought from being removed while it uses them.
    _held: Vec<InUse>,
}

/// How a command went.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Answer {
    /// What it printed, or why it wasn't run.
    pub said: String,
    pub code: Option<i64>,
    /// Whether the CLI says that it ran in the sandbox.
    pub sandboxed: bool,
    /// It didn't end within the limit, and was stopped.
    pub hung: bool,
}

/// Why there is no [`StepShell`] on a host without a sandbox.
#[derive(Debug)]
pub(crate) struct NoSandbox(pub(crate) String);

impl std::fmt::Display for NoSandbox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "no OS sandbox on this host: {}", self.0)
    }
}

impl std::error::Error for NoSandbox {}

impl StepShell {
    /// Starts one, with the newest Python that no check found not to start: this one may be to find
    /// out. The error is [`NoSandbox`] where the host has no sandbox: a step gets no
    /// shell there.
    pub(crate) async fn open() -> Result<Self> {
        let started = crate::awake::timeout(START_LIMIT, async {
            let scratch = Scratch::new()?;
            let (tools, held) = BuildTools::held(BuildTools::to_check).await?;
            let start = |env: Vec<_>| async move {
                let started = start_client(|program| client_options(program, &env, None)).await?;
                Ok(started.client)
            };
            let shell = Self::with_cli(scratch, &tools, granted_folders, start).await?;
            Ok(Self {
                _held: held,
                ..shell
            })
        });
        started.await.with_context(|| {
            let limit = START_LIMIT.as_secs();
            format!("the Copilot CLI didn't start a shell in {limit} seconds")
        })?
    }

    /// One of the CLI that `start` starts with the environment it is given. What may be `granted`
    /// of `tools` is looked up once, before: it can change while the CLI starts. A credential store
    /// that comes meanwhile still takes its folder out.
    async fn with_cli<S: Future<Output = Result<Client>>>(
        scratch: Scratch,
        tools: &BuildTools,
        granted: impl Fn(&BuildTools) -> Vec<PathBuf>,
        start: impl FnOnce(Vec<(String, OsString)>) -> S,
    ) -> Result<Self> {
        let granted = granted(tools);
        let (rust, path) = (RustToolchain::from_env(), std::env::var_os("PATH"));
        let mut env = vec![("COPILOT_HOME".to_owned(), scratch.home().into_os_string())];
        env.extend(shell_env_granted(tools, &rust, path, &granted).await?);
        let client = start(env).await?;
        let granted = tools.without_credentials(granted);
        Self::on(client, scratch, tools, &granted).await
    }

    /// One of `client`, whose CLI started with `tools`, and with those among `granted` on its
    /// `PATH`: what its sandbox may read and run too.
    async fn on(
        client: Client,
        scratch: Scratch,
        tools: &BuildTools,
        granted: &[PathBuf],
    ) -> Result<Self> {
        match Self::session(&client, &scratch.work(), tools, granted).await {
            Ok(session) => Ok(Self {
                session,
                client,
                limit: RUN_LIMIT,
                python: tools.granted_python(granted).cloned(),
                _scratch: scratch,
                _held: Vec::new(),
            }),
            Err(error) => {
                let _ = crate::awake::timeout(STOP_LIMIT, client.stop()).await;
                Err(error)
            }
        }
    }

    /// A session as a step's at full access has in the folder `work`.
    async fn session(
        client: &Client,
        work: &Path,
        tools: &BuildTools,
        granted: &[PathBuf],
    ) -> Result<Session> {
        let support = SandboxSupport::of(client).await;
        if let SandboxSupport::Unsupported(reason) = &support {
            return Err(NoSandbox(reason.to_string()).into());
        }
        let (access, rust) = (Access::Full, RustToolchain::from_env());
        let none = BuildTools::default();
        let workspace = task_workspace(work, access, home_secret_paths(), &rust, &none)?;
        let policy = Arc::new(AccessPolicy {
            question_only: false,
            access,
            workspace: workspace.with_program(tools.python_program(granted).as_deref()),
            mcp: Default::default(),
            temp: shell_temp(access, false, work),
            cuts_outputs: true,
            closed: Default::default(),
        });
        let task = LlmTask::new(Provider::Copilot, "");
        let denied = (support.denied_paths()).then(|| denied_paths(home_secret_paths(), &rust));
        // It has no folder for long outputs.
        let sandbox = |_: Option<&Path>| sandbox_granting(granted.to_vec(), denied.clone());
        let options = session_options(&task, work, &policy, &[], &sandbox, None, None);
        let session = client
            .create_session(saving_outputs_in(options, None))
            .await
            .context("creating a Copilot session")?;
        // A session has its tools only from its first turn on, or once asked for them.
        let tools = session.rpc();
        tools
            .tools()
            .initialize_and_validate()
            .await
            .context("getting the Copilot session's tools")?;
        Ok(session)
    }

    /// The Python it was granted, if any: no other one answers for what it has.
    pub(crate) fn python(&self) -> Option<&FoundTool> {
        self.python.as_ref()
    }

    /// Runs `command`, and stops it when it takes longer than the limit.
    pub(crate) async fn run(&self, command: &str) -> Answer {
        let arguments = json!({
            "command": format!("{BEFORE_COMMAND}{command}"),
            "description": "Ask a tool for its version",
            "mode": "sync",
            "initial_wait": self.limit.as_secs(),
        });
        // Longer than the limit, for the CLI to say itself that the command runs on.
        let answered = self.execute(SHELL.0, arguments, self.limit * 5 / 4).await;
        let result = match answered {
            None => {
                return Answer {
                    hung: true,
                    ..Answer::default()
                };
            }
            Some(Err(error)) => {
                return Answer {
                    said: format!("{error:#}"),
                    ..Answer::default()
                };
            }
            Some(Ok(result)) => result,
        };
        let ToolResult::ToolResultExpanded(result) = result else {
            // It doesn't say whether it ran in the sandbox.
            return Answer::default();
        };
        let properties = result.tool_telemetry.unwrap_or_default()["properties"].take();
        let says = |name: &str| properties[name] == "true" || properties[name] == true;
        let text = &result.text_result_for_llm;
        let last = text.trim_end().lines().next_back().unwrap_or_default();
        let hung = says("is_timeout") || last.contains("is still running");
        if hung && let Some(shell) = said_shell(last) {
            let stop = json!({ "shellId": shell });
            let _ = self.execute(SHELL.1, stop, STOP_LIMIT).await;
        }
        Answer {
            said: command_output(text).to_owned(),
            code: exit_code(last),
            sandboxed: says("sandboxApplied"),
            hung,
        }
    }

    /// What the CLI's tool `name` answers. None: nothing within `limit`.
    async fn execute(
        &self,
        name: &str,
        arguments: Value,
        limit: Duration,
    ) -> Option<Result<ToolResult, copilot_sdk::Error>> {
        let rpc = self.session.rpc();
        let tools = rpc.tools();
        let request = ToolsExecuteRequest {
            arguments,
            name: name.to_owned(),
            tool_call_id: None,
        };
        crate::awake::timeout(limit, tools.execute(request)).await
    }

    /// Stops its CLI, with all that still runs in it.
    pub(crate) async fn close(self) {
        let _ = crate::awake::timeout(STOP_LIMIT, self.client.stop()).await;
    }
}

/// The folder of one [`StepShell`]: its CLI's home and its workspace.
struct Scratch(PathBuf);

impl Scratch {
    /// A new folder of this user's own: never one that is there already, whose settings the CLI
    /// would follow.
    fn new() -> Result<Self> {
        let own = std::fs::DirBuilder::new();
        #[cfg(unix)]
        let own = {
            let mut own = own;
            std::os::unix::fs::DirBuilderExt::mode(&mut own, 0o700);
            own
        };
        let (temp, pid) = (std::env::temp_dir(), std::process::id());
        for n in 0..100 {
            let folder = temp.join(format!("proofkin-tool-check-{pid}-{n}"));
            match own.create(&folder) {
                Ok(()) => {
                    let scratch = Self(folder);
                    for folder in [scratch.home(), scratch.work()] {
                        own.create(&folder)
                            .with_context(|| format!("creating {}", folder.display()))?;
                    }
                    return Ok(scratch);
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => {
                    return Err(error).with_context(|| format!("creating {}", folder.display()));
                }
            }
        }
        bail!(
            "{} has too many old proofkin-tool-check folders",
            temp.display()
        )
    }

    fn home(&self) -> PathBuf {
        self.0.join("home")
    }

    fn work(&self) -> PathBuf {
        self.0.join("work")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::super::fake_cli::{read_frame, write_frame};
    use super::super::sandbox_config;
    use super::*;

    /// The requests a fake CLI got, in order.
    type Asked = Arc<Mutex<Vec<Value>>>;

    /// A client of a fake CLI on a host with or without a sandbox, which answers each tool call
    /// as `runs` says from the call's arguments. None: never.
    fn fake_cli(sandbox: bool, runs: fn(&Value) -> Option<Value>) -> (Client, Asked) {
        let (client_write, mut cli_read) = tokio::io::duplex(1 << 16);
        let (mut cli_write, client_read) = tokio::io::duplex(1 << 16);
        let mode = copilot_sdk::ClientMode::CodingAgent;
        let here = std::env::temp_dir();
        let client = Client::from_streams(mode, client_read, client_write, here).unwrap();
        let asked = Asked::default();
        let log = asked.clone();
        tokio::spawn(async move {
            while let Some(frame) = read_frame(&mut cli_read).await {
                let (Some(id), Some(method)) = (frame.get("id"), frame["method"].as_str()) else {
                    continue;
                };
                log.lock().unwrap().push(frame.clone());
                let params = &frame["params"];
                let result = match method {
                    "sandbox.getHostSupport" => Some(json!({
                        "supported": sandbox, "reason": "no bwrap", "platform": "test",
                        "capabilities": [{"name": "denied_paths", "supported": true}],
                    })),
                    "session.create" => Some(json!({
                        "sessionId": params["sessionId"],
                        "workspacePath": params["workingDirectory"],
                    })),
                    "session.tools.execute" => runs(&params["arguments"]),
                    _ => Some(json!({})),
                };
                if let Some(result) = result {
                    let response = json!({"jsonrpc": "2.0", "id": id, "result": result});
                    write_frame(&mut cli_write, &response).await;
                }
            }
        });
        (client, asked)
    }

    fn requests(asked: &Asked, method: &str) -> Vec<Value> {
        let asked = asked.lock().unwrap();
        let of_method = asked.iter().filter(|frame| frame["method"] == method);
        of_method.map(|frame| frame["params"].clone()).collect()
    }

    fn result(said: &str, properties: Value) -> Option<Value> {
        Some(json!({
            "textResultForLlm": said, "resultType": "success",
            "toolTelemetry": {"properties": properties},
        }))
    }

    #[tokio::test]
    async fn a_command_runs_in_a_session_with_a_full_access_steps_sandbox_and_tools() {
        let (client, asked) = fake_cli(true, |_| {
            let said = "v24.18.0\n<shellId: 0 completed with exit code 0>";
            result(said, json!({"sandboxApplied": "true"}))
        });
        let scratch = Scratch::new().unwrap();
        let (folder, work) = (scratch.0.clone(), scratch.work());
        let tools = BuildTools::from_env();
        let granted = granted_folders(&tools);
        let shell = StepShell::on(client, scratch, &tools, &granted);
        let shell = shell.await.unwrap();
        let answer = shell.run("node --version").await;
        assert_eq!(
            answer,
            Answer {
                said: "v24.18.0".to_owned(),
                code: Some(0),
                sandboxed: true,
                hung: false,
            }
        );

        let created = requests(&asked, "session.create").remove(0);
        let sandbox = serde_json::to_value(sandbox_config(true, None, &tools)).unwrap();
        assert_eq!(created["permissions"]["sandbox"], sandbox);
        assert_eq!(created["workingDirectory"], json!(work));
        let run = requests(&asked, "session.tools.execute").remove(0);
        assert_eq!(run["name"], SHELL.0);
        assert_eq!(run["arguments"]["initial_wait"], 60);
        let command = run["arguments"]["command"].as_str().unwrap();
        assert!(command.ends_with("node --version"), "{command}");
        assert!(requests(&asked, "session.sendAndWait").is_empty());

        assert!(work.is_dir());
        shell.close().await;
        assert!(!folder.exists(), "its folder goes with it");
    }

    /// Issue #4894: what a check finds is said of this one.
    #[tokio::test]
    async fn a_shell_names_the_python_its_sandbox_was_granted_and_none_it_wasnt() {
        use crate::llm::policy::tools::tests::FakeMachine;
        let machine = FakeMachine::new();
        let granted = machine.install("Program Files/Python313", "python.exe", "");
        // A user without credentials yet has none that is denied.
        let secret = home_secret_paths().into_iter().next();
        let secret = secret.map(|secret| (secret, false));
        for (folder, is_granted) in [(granted, true)].into_iter().chain(secret) {
            let python = FoundTool {
                folder,
                version: [3, 13, 1],
                brought: false,
            };
            let tools = BuildTools {
                python: Some(python.clone()),
                ..BuildTools::default()
            };
            let (client, _) = fake_cli(true, |_| None);
            let scratch = Scratch::new().unwrap();
            let granted = granted_folders(&tools);
            let shell = StepShell::on(client, scratch, &tools, &granted);
            let shell = shell.await.unwrap();
            assert_eq!(shell.python(), is_granted.then_some(&python));
        }
    }

    /// Issue #4894: what may be granted can change while the CLI starts, as when a credential
    /// store in a folder goes. Its `PATH` stays as it was.
    #[tokio::test]
    async fn a_shells_path_sandbox_and_python_go_by_what_was_granted_as_its_cli_started() {
        use crate::llm::policy::tools::tests::FakeMachine;
        let machine = FakeMachine::new();
        let folder = machine.install("Program Files/Python313", "python.exe", "");
        let python = FoundTool {
            folder: folder.clone(),
            version: [3, 13, 1],
            brought: false,
        };
        let tools = BuildTools {
            python: Some(python.clone()),
            ..BuildTools::default()
        };
        for is_granted in [true, false] {
            let now = std::cell::Cell::new(is_granted);
            let granted = |tools: &BuildTools| {
                let mut granted = granted_folders(tools);
                assert!(granted.contains(&folder));
                granted.retain(|path| now.get() || *path != folder);
                granted
            };
            let (client, asked) = fake_cli(true, |_| None);
            let mut started_with = Vec::new();
            let start = |env| {
                started_with = env;
                now.set(!is_granted);
                async { Ok(client) }
            };
            let shell = StepShell::with_cli(Scratch::new().unwrap(), &tools, granted, start);
            let shell = shell.await.unwrap();
            assert_ne!(now.get(), is_granted, "it changed as the CLI started");

            let on_path = started_with.into_iter().any(|(name, value)| {
                name == "PATH" && std::env::split_paths(&value).any(|path| path == folder)
            });
            assert_eq!(on_path, is_granted);
            assert_eq!(shell.python(), is_granted.then_some(&python));
            let created = requests(&asked, "session.create").remove(0);
            let sandbox = &created["permissions"]["sandbox"]["userPolicy"]["filesystem"];
            let reads = sandbox["readonlyPaths"].as_array();
            let reads = reads.is_some_and(|reads| reads.contains(&json!(folder)));
            assert_eq!(reads, is_granted);
        }
    }

    /// Issue #4894: the sandbox would read the store with the rest of the folder.
    #[tokio::test]
    async fn a_python_isnt_granted_when_a_credential_store_came_as_its_cli_started() {
        use crate::llm::policy::tools::tests::FakeMachine;
        let machine = FakeMachine::new();
        let folder = machine.install("Program Files/Python313", "python.exe", "");
        let python = FoundTool {
            folder: folder.clone(),
            version: [3, 13, 1],
            brought: false,
        };
        let tools = BuildTools {
            python: Some(python),
            ..BuildTools::default()
        };
        let (client, asked) = fake_cli(true, |_| None);
        let granted = |tools: &BuildTools| {
            let granted = granted_folders(tools);
            assert!(granted.contains(&folder));
            granted
        };
        let start = |_| {
            std::fs::create_dir(folder.join(".aws")).unwrap();
            async { Ok(client) }
        };
        let shell = StepShell::with_cli(Scratch::new().unwrap(), &tools, granted, start);
        assert_eq!(shell.await.unwrap().python(), None);
        let created = requests(&asked, "session.create").remove(0);
        let sandbox = &created["permissions"]["sandbox"]["userPolicy"]["filesystem"];
        let reads = sandbox["readonlyPaths"].as_array();
        assert!(!reads.is_some_and(|reads| reads.contains(&json!(folder))));
    }

    #[tokio::test]
    async fn only_a_run_the_cli_says_was_sandboxed_counts_as_one_and_no_sandbox_is_an_error() {
        let (client, asked) = fake_cli(true, |arguments| {
            let command = arguments["command"].as_str().unwrap();
            if command.ends_with("beside") {
                result("v24.18.0", json!({"sandboxApplied": "false"}))
            } else if command.ends_with("silent about it") {
                result("v24.18.0", json!({}))
            } else {
                Some(json!("v24.18.0"))
            }
        });
        let tools = BuildTools::default();
        let shell = StepShell::on(client, Scratch::new().unwrap(), &tools, &[])
            .await
            .unwrap();
        for command in ["beside", "silent about it", "only text"] {
            assert!(!shell.run(command).await.sandboxed, "{command}");
        }
        assert_eq!(requests(&asked, "session.tools.execute").len(), 3);

        let (client, asked) = fake_cli(false, |_| None);
        let opened = StepShell::on(client, Scratch::new().unwrap(), &tools, &[]).await;
        let error = opened.err().expect("no shell without a sandbox");
        assert!(error.is::<NoSandbox>(), "{error:#}");
        assert!(error.to_string().contains("no bwrap"), "{error:#}");
        assert!(requests(&asked, "session.create").is_empty());
    }

    #[tokio::test]
    async fn a_command_that_hangs_is_stopped_after_the_limit() {
        let (client, asked) = fake_cli(true, |arguments| {
            let command = arguments["command"].as_str().unwrap_or_default();
            if command.ends_with("never answers") {
                return None;
            }
            let said = "<command with shellId: 6 is still running after 60 seconds.>";
            result(said, json!({"sandboxApplied": "true"}))
        });
        let tools = BuildTools::default();
        let mut shell = StepShell::on(client, Scratch::new().unwrap(), &tools, &[])
            .await
            .unwrap();
        assert!(shell.run("runs on").await.hung);
        let calls = requests(&asked, "session.tools.execute");
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1]["name"], SHELL.1);
        assert_eq!(calls[1]["arguments"], json!({"shellId": "6"}));

        shell.limit = Duration::from_millis(100);
        assert!(shell.run("never answers").await.hung);
    }
}
