mod cli;
#[cfg(test)]
pub(crate) mod fake_cli;
mod outputs;
mod permissions;
pub(super) mod renewal;
pub(crate) mod step_shell;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use copilot_sdk::Client;
use copilot_sdk::handler::PermissionHandler;
use copilot_sdk::hooks::SessionHooks;
use copilot_sdk::rpc::SandboxConfig;
use copilot_sdk::session::Session;
use copilot_sdk::session_events::UsageGetMetricsResult;
use copilot_sdk::subscription::RecvErrorKind;
use copilot_sdk::types::{
    Attachment, CreateSessionOptions, LargeToolOutputConfig, MessageOptions, SystemMessageConfig,
};
use serde_json::{Value, json};
use tokio::time::Instant;

use super::activity::{CallTimeout, ModelSilent, PROBE_LIMIT};
use super::images::{ImageFile, ImageFiles};
use super::policy::tools::{NO_POWERSHELL, POWERSHELL};
use super::policy::{
    BuildTools, PRIVATE_OUTPUTS, RustToolchain, SAVED_OUTPUT, Workspace, home_secret_paths,
    patch_paths, sandbox_notice_note, temp_folder,
};
use super::sandbox_notice::recognize;
use super::{Access, ActivityReporter, LlmTask, Provider, Ran, Usage};
use crate::brought_tools::InUse;
use crate::mcp::McpServer;
use crate::profile::{CopilotCredentials, DEFAULT_GITHUB_HOST, Profile, github_login};
use crate::protocol::{ActivityCheck, ActivityCheckStatus};

pub(crate) use cli::UPDATE_CLI;
pub use cli::{CliCheck, check_cli, find_copilot_cli};
use cli::{
    client_options, first_powershell, servers_env, shell_env_granted, start_client, with_env,
};
use outputs::{PrivateOutputs, SHOWN, cut_to, shared_folders, was_cut};
use permissions::{
    AccessPolicy, TaskHooks, mcp_servers, mcp_tool_allowlist, patch_text, session_server,
};
use renewal::{
    Failed, GO_ON, LeftOff, RESUME_RETRY, RESUME_TRIES, credentials_refused, lost_session,
    refuses_credentials, resume_options, was_asked,
};

/// The longest one Copilot model run may take, in awake time, not counting the time its
/// model waits for its own checks ([`CheckCalls`]). A task with attempts left goes on in
/// another attempt; a step's `timeout=` stops it sooner.
pub(crate) const TASK_TIMEOUT: Duration = Duration::from_secs(60 * 60);

/// The SDK's own limit on a run, which counts the time the machine sleeps: long enough that
/// [`TASK_TIMEOUT`], which doesn't, is what stops a run.
const SDK_WAIT: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Built-in Copilot CLI tools a session may use, per access level. Everything
/// else (web_fetch, sub-agents, skills, MCP servers such as GitHub's) is not
/// offered to the model at all. GPT models edit files with [`PATCH_TOOL`] rather than
/// `create` and `edit`, so it is offered wherever they are, with the same path checks.
const READ_TOOLS: &[&str] = &["view", "glob", "grep"];
const WRITE_TOOLS: &[&str] = &["create", "edit", PATCH_TOOL];
const SHELL_TOOLS: &[&str] = &[
    "powershell",
    "read_powershell",
    "write_powershell",
    "stop_powershell",
    "list_powershell",
    "bash",
    "read_bash",
    "write_bash",
    "stop_bash",
    "list_bash",
];

/// The CLI's file-edit tool for GPT models. Its patch may add, change, move and delete
/// files, and is refused whole before it runs if one of them is refused ([`patch_refusal`]).
const PATCH_TOOL: &str = "apply_patch";

pub(crate) fn available_tools(access: Access) -> Vec<&'static str> {
    let mut tools = READ_TOOLS.to_vec();
    if access >= Access::WorkspaceWrite {
        tools.extend(WRITE_TOOLS);
    }
    if access >= Access::Full {
        tools.extend(SHELL_TOOLS);
    }
    tools
}

/// The kind of built-in tool `tool`, for the run's timing (see [`super::timing`]).
pub(super) fn tool_kind(tool: &str) -> super::timing::ToolKind {
    use super::timing::ToolKind;
    if READ_TOOLS.contains(&tool) {
        ToolKind::Read
    } else if WRITE_TOOLS.contains(&tool) {
        ToolKind::Edit
    } else if SHELL_TOOLS.contains(&tool) {
        ToolKind::Shell
    } else {
        ToolKind::Other
    }
}

/// What a chat question's model is told instead of the CLI's own system message, which
/// describes tools a question doesn't have (so some models wrote tool calls as their answer)
/// and the responder's machine (its folders and session files).
const QUESTION_SYSTEM: &str = "You answer one question a person asked in a chat. You have no \
tools, files, workspace or memory here, so don't try to use any or write tool calls: answer \
directly, in plain text or Markdown, from what you know. If you can't answer without more \
information, say briefly what you would need.";

const WORKIQ_QUESTION_SYSTEM: &str = concat!(
    "You answer one question a person asked in a chat. ",
    "You may use the read-only Work IQ tools to look up Microsoft 365 data ",
    "if it helps answer the question. You have no other tools, files, workspace or memory here. ",
    "Look up only what the question needs. When it needs several Work IQ lookups that don't ",
    "depend on each other, such as mail, the calendar and separate chats, request them ",
    "together in one turn so they run at the same time. ",
    "Answer in plain text or Markdown, not with tool calls. ",
    "If you can't answer without more information, say briefly what you would need.",
);

const RECALL_QUESTION_SYSTEM: &str = concat!(
    "You answer one question a person asked in a chat. ",
    "You may use the read-only recall tool to read an earlier turn of this conversation whole, ",
    "by the number your context gives it, if it helps answer the question. ",
    "You have no other tools, files, workspace or memory here. ",
    "Answer in plain text or Markdown, not with tool calls. ",
    "If you can't answer without more information, say briefly what you would need.",
);

const WORKIQ_RECALL_QUESTION_SYSTEM: &str = concat!(
    "You answer one question a person asked in a chat. ",
    "You may use the read-only Work IQ tools to look up Microsoft 365 data, and the read-only ",
    "recall tool to read an earlier turn of this conversation whole, by the number your ",
    "context gives it, if they help answer the question. ",
    "You have no other tools, files, workspace or memory here. ",
    "Look up only what the question needs. When it needs several Work IQ lookups that don't ",
    "depend on each other, such as mail, the calendar and separate chats, request them ",
    "together in one turn so they run at the same time. ",
    "Answer in plain text or Markdown, not with tool calls. ",
    "If you can't answer without more information, say briefly what you would need.",
);

/// What a task's model is told when its shell commands get its temp folder ([`shell_temp`]).
/// It sees each command with the setup that gives it the folder in front, as if it had written
/// that setup itself, and so deleted the folder, sometimes while a build still used it (#1533).
/// The CLI tells it to keep files in its session's folder, which is in the profile and so refused
/// ([`super::policy::SESSION_REFUSAL`], #5151). SDK 2.0.7 has no setting for that alone: one turns
/// off infinite sessions, and compaction with them, and one replaces whole sections of the system
/// message. Whether either leaves the folder out is untested.
const TEMP_FOLDER_NOTE: &str = "Proofkin points `TMP` and `TEMP` at `.proofkin-tmp` in the \
workspace before each shell command and removes the folder when the run ends; they are set for \
you: don't set them. Don't delete the folder, and don't report it as your change. Your Copilot \
session folder, with its `plan.md` and `files`, can't be reached from your shell or file tools: \
keep your files in the workspace's `.proofkin-tmp` instead. Shell commands \
run without network access or your owner's \
sign-ins, so don't try `gh`, downloads or `Get-CimInstance` in them. `read_powershell` waits \
600 seconds at most.";

/// What it is told on Windows too, where its shell is a PowerShell 7 or it gets none (#4895): the
/// CLI calls it `powershell`, for which models write what Windows PowerShell 5.1 takes.
const POWERSHELL_NOTE: &str = "Your shell is PowerShell 7 (`pwsh`), not Windows PowerShell 5.1: \
`&&` and `||` work.";

/// What it is told too where no Python starts in its shell (#4894), once: it would look for one
/// that does, command after command. It names no Node.js, which may be missing too.
const NO_PYTHON_NOTE: &str = "Python can't run in your shell here; use PowerShell 7";

/// The instructions a task's model gets: its prompt, with [`TEMP_FOLDER_NOTE`] first when its
/// shell commands get the temp folder (`shell_gets_temp`), [`POWERSHELL_NOTE`] on `windows`, with
/// [`NO_PYTHON_NOTE`] unless its shell `runs_python`, and [`sandbox_notice_note`], as that shell
/// always runs in the sandbox, after the rule for external content, which always leads.
/// `run_check`: whether its session has that tool.
fn task_instructions(
    prompt: &str,
    shell_gets_temp: bool,
    windows: bool,
    runs_python: bool,
    run_check: bool,
) -> String {
    if !shell_gets_temp {
        return prompt.to_owned();
    }
    let shell = match (windows, runs_python) {
        (true, true) => format!("{TEMP_FOLDER_NOTE} {POWERSHELL_NOTE}"),
        (true, false) => format!("{TEMP_FOLDER_NOTE} {POWERSHELL_NOTE} {NO_PYTHON_NOTE}."),
        (false, _) => TEMP_FOLDER_NOTE.to_owned(),
    };
    let note = format!("{shell}\n\n{}", sandbox_notice_note(run_check));
    let rule = crate::boundary::DIRECTIVE;
    match prompt.strip_prefix(rule) {
        Some(task) => format!("{rule}{note}\n\n{task}"),
        None => format!("{note}\n\n{prompt}"),
    }
}

/// The message a task's session is sent: its `instructions`, with each of its `images`
/// attached as a file by its path, Copilot's own option for them (the CLI's `--attachment`).
fn task_message(instructions: String, images: &[ImageFile]) -> MessageOptions {
    let message = MessageOptions::new(instructions).with_wait_timeout(SDK_WAIT);
    if images.is_empty() {
        return message;
    }
    message.with_attachments(
        images
            .iter()
            .map(|file| Attachment::File {
                path: file.path.clone(),
                display_name: Some(file.image.name.clone()),
                line_range: None,
            })
            .collect(),
    )
}

/// A chat question gets its own instructions in place of the CLI's system message: which
/// read-only tools it has, Work IQ's (`workiq`) and the recall tool (`recall`, see
/// [`crate::chats::recall`]).
fn with_question_rules(
    options: CreateSessionOptions,
    question_only: bool,
    workiq: bool,
    recall: bool,
) -> CreateSessionOptions {
    if !question_only {
        return options;
    }
    options.with_system_message(
        SystemMessageConfig::new()
            .with_mode("replace")
            .with_content(match (workiq, recall) {
                (false, false) => QUESTION_SYSTEM,
                (true, false) => WORKIQ_QUESTION_SYSTEM,
                (false, true) => RECALL_QUESTION_SYSTEM,
                (true, true) => WORKIQ_RECALL_QUESTION_SYSTEM,
            }),
    )
}

/// Whether this host can run the Copilot CLI's OS sandbox for shell commands.
#[derive(Debug, Clone)]
enum SandboxSupport {
    Supported {
        /// The backend can enforce `deniedPaths` (Linux/macOS, and Windows with a
        /// recent Process Security Environment).
        denied_paths: bool,
    },
    Unsupported(String),
    /// The Copilot CLI is too old to report it.
    Unknown,
}

impl SandboxSupport {
    /// What the CLI of `client` says of this host.
    async fn of(client: &Client) -> Self {
        match client.rpc().sandbox().get_host_support().await {
            Ok(support) if support.supported => SandboxSupport::Supported {
                denied_paths: support
                    .capabilities
                    .iter()
                    .any(|c| c.name == "denied_paths" && c.supported),
            },
            Ok(support) => SandboxSupport::Unsupported(
                support
                    .reason
                    .unwrap_or_else(|| "no sandbox backend on this host".into()),
            ),
            Err(_) => SandboxSupport::Unknown,
        }
    }

    fn denied_paths(&self) -> bool {
        match self {
            SandboxSupport::Supported { denied_paths } => *denied_paths,
            // Older Windows backends refuse to run any command under a policy with
            // denied paths; Bubblewrap and Seatbelt always enforce them.
            _ => !cfg!(windows),
        }
    }

    /// Whether the CLI says that this host's sandbox denies paths, so that the check of a
    /// command's words may leave the network to it ([`Workspace::with_sandbox`], #4822).
    fn surely_denies(&self) -> bool {
        matches!(self, SandboxSupport::Supported { denied_paths: true })
    }
}

/// OS sandbox for shell commands at `full` access: Windows ProcessContainer,
/// Linux Bubblewrap or macOS Seatbelt. Commands may write only in the workspace
/// (plus temp and tool caches), have no network, can't ask to run outside it, and
/// (where the backend enforces it) can't read the home folder's credential stores or
/// Cargo's credential files. In addition to the CLI's own toolchain grants, Proofkin grants
/// Cargo's config files, the sources of the crates Cargo downloaded and Rustup's home, but not
/// Cargo's home itself: each in its home as named and, where the home is a link (a junction to
/// a Dev Drive, #3343), in the folder it leads to. On
/// Windows they may also read and run, not write, the folders in Visual Studio and Windows Kits
/// of the MSVC linker and C compiler, and those the MSVC environment of a developer prompt that
/// the Copilot CLI starts with names (`PATH`, `LIB`, `INCLUDE`, `LIBPATH` and `VCINSTALLDIR`),
/// and the folders of PowerShell 7, Node.js and Python, the machine's or Proofkin's copies
/// ([`super::policy::tools::TOOLS`]), that the CLI started with (`shell`): its `PATH` names
/// those, whatever the machine has by now; no folder those variables name elsewhere.
/// The MCP servers a task may use (its folder owner's, and the one that runs the task's
/// checks) run outside it, with the owner's rights, as at the other access levels and as the
/// checks after the model do. They may also read, not write, `outputs`, the session's own folder
/// for long outputs, if it has one.
pub(crate) fn sandbox_config(
    deny_secrets: bool,
    outputs: Option<&Path>,
    shell: &BuildTools,
) -> SandboxConfig {
    sandbox_policy(
        deny_secrets,
        home_secret_paths(),
        &RustToolchain::from_env(),
        &BuildTools::with_shell_of(shell),
        outputs,
    )
}

/// What the sandbox denies: the credential stores `secrets` and Cargo's credential files.
fn denied_paths(secrets: Vec<PathBuf>, rust: &RustToolchain) -> Vec<PathBuf> {
    let mut denied = secrets;
    denied.extend(rust.cargo_credentials());
    denied
}

/// [`sandbox_config`] with these credential stores, this toolchain and these build tools. No
/// path it grants is or holds Cargo's home, or is, holds or lies in a credential store or
/// Cargo's credential files, whether or not the backend can deny paths. Of the build tools it
/// grants read-only, which lets a command read and run but never write, the folders of
/// [`BuildTools::readable`]: those of the developer prompt's MSVC environment (#1524) in Visual
/// Studio or Windows Kits, the `INCLUDE` folders and `cl.exe`'s among them. So it does the
/// session's own folder for long `outputs` (#4836), as named and with its links followed. It
/// grants no write anywhere beyond the workspace: the model's temp folder is in it
/// ([`temp_folder`]).
fn sandbox_policy(
    deny_secrets: bool,
    secrets: Vec<PathBuf>,
    rust: &RustToolchain,
    tools: &BuildTools,
    outputs: Option<&Path>,
) -> SandboxConfig {
    let denied = denied_paths(secrets, rust);
    let mut readable = rust.readable_with(&denied, tools);
    if let Some(outputs) = outputs {
        let named = super::policy::named_and_real(outputs);
        readable.extend(rust.granted(named, &denied));
        readable.dedup();
    }
    sandbox_granting(readable, deny_secrets.then_some(denied))
}

/// The sandbox whose commands may read and run `readable` and not read `denied`, if it can deny
/// paths.
fn sandbox_granting(readable: Vec<PathBuf>, denied: Option<Vec<PathBuf>>) -> SandboxConfig {
    let mut filesystem = serde_json::Map::new();
    if !readable.is_empty() {
        filesystem.insert("readonlyPaths".to_owned(), json!(readable));
    }
    if let Some(denied) = denied {
        filesystem.insert("deniedPaths".to_owned(), json!(denied));
    }
    let mut policy = json!({
        "network": { "allowOutbound": false, "allowLocalNetwork": false },
    });
    if !filesystem.is_empty() {
        policy["filesystem"] = Value::Object(filesystem);
    }
    serde_json::from_value(json!({
        "enabled": true,
        "allowBypass": false,
        "addCurrentWorkingDirectory": true,
        "sandboxMcpServers": false,
        "userPolicy": policy,
    }))
    .expect("valid sandbox config")
}

/// The workspace `dir` of a task at `access`, as its permission checks see it. At `full`,
/// whose shell runs in the sandbox, the model may also read, not write, the sources of its
/// project's dependencies that the sandbox lets the shell read
/// ([`RustToolchain::dependency_sources`], under the same denials): with its read and search
/// tools, and in the paths its commands name. And its commands may name the programs of the
/// toolchain the sandbox lets the shell run by their full paths
/// ([`RustToolchain::program_folders`]: `rustfmt.exe` in a toolchain's `bin`, say), and the one
/// program of the Python among `tools` ([`BuildTools::python_program`]).
fn task_workspace(
    dir: &Path,
    access: Access,
    secrets: Vec<PathBuf>,
    rust: &RustToolchain,
    tools: &BuildTools,
) -> std::io::Result<Workspace> {
    let workspace = Workspace::new(dir)?;
    if access < Access::Full {
        return Ok(workspace);
    }
    let denied = denied_paths(secrets, rust);
    let sources = rust.dependency_sources(&denied);
    let python = tools.python_program(&rust.readable_with(&denied, tools));
    Ok(workspace
        .with_readable(&sources)
        .with_programs(&rust.program_folders(&denied))
        .with_program(python.as_deref()))
}

/// The folders of `tools` and of the Rust toolchain that the sandbox of a task's shell may read
/// and run.
fn granted_folders(tools: &BuildTools) -> Vec<PathBuf> {
    let rust = RustToolchain::from_env();
    rust.readable_with(&denied_paths(home_secret_paths(), &rust), tools)
}

/// The temp folder that the shell commands of a task in `workspace` at `access` get
/// ([`TaskHooks`]): the model's own, in its workspace. Only at `full` access does the model
/// have a shell, and a chat question's never does.
fn shell_temp(access: Access, question_only: bool, workspace: &Path) -> Option<PathBuf> {
    (access == Access::Full && !question_only)
        .then(|| std::path::absolute(temp_folder(workspace)).ok())
        .flatten()
}

/// `options`, with the CLI saving outputs too long for the model in `folder`, or without one
/// saving none ([`TaskHooks`] cuts them). A resumed session gets it too ([`resume_options`]).
fn saving_outputs_in(options: CreateSessionOptions, folder: Option<&Path>) -> CreateSessionOptions {
    let config = LargeToolOutputConfig::new();
    let config = match folder {
        Some(folder) => config.with_output_directory(folder),
        None => config.with_enabled(false),
    };
    options.with_tools(|tools| tools.with_large_output(config))
}

/// A private GitHub Copilot CLI instance (official `copilot-sdk` crate) for one
/// agent: its own `COPILOT_HOME`, its own token, and no fallback to the machine's
/// signed-in user or inherited `GH_TOKEN`-style variables.
pub struct CopilotBackend {
    client: Client,
    login: Option<String>,
    sandbox: SandboxSupport,
    /// The models this account may use, as last listed: what reasoning efforts each
    /// supports, to fit a task's effort to its model.
    models: tokio::sync::Mutex<Option<Vec<crate::models::Offered>>>,
    /// Its `COPILOT_HOME`, where the CLI keeps its sessions' logs: each run marks its session
    /// there as running while it runs (see [`crate::housekeeping::LiveSession`]). None: it
    /// marks none.
    home: Option<PathBuf>,
    /// The profile whose agent's runs go on it ([`Self::of_profile`]), whose shared folders their
    /// private outputs stay out of. None: it knows of no shared folder.
    profile: Option<Profile>,
    /// Its CLI answered no probe after the machine slept or before a run had a session, or no
    /// request to stop a session (#4360): new runs need another one.
    frozen: Arc<AtomicBool>,
    /// The token and host its CLI signed in with, which it keeps until it ends (see
    /// [`renewal`]).
    signed_in_with: (String, String),
    /// Its last call failed on that sign-in (#4476): new runs need another one, once its
    /// profile has another token.
    signed_out: AtomicBool,
    /// The PowerShell 7, Node.js and Python its models' shells have, as it found them when it
    /// started: its `PATH` is fixed since, so its sessions' sandboxes let them read these. A run
    /// on a machine that has others by now needs another one ([`renewal`]).
    tools: BuildTools,
    /// The folders of `tools` its `PATH` starts with ([`BuildTools::first_on_path`]): those its
    /// models' sandbox could be granted when it started. It needs another one once they change.
    on_path: Vec<PathBuf>,
    /// The variables of its sessions' MCP servers that aren't its own ([`servers_env`]).
    servers_env: Vec<(&'static str, String)>,
    /// On Windows, the PowerShell 7 its `PATH` starts with, which is its models' shell. Without
    /// one, or once it is gone, that would be Windows PowerShell 5.1: no run with a shell goes on
    /// it then (#4895).
    powershell: Option<PathBuf>,
    /// Whether its models' shell needs one: on Windows.
    needs_powershell: bool,
    /// Keeps the copies Proofkin brought among them from being removed while its runs go on.
    _held: Vec<InUse>,
}

/// How long a stopped session may take to abort, in awake time: a CLI that didn't answer by
/// then is frozen. It ends once its last session is gone.
const ABORT_WAIT: Duration = Duration::from_secs(30);

/// Whether `session` still answers, asked with a call that only reads its state. An error the
/// CLI replies with answers too, such as an older CLI's that doesn't know the call, unless it
/// lost the session. No reply at all marks its CLI `frozen`.
async fn answers(session: Arc<Session>, frozen: Arc<AtomicBool>) -> bool {
    let rpc = session.rpc();
    let metadata = rpc.metadata();
    let asked = crate::awake::timeout(PROBE_LIMIT, metadata.is_processing()).await;
    match asked {
        Some(Ok(_)) => true,
        Some(Err(error)) if !error.is_transport_failure() => !lost_session(&error),
        Some(Err(_)) | None => {
            frozen.store(true, Ordering::SeqCst);
            false
        }
    }
}

impl CopilotBackend {
    pub async fn start(creds: CopilotCredentials) -> Result<Self> {
        let home = creds.home.clone();
        let mut env = vec![("COPILOT_HOME".to_owned(), creds.home.into_os_string())];
        if creds.host != DEFAULT_GITHUB_HOST {
            env.push(("COPILOT_GH_HOST".to_owned(), creds.host.clone().into()));
        }
        // Held before it starts, so that nothing removes them in between.
        let (tools, held) = BuildTools::held(BuildTools::from_env).await?;
        let (rust, path) = (RustToolchain::from_env(), std::env::var_os("PATH"));
        let granted = granted_folders(&tools);
        let shell = shell_env_granted(&tools, &rust, path.clone(), &granted).await?;
        let on_path = tools.first_on_path(&granted);
        let python_home = std::env::var_os(cli::PYTHON_HOME);
        let servers_env = servers_env(&tools, &rust, path, python_home).await?;
        let powershell = first_powershell(&shell, &tools);
        env.extend(shell);
        let started =
            start_client(|program| client_options(program, &env, Some(&creds.token))).await?;
        if let Some(note) = &started.note {
            eprintln!("  copilot: {note}");
        }
        let client = started.client;
        let login = github_login(&creds.token, &creds.host);
        let sandbox = SandboxSupport::of(&client).await;
        Ok(Self {
            client,
            login,
            sandbox,
            models: tokio::sync::Mutex::new(None),
            home: Some(home),
            profile: None,
            frozen: Arc::default(),
            signed_in_with: (creds.token, creds.host),
            signed_out: AtomicBool::new(false),
            tools,
            on_path,
            servers_env,
            powershell,
            needs_powershell: cfg!(windows),
            _held: held,
        })
    }

    /// With `profile` the one whose agent's runs go on it.
    pub(super) fn of_profile(mut self, profile: Profile) -> Self {
        self.profile = Some(profile);
        self
    }

    /// Whether its CLI stopped answering, so that no new run can go on it.
    pub(super) fn is_frozen(&self) -> bool {
        self.frozen.load(Ordering::SeqCst)
    }

    /// Whether its last call failed on its sign-in (see [`Self::note_sign_in`]).
    pub(super) fn is_signed_out(&self) -> bool {
        self.signed_out.load(Ordering::SeqCst)
    }

    /// Whether its models' shells have the tools in `folders`, the PowerShell 7, Node.js and
    /// Python the machine has now, and its `PATH` has those of them that their sandbox may be
    /// granted now.
    pub(super) fn has_tools(&self, folders: &[PathBuf]) -> bool {
        let on_path = || self.tools.first_on_path(&granted_folders(&self.tools));
        self.tools.shell_folders() == folders && self.on_path == on_path()
    }

    /// Whether `python` runs in its models' shells: it is on its `PATH`, and the sandbox of a
    /// session that starts now may run it ([`BuildTools::runs_python`]).
    fn runs_python(&self) -> bool {
        let python = self.tools.python.as_ref();
        python.is_some_and(|python| self.on_path.contains(&python.folder))
            && self.tools.runs_python(&granted_folders(&self.tools))
    }

    /// Whether its models' shell would be Windows PowerShell 5.1: it started without a
    /// PowerShell 7, or that one is gone and no other CLI started since.
    fn lacks_powershell(&self) -> bool {
        let there = || self.powershell.as_ref().is_some_and(|pwsh| pwsh.is_file());
        self.needs_powershell && !there()
    }

    /// Whether its CLI signed in with the token of `creds`.
    pub(super) fn started_with(&self, creds: &CopilotCredentials) -> bool {
        let (token, host) = &self.signed_in_with;
        *token == creds.token && *host == creds.host
    }

    /// Keeps whether its sign-in failed (#4476), as what a call to Copilot gave says. A failure
    /// of another kind says nothing of it.
    pub(super) fn note_sign_in<T>(&self, called: &Result<T>) {
        match called {
            Ok(_) => self.signed_out.store(false, Ordering::SeqCst),
            Err(error) => {
                let error = format!("{error:#}");
                if crate::model_refusals::sign_in_failed(Provider::Copilot, &error, None, false) {
                    self.signed_out.store(true, Ordering::SeqCst);
                }
            }
        }
    }

    /// `login@host` this instance is authenticated as; fails if Copilot rejects the token.
    pub async fn account(&self) -> Result<String> {
        let status = self
            .client
            .get_auth_status()
            .await
            .context("querying Copilot auth status")?;
        if !status.is_authenticated {
            bail!(
                "Copilot rejected this profile's token: {}",
                status
                    .status_message
                    .unwrap_or_else(|| "not authenticated".into())
            );
        }
        let host = status.host.unwrap_or_default();
        let host = host.trim_start_matches("https://").trim_end_matches('/');
        let login = status.login.or_else(|| self.login.clone());
        Ok(format!(
            "{}@{host}",
            login.as_deref().unwrap_or("<unknown login>")
        ))
    }

    pub async fn stop(&self) {
        let _ = self.client.stop().await;
    }

    /// The models `creds`' account may use, from a Copilot CLI started for the purpose
    /// (for an agent that runs none: e.g. one that only delegates, for its digital
    /// workers' settings).
    pub async fn list_models_with(
        creds: CopilotCredentials,
    ) -> Result<Vec<crate::models::Offered>> {
        let backend = Self::start(creds).await?;
        let offered = backend.list_models().await;
        backend.stop().await;
        offered
    }

    /// What `asked`, a request to the CLI that no session's probe watches, gives. It may take
    /// long, as a session whose MCP servers start slowly does, while the CLI answers a ping
    /// meanwhile: one that doesn't is marked frozen, and the wait ends (#4360).
    async fn unless_frozen<T>(&self, asked: impl Future<Output = T>) -> Result<T> {
        let mut asked = Box::pin(asked);
        loop {
            if let Some(reply) = crate::awake::timeout(PROBE_LIMIT, &mut asked).await {
                return Ok(reply);
            }
            tokio::select! {
                biased;
                reply = &mut asked => return Ok(reply),
                pinged = crate::awake::timeout(PROBE_LIMIT, self.client.ping(None)) => {
                    // An error it replies with answers too.
                    let answers = pinged.is_some_and(|pinged| {
                        !pinged.is_err_and(|error| error.is_transport_failure())
                    });
                    if !answers {
                        self.frozen.store(true, Ordering::SeqCst);
                        return Err(ModelSilent::NoSession.into());
                    }
                }
            }
        }
    }

    /// The models this account may use, as the Copilot CLI lists them.
    pub async fn list_models(&self) -> Result<Vec<crate::models::Offered>> {
        let models = self
            .unless_frozen(self.client.list_models())
            .await?
            .context("listing Copilot's models")?;
        let offered: Vec<crate::models::Offered> = models
            .iter()
            .filter_map(|m| serde_json::to_value(m).ok())
            .filter_map(|m| crate::models::Offered::from_json(&m))
            .collect();
        *self.models.lock().await = Some(offered.clone());
        Ok(offered)
    }

    /// `model` as the model list says (its reasoning efforts and context windows); `None`
    /// if the list doesn't have it (or can't be read). An error only if its CLI is frozen or
    /// GitHub refuses its credentials.
    async fn listed(&self, model: &str) -> Result<Option<crate::models::Offered>> {
        let cached = self.models.lock().await.clone();
        let models = match cached {
            Some(models) if models.iter().any(|m| m.id.eq_ignore_ascii_case(model)) => models,
            // A model the list didn't have: it may be new, so read the list again.
            _ => match self.list_models().await {
                Ok(models) => models,
                Err(error) if error.is::<ModelSilent>() || credentials_refused(&error) => {
                    return Err(error);
                }
                Err(_) => return Ok(None),
            },
        };
        Ok(models
            .into_iter()
            .find(|m| m.id.eq_ignore_ascii_case(model)))
    }

    /// Refuses images for a run on `model` (none: Copilot's own default) unless Copilot lists
    /// it as a model that takes them (see [`super::images::takes`]).
    pub async fn takes_images(&self, model: Option<&str>) -> Result<()> {
        let listed = match model {
            Some(model) => self.listed(model).await?,
            None => None,
        };
        super::images::takes(Provider::Copilot, model, listed.as_slice())
    }

    /// The private folder for the long outputs of a session in `workspace` at `access`. It is
    /// never in the workspace, even one of the task's own: the CLI writes there outside the
    /// sandbox, and a script the model runs could put a link in the folder's place. None for a
    /// chat question, whose model has no tool to read a file with; nor if it can't be made, or
    /// would be in a folder shared now or, at `full`, in one that the sandbox denies the shell.
    /// Without one, long outputs are cut.
    fn private_outputs(
        &self,
        question_only: bool,
        access: Access,
        workspace: &Path,
    ) -> Option<PrivateOutputs> {
        if question_only {
            return None;
        }
        let home = self.home.as_deref()?;
        let (all, closed) = match &self.profile {
            Some(profile) => (
                profile.outputs_folder(),
                shared_folders(profile).context("reading the shared folders"),
            ),
            None => (home.join(PRIVATE_OUTPUTS), Ok(Vec::new())),
        };
        closed
            .and_then(|mut closed| {
                if access == Access::Full {
                    closed.extend(home_secret_paths());
                }
                PrivateOutputs::make(home, &all, workspace, &closed)
            })
            .inspect_err(|error| {
                eprintln!(
                    "  copilot: cutting a session's long outputs, as they can't be saved: {error:#}"
                );
            })
            .ok()
    }

    /// Runs `task` in `workspace` with `access` (tools, permissions and sandbox follow
    /// it) and the MCP servers `mcp`, on its model (if it names one) out of `allowed`
    /// (empty: any). The result names the models that answered, as the CLI's usage
    /// events say (else the one the task asked for). Its session's log is kept while it runs;
    /// `sessions` is told the session's id, so its task keeps it longer.
    #[allow(clippy::too_many_arguments)]
    pub async fn run(
        &self,
        task: &LlmTask,
        access: Access,
        workspace: &Path,
        mcp: &BTreeMap<String, McpServer>,
        allowed: &[String],
        activity: Option<&ActivityReporter>,
        sessions: Option<&crate::housekeeping::SessionIds>,
        timing: Option<&super::timing::TimingRecorder>,
    ) -> Result<Ran> {
        self.run_from(
            task, access, workspace, mcp, allowed, activity, sessions, timing, None,
        )
        .await
        .map_err(|failed| failed.error)
    }

    /// [`Self::run`], going on with what a run on another CLI `left`, if there was one: in its
    /// session, or from the start in the same folder if that is gone.
    #[allow(clippy::too_many_arguments)]
    async fn run_from(
        &self,
        task: &LlmTask,
        access: Access,
        workspace: &Path,
        mcp: &BTreeMap<String, McpServer>,
        allowed: &[String],
        activity: Option<&ActivityReporter>,
        sessions: Option<&crate::housekeeping::SessionIds>,
        timing: Option<&super::timing::TimingRecorder>,
        left: Option<Box<LeftOff>>,
    ) -> Result<Ran, Failed> {
        let access = match (&self.sandbox, access) {
            (SandboxSupport::Unsupported(reason), Access::Full) => {
                eprintln!(
                    "  copilot: no OS sandbox on this host ({reason}); running without shell commands"
                );
                Access::WorkspaceWrite
            }
            // It would be Windows PowerShell 5.1's: the task doesn't run rather than in that.
            (_, Access::Full) if self.lacks_powershell() && !task.question_only => {
                return Err(no_powershell_here().into());
            }
            _ => access,
        };
        let mut policy = AccessPolicy {
            question_only: task.question_only,
            access,
            workspace: task_workspace(
                workspace,
                access,
                home_secret_paths(),
                &RustToolchain::from_env(),
                &self.tools,
            )
            .with_context(|| format!("opening workspace {}", workspace.display()))?
            .with_sandbox(self.sandbox.surely_denies())
            .with_sessions(self.home.as_deref())
            .for_task(task),
            mcp: with_env(mcp, &self.servers_env),
            // The shell's temp folder is the model's own, in its workspace.
            temp: shell_temp(access, task.question_only, workspace),
            cuts_outputs: false,
            closed: Default::default(),
        };
        let (temp, images, private, earlier) = match left {
            Some(left) => (left.temp, left.images, left.outputs, left.session),
            None => {
                // The model's temp folder goes when its run does, unless it was there before.
                let temp = policy
                    .temp
                    .is_some()
                    .then(|| TempFolderGuard::new(temp_folder(workspace)));
                // Its images, in its temp folder until its run ends, are attached to its
                // message.
                (
                    temp,
                    ImageFiles::write(workspace, &task.images)?,
                    None,
                    None,
                )
            }
        };
        let private =
            private.or_else(|| self.private_outputs(task.question_only, access, workspace));
        let outputs = private.as_ref().map(|private| private.folder().to_owned());
        if let Some(private) = &private {
            policy.workspace = policy.workspace.with_outputs(private.folder());
        }
        policy.cuts_outputs = outputs.is_none();
        let policy = Arc::new(policy);
        let activity_workspace = activity.map(|_| policy.workspace.clone());
        // The model as the list says, when the task's effort or context window depends on it.
        let listed = match &task.model {
            Some(model) if task.effort.is_some() || task.context_window.is_some() => {
                match self.listed(model).await {
                    // Another CLI reads the list again, so the run keeps its effort and window.
                    Err(error) if credentials_refused(&error) => {
                        let left = Some(Box::new(LeftOff {
                            session: earlier,
                            images,
                            temp,
                            outputs: private,
                        }));
                        return Err(Failed { error, left });
                    }
                    listed => listed?,
                }
            }
            _ => None,
        };
        // Defaults and ordinary tasks still fit effort to the model. An explicit chat
        // choice must be taken unchanged or refused, including by the CLI itself.
        let mut effort = match (&task.effort, &task.model) {
            (Some(effort), Some(model)) => session_effort(
                effort,
                model,
                listed.as_ref().map(|m| m.efforts.as_slice()),
                task.exact_effort,
            )?,
            (effort, _) => effort.clone(),
        };
        // The context tier of the window it runs on, among the model's as the list gives
        // them.
        let mut tier = session_tier(task.context_window.as_deref(), listed.as_ref());
        let deny_paths = self.sandbox.denied_paths();
        let sandbox = |outputs: Option<&Path>| sandbox_config(deny_paths, outputs, &self.tools);
        let options = |effort: Option<&str>, tier: Option<&crate::models::Window>| {
            let tier = tier.map(|w| w.tier.as_str());
            let options =
                session_options(task, workspace, &policy, allowed, &sandbox, effort, tier);
            saving_outputs_in(options, outputs.as_deref())
        };
        // A session is opened again without the effort or the tier its CLI refuses. An earlier
        // one is left for a new one only if it is gone: the task could do its work twice.
        let (mut earlier, mut tries) = (earlier, 1);
        let session = loop {
            let options = options(effort.as_deref(), tier.as_ref());
            let opened = match &earlier {
                Some(id) => {
                    let resume = resume_options(id.clone(), options);
                    self.unless_frozen(self.client.resume_session(resume))
                        .await?
                }
                None => {
                    self.unless_frozen(self.client.create_session(options))
                        .await?
                }
            };
            let e = match opened {
                Ok(session) => break session,
                Err(e) => e,
            };
            let refuses = |what: &str| format!("{e:#}").to_ascii_lowercase().contains(what);
            if refuses_credentials(&e) {
                let error = anyhow::Error::from(e).context("creating Copilot session");
                let left = Some(Box::new(LeftOff {
                    session: earlier,
                    images,
                    temp,
                    outputs: private,
                }));
                return Err(Failed {
                    error: refused_at_start(task, error, false),
                    left,
                });
            } else if earlier.is_some() && lost_session(&e) {
                eprintln!("  copilot: starting a run again, as its session is gone: {e:#}");
                earlier = None;
            } else if !task.exact_effort && effort.is_some() && refuses("effort") {
                eprintln!(
                    "  copilot: reasoning effort {} refused ({e:#}); running at the model's own",
                    effort.as_deref().unwrap_or_default()
                );
                effort = None;
            } else if tier.is_some() && refuses("tier") {
                // A CLI that doesn't take the tier: the model's normal window.
                eprintln!(
                    "  copilot: context tier {} refused ({e:#}); running on the model's normal window",
                    tier.as_ref().map(|w| w.tier.as_str()).unwrap_or_default()
                );
                tier = None;
            } else if earlier.is_some() && tries < RESUME_TRIES {
                tries += 1;
                tokio::time::sleep(RESUME_RETRY).await;
            } else {
                let what = match earlier {
                    Some(_) => "resuming the Copilot session",
                    None => "creating Copilot session",
                };
                let error = anyhow::Error::from(e).context(what);
                return Err(refused_at_start(task, error, false).into());
            }
        };
        let goes_on = match earlier {
            Some(_) => self.unless_frozen(was_asked(&session)).await??,
            None => false,
        };
        let session = Arc::new(session);
        // Its log stays while it runs, in this process's housekeeping or another's, and while
        // its task runs or can be resumed (#1614).
        let id = session.id().as_str().to_owned();
        if let Some(sessions) = sessions {
            sessions.add(&id);
        }
        let _live = self.home.as_deref().and_then(|home| {
            crate::housekeeping::LiveSession::hold(home, &id)
                .inspect_err(|error| {
                    eprintln!("  copilot: could not mark session {id} as running: {error:#}");
                })
                .ok()
        });
        // Which models answer, and at what effort: the CLI says in a usage event after
        // each model call. And which of the model's checks it waits for, which the run's
        // hour doesn't count. And the context window the session has, which it says as it
        // goes.
        let models = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let efforts = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let checks = Arc::new(std::sync::Mutex::new(CheckCalls::default()));
        let window = Arc::new(std::sync::Mutex::new(None::<u64>));
        let mut events = session.subscribe();
        if let Some(activity) = activity {
            activity.record(None, |_| {});
        }
        let _watcher = AbortTaskOnDrop(tokio::spawn({
            let (models, efforts, checks) = (models.clone(), efforts.clone(), checks.clone());
            let window = window.clone();
            let activity = activity.cloned().zip(activity_workspace);
            let timing = timing.cloned();
            let mcp = policy.mcp.clone();
            let outputs = outputs.clone();
            async move {
                let mut activity_events = ActivityEvents {
                    mcp,
                    outputs,
                    ..ActivityEvents::default()
                };
                loop {
                    match events.recv().await {
                        Ok(event) => {
                            let now = Instant::now();
                            if let Some(timing) = &timing {
                                timing.note_copilot_event(
                                    &event.event_type,
                                    &event.data,
                                    now.into_std(),
                                );
                            }
                            let sub_agent = event.agent_id.is_some();
                            add_usage_model(
                                &mut models.lock().unwrap(),
                                &event.event_type,
                                sub_agent,
                                &event.data,
                            );
                            add_usage_effort(
                                &mut efforts.lock().unwrap(),
                                &event.event_type,
                                sub_agent,
                                &event.data,
                            );
                            if let Some(tokens) =
                                session_window(&event.event_type, sub_agent, &event.data)
                            {
                                *window.lock().unwrap() = Some(tokens);
                            }
                            checks
                                .lock()
                                .unwrap()
                                .note(&event.event_type, &event.data, now);
                            if let Some((activity, workspace)) = &activity {
                                // The model goes on only once all of its calls have ended.
                                if event.event_type == "assistant.turn_start" && !sub_agent {
                                    activity.calls_ended();
                                }
                                activity_events.note(
                                    activity,
                                    workspace,
                                    &event.event_type,
                                    &event.data,
                                );
                            }
                        }
                        Err(e) if matches!(e.kind(), RecvErrorKind::Lagged(_)) => {
                            if let Some((activity, _)) = &activity {
                                activity.missed_events();
                            }
                        }
                        Err(_) => break,
                    }
                }
            }
        }));
        // If this future is dropped (the task was cancelled), stop the model too.
        let mut guard = AbortOnDrop {
            session: Some(session.clone()),
            frozen: self.frozen.clone(),
            policy: policy.clone(),
            activity: activity.cloned(),
            outputs: private,
        };
        let _probed = activity.map(|activity| {
            let (session, frozen) = (session.clone(), self.frozen.clone());
            activity.probed_by(move || answers(session.clone(), frozen.clone()))
        });
        let message = if goes_on {
            // Its session has the task and the images.
            task_message(GO_ON.to_owned(), &[])
        } else {
            let shell = policy.temp.is_some();
            let checks = mcp.contains_key(crate::checks_mcp::SERVER);
            let windows = cfg!(windows);
            let python = !(shell && windows) || self.runs_python();
            let instructions = task_instructions(&task.prompt, shell, windows, python, checks);
            task_message(instructions, images.files())
        };
        let wait = session.send_and_wait(message);
        let checking = || checks.lock().unwrap().waiting(Instant::now());
        // An attempt that starts over goes on with the time its earlier run left.
        let limit = activity.map_or(TASK_TIMEOUT, |activity| activity.left_of(TASK_TIMEOUT));
        let tally = |awake, counts| {
            if let Some(activity) = activity.filter(|_| counts) {
                activity.worked(awake);
            }
        };
        let reply = match crate::awake::timeout_tallied(limit, checking, tally, wait).await {
            Some(reply) => reply.map_err(anyhow::Error::from),
            None => {
                let _ = session.abort().await;
                let why = format!("timed out after {TASK_TIMEOUT:?}");
                Err(if task.question_only {
                    crate::audit::QuestionFailure::TimedOut.with_detail(why)
                } else {
                    super::ModelTimeout(why).into()
                })
            }
        };
        guard.session = None;
        // What the session used, as the CLI accounts for it (none if it doesn't say).
        let usage = match &reply {
            Ok(_) => session
                .rpc()
                .usage()
                .get_metrics()
                .await
                .ok()
                .and_then(|metrics| session_usage(&metrics)),
            Err(_) => None,
        };
        let mut used = models.lock().unwrap().clone();
        let mut used_efforts = efforts.lock().unwrap().clone();
        let mut used_window = *window.lock().unwrap();
        // A task that failed as if its model were refused: whether the model worked first.
        let refusal_like = reply
            .as_ref()
            .is_err_and(|e| crate::model_refusals::says_refused(&format!("{e:#}")));
        if used.is_empty() && (reply.is_ok() || refusal_like) {
            // Missed while the subscription lagged: the session's history has them.
            if let Ok(history) = session.get_raw_events().await {
                for event in &history {
                    let kind = event
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let sub_agent = event.get("agentId").is_some_and(|a| !a.is_null());
                    let data = event.get("data").unwrap_or(&Value::Null);
                    add_usage_model(&mut used, kind, sub_agent, data);
                    add_usage_effort(&mut used_efforts, kind, sub_agent, data);
                    used_window = session_window(kind, sub_agent, data).or(used_window);
                }
            }
        }
        let _ = session.disconnect().await;
        let refused = (reply.as_ref().err())
            .and_then(|error| error.downcast_ref())
            .is_some_and(refuses_credentials);
        let event = match reply.context("Copilot task failed") {
            Ok(event) => event,
            Err(error) => {
                let left = refused.then(|| {
                    Box::new(LeftOff {
                        session: Some(session.id().clone()),
                        images,
                        temp,
                        outputs: guard.outputs.take(),
                    })
                });
                return Err(Failed {
                    error: refused_at_start(task, error, !used.is_empty()),
                    left,
                });
            }
        };
        let text = event
            .as_ref()
            .and_then(|e| e.data.get("content"))
            .and_then(|c| c.as_str())
            .map(str::to_owned)
            .ok_or_else(|| anyhow!("Copilot returned no assistant message"))?;
        let model = if used.is_empty() {
            task.model.clone()
        } else {
            Some(used.join(", "))
        };
        // The effort of the last model call, as the CLI says; else the one it was given. The
        // window it ran on, as the session says (else the list), goes in its usage too, so
        // reports can tell runs on larger windows apart.
        let context = window_used(tier.as_ref(), used_window);
        let usage = usage.map(|usage| Usage {
            context_window: context.as_ref().and_then(|c| c.tokens),
            context_tier: context.as_ref().and_then(|c| c.tier.clone()),
            ..usage
        });
        Ok(Ran::new(text, model)
            .with_effort(used_efforts.pop().or(effort))
            .with_context(context)
            .with_usage(usage))
    }
}

/// Why a task whose model gets a shell doesn't run on this machine, which has no PowerShell 7 for
/// it (#4895). A worker says so before it takes one; a pull request step's later round, and its
/// owner's own task, come here.
fn no_powershell_here() -> anyhow::Error {
    anyhow::Error::new(crate::audit::Refusal {
        by: "powershell",
        message: format!(
            "the task's model gets a shell, and this machine {NO_POWERSHELL}: run `proofkin \
             setup`, which brings one, or `{}`",
            POWERSHELL.help
        ),
    })
}

/// `error`, as Copilot refusing `task`'s model when it says so and the model did no work in
/// the session yet (`started` false, see [`crate::model_refusals::at_session_start`]): the
/// step that asked for it uses up no attempt.
fn refused_at_start(task: &LlmTask, error: anyhow::Error, started: bool) -> anyhow::Error {
    match crate::model_refusals::at_session_start(
        Provider::Copilot,
        task.model.as_deref(),
        &error,
        started,
    ) {
        Some(refused) => refused.into(),
        None => error,
    }
}

/// The context tier a task's session asks for: the one of `context`, the window the task
/// runs on, among its model's tiers as the model list gives them (`listed`; see
/// [`crate::models::pick_tier`]). None for a task that names no window, or a model listed
/// without sized tiers (or not at all): it runs on the model's normal window.
fn session_tier(
    context: Option<&str>,
    listed: Option<&crate::models::Offered>,
) -> Option<crate::models::Window> {
    let (context, listed) = context.zip(listed)?;
    crate::models::pick_tier(&listed.windows, context).cloned()
}

/// The context window a session ran on: the tier it asked for (none: it asked for none)
/// with that tier's window as the model list gives it, else the window the session `said`
/// it has. None if neither is known.
fn window_used(
    tier: Option<&crate::models::Window>,
    said: Option<u64>,
) -> Option<crate::models::ContextUsed> {
    let tokens = tier.and_then(|w| w.tokens).or(said);
    crate::models::ContextUsed::of(tier.map(|w| w.tier.clone()), tokens)
}

/// The context window of the session's own agent (not a sub-agent's), in tokens, as a
/// `session.usage_info` event says: the most tokens it holds before the CLI compacts it.
fn session_window(kind: &str, sub_agent: bool, data: &Value) -> Option<u64> {
    if kind != "session.usage_info" || sub_agent {
        return None;
    }
    ["tokenLimit", "token_limit"]
        .into_iter()
        .find_map(|key| data.get(key)?.as_u64())
}

/// The options of a task's session in `dir`, under `policy` (its access, workspace, MCP
/// servers and the temp folder its shell commands get), on its model (if it names one) out of
/// `allowed` (empty: any), at `effort` (none: the model's own), on context tier `tier` (none:
/// the model's own). It is offered the built-in tools of its access (none for a chat question)
/// and the allowed tools of its MCP servers, and the policy decides every permission request.
/// Shell commands at full access run in the OS sandbox that `sandbox` gives
/// ([`sandbox_config`]) for the workspace's own folder for long outputs, which they may read.
fn session_options(
    task: &LlmTask,
    dir: &Path,
    policy: &Arc<AccessPolicy>,
    allowed: &[String],
    sandbox: &dyn Fn(Option<&Path>) -> SandboxConfig,
    effort: Option<&str>,
    tier: Option<&str>,
) -> CreateSessionOptions {
    let (access, mcp) = (policy.access, &policy.mcp);
    let mut tools = Vec::new();
    if !task.question_only {
        tools.extend(available_tools(access).into_iter().map(String::from));
    }
    tools.extend(mcp_tool_allowlist(mcp));
    let sandbox = (access == Access::Full).then(|| sandbox(policy.workspace.outputs()));
    let patches = !task.question_only && available_tools(access).contains(&PATCH_TOOL);
    let temp = policy.temp.clone();
    let handler: Arc<dyn PermissionHandler> = policy.clone();
    let cuts_outputs = policy.cuts_outputs;
    let hooked = patches || !mcp.is_empty() || temp.is_some() || cuts_outputs;
    let hooks: Option<Arc<dyn SessionHooks>> = if hooked {
        Some(Arc::new(TaskHooks {
            access,
            workspace: policy.workspace.clone(),
            mcp: mcp.clone(),
            temp,
            cuts_outputs,
        }))
    } else {
        None
    };
    let mut options = CreateSessionOptions::default()
        .with_working_directory(dir.to_path_buf())
        .with_tools(|offered| offered.with_available_tools(tools))
        .with_permissions(|permissions| {
            let permissions = permissions.with_on_request(handler);
            match sandbox {
                Some(sandbox) => permissions.with_sandbox(sandbox),
                None => permissions,
            }
        })
        // A shared repository's own hooks (.github/hooks/) never run for tasks. Patches are
        // checked before they run, and MCP tools' results enveloped after.
        .with_hooks(|session_hooks| {
            let session_hooks = session_hooks.with_enable_repository_hooks(false);
            match hooks {
                Some(hooks) => session_hooks.with_handlers(hooks),
                None => session_hooks,
            }
        });
    // The recall tool is a server of its own; any other a chat question gets is Work IQ's.
    let recall = mcp.contains_key(crate::chats::recall::SERVER);
    let workiq = mcp.len() > usize::from(recall);
    options = with_question_rules(options, task.question_only, workiq, recall);
    if !mcp.is_empty() {
        options = options.with_mcp(|m| m.with_servers(mcp_servers(mcp)));
    }
    if let Some(model) = &task.model {
        options = options.with_model(model.clone());
    }
    // The CLI keeps the session to these (an empty list would be refused: any).
    if !allowed.is_empty() {
        options = options.with_policy(|p| p.with_allowed_models(allowed.iter().cloned()));
    }
    if effort.is_some() || tier.is_some() {
        options = options.with_inference(|i| {
            let i = match effort {
                Some(effort) => i.with_reasoning_effort(effort.to_owned()),
                None => i,
            };
            match tier {
                Some(tier) => i.with_context_tier(tier.to_owned()),
                None => i,
            }
        });
    }
    options
}

/// What a session used, from the CLI's metrics: the tokens of every model it called
/// (sub-agents' too) and the premium requests its prompt cost. None if it called none.
fn session_usage(metrics: &UsageGetMetricsResult) -> Option<Usage> {
    if metrics.model_metrics.is_empty() {
        return None;
    }
    let count = |n: i64| u64::try_from(n).unwrap_or(0);
    let (mut input, mut cached, mut output) = (0u64, 0u64, 0u64);
    for metric in metrics.model_metrics.values() {
        input = input.saturating_add(count(metric.usage.input_tokens));
        cached = cached.saturating_add(count(metric.usage.cache_read_tokens));
        output = output.saturating_add(count(metric.usage.output_tokens));
    }
    Some(Usage {
        input_tokens: Some(input),
        cached_input_tokens: Some(cached),
        output_tokens: Some(output),
        premium_requests: Some(metrics.total_premium_request_cost)
            .filter(|n| n.is_finite() && *n >= 0.0),
        ..Usage::default()
    })
}

fn session_effort(
    effort: &str,
    model: &str,
    supported: Option<&[String]>,
    exact: bool,
) -> Result<Option<String>> {
    if exact {
        crate::models::check_exact_effort(
            crate::llm::Provider::Copilot,
            Some(model),
            supported,
            effort,
        )?;
    } else if let Some(levels) = supported {
        return Ok(crate::models::fit_effort(effort, levels));
    }
    Ok(Some(effort.to_owned()))
}

/// Adds the reasoning effort of a usage event of the session's own agent (not a
/// sub-agent's) to `efforts`, unless it is the last one there.
fn add_usage_effort(efforts: &mut Vec<String>, kind: &str, sub_agent: bool, data: &Value) {
    if kind != "assistant.usage" || sub_agent {
        return;
    }
    if let Some(effort) = data
        .get("reasoningEffort")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|e| !e.is_empty())
        && efforts.last().map(String::as_str) != Some(effort)
    {
        efforts.push(effort.to_owned());
    }
}

/// Adds the model of a usage event of the session's own agent (not a sub-agent's)
/// to `models`, once.
fn add_usage_model(models: &mut Vec<String>, kind: &str, sub_agent: bool, data: &Value) {
    if kind != "assistant.usage" || sub_agent {
        return;
    }
    if let Some(model) = data
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|m| !m.is_empty())
        && !models.iter().any(|m| m == model)
    {
        models.push(model.to_owned());
    }
}

fn is_run_check(data: &Value) -> bool {
    data["mcpServerName"] == session_server(crate::checks_mcp::SERVER)
        && data["mcpToolName"] == crate::checks_mcp::TOOL
}

/// The same check may run more than once, and calls don't have to end in start order.
#[derive(Default)]
struct ActivityEvents {
    /// The task's MCP servers, for the timeouts of their tools' calls.
    mcp: BTreeMap<String, McpServer>,
    /// Where the CLI saves its long outputs ([`saving_outputs_in`]), if anywhere.
    outputs: Option<PathBuf>,
    checks: BTreeMap<String, usize>,
    /// The shell commands running, with the shell each runs in if it says, the file edits,
    /// with their tool, and the other tools' calls, by `toolCallId`, for the attempt's log
    /// (#2783): an edit is logged once its call succeeded.
    commands: BTreeMap<String, (String, Option<String>)>,
    edits: BTreeMap<String, (String, Vec<String>)>,
    tools: BTreeMap<String, String>,
    /// The commands that run on in the background, by `shellId`, logged once a read of their
    /// shell says how they ended; and the calls reading or stopping one, by `toolCallId`.
    shells: BTreeMap<String, Background>,
    reads: BTreeMap<String, (bool, String)>,
}

/// A command that runs on in the background.
struct Background {
    command: String,
    output: ReadOutput,
}

/// The end of what the results of a background command's shell said so far, without terminal
/// codes. It is only in memory and not redacted yet, as a secret can go on in the next read: the
/// log redacts it.
#[derive(Default)]
struct ReadOutput {
    text: String,
    /// How many of the last line breaks in `text` only stand between two reads. A result doesn't
    /// say whether its last line ended, so a secret can go on across them.
    breaks: usize,
}

impl ReadOutput {
    /// Adds what the next read said. It may say again all that the ones before it said, which is
    /// then kept once.
    fn add(&mut self, more: &str) {
        let more = more.trim_end_matches(['\r', '\n']);
        if more.trim().is_empty() {
            return;
        }
        let code = crate::step_activity::started_code(&self.text)
            .map(|at| self.text.split_off(at))
            .unwrap_or_default();
        let again = crate::step_activity::without_codes(more);
        let whole = if self.text.is_empty() {
            code.is_empty()
        } else {
            // A part of one line can be in the next read by chance, such as a secret's first
            // letter.
            again.starts_with(&self.text)
                || (self.text.contains('\n') && again.contains(&self.text))
        };
        if whole {
            self.text = again;
            self.breaks = 0;
        } else {
            self.join(&code, more);
        }
        let kept = crate::redact::end_of(&self.text, OUTPUT_END);
        if kept.end < self.text.len() {
            self.breaks = 0;
        }
        self.text = self.text[kept].to_owned();
    }

    /// Adds `more` after the terminal `code` the text ended inside of, if it did: on a new line,
    /// unless the code or a secret goes on in it. The reads that have a part of that secret are
    /// then joined, for it to be redacted whole.
    fn join(&mut self, code: &str, more: &str) {
        let more = crate::step_activity::without_codes(&format!("{code}{more}"));
        let first = more.split('\n').next().unwrap_or_default();
        let mut joined = usize::from(!code.is_empty());
        let mut line = first.to_owned();
        for (n, part) in self.text.rsplit('\n').take(self.breaks + 1).enumerate() {
            line.insert_str(0, part);
            let secret = crate::redact::secret_across(&line, line.len() - first.len());
            if secret.is_some_and(|start| start < part.len()) {
                joined = n + 1;
            }
        }
        if joined == 0 {
            self.text.push('\n');
        } else {
            let parts = self.text.rsplit('\n').take(joined);
            let len = parts.map(str::len).sum::<usize>() + joined - 1;
            let parts = self.text.split_off(self.text.len() - len);
            self.text.push_str(&parts.replace('\n', ""));
        }
        self.breaks = if more.contains('\n') {
            0
        } else {
            self.breaks + 1 - joined
        };
        self.text.push_str(&more);
    }
}

/// The most bytes a [`ReadOutput`] and [`saved_end`] keep of an output: far more than a failed
/// command's line does, as what they keep isn't redacted yet.
const OUTPUT_END: usize = 64 * 1024;

/// The longest a command is in the attempt's log, in characters.
const LOGGED_COMMAND: usize = 100;

/// Shell `command` for the attempt's log: its first line, redacted before it is cut.
fn logged_command(command: &str) -> String {
    let first = command.lines().map(str::trim).find(|l| !l.is_empty());
    let first = crate::redact::redact(first.unwrap_or_default()).0;
    let more = command.trim().lines().count() > 1;
    if first.chars().count() <= LOGGED_COMMAND && !more {
        return first;
    }
    let cut: String = first.chars().take(LOGGED_COMMAND - 1).collect();
    format!("{cut}…")
}

/// How many lines `text` adds or removes.
fn line_count(text: Option<&str>) -> usize {
    text.map_or(0, |text| text.lines().count())
}

/// Each file `patch` adds, changes or deletes, with the lines it adds and removes there.
fn patch_counts(patch: &str) -> Vec<(String, usize, usize)> {
    let mut files: Vec<(String, usize, usize)> = Vec::new();
    for line in patch.lines() {
        if let Some(header) = line.trim().strip_prefix("***") {
            if let Some((name, path)) = header.split_once(':') {
                let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
                let path = path.trim();
                match name.to_lowercase().as_str() {
                    "add file" | "update file" | "delete file" if !path.is_empty() => {
                        files.push((path.to_owned(), 0, 0));
                    }
                    _ => {}
                }
            }
            continue;
        }
        if let Some(file) = files.last_mut() {
            if line.starts_with('+') {
                file.1 += 1;
            } else if line.starts_with('-') {
                file.2 += 1;
            }
        }
    }
    files
}

/// The text a tool call's result or error says, if any.
fn said_text(value: &Value) -> Option<&str> {
    match value {
        Value::String(text) => Some(text),
        Value::Array(items) => items.iter().find_map(said_text),
        Value::Object(fields) => ["message", "content", "textResultForLlm", "text"]
            .iter()
            .find_map(|key| fields.get(*key).and_then(said_text)),
        _ => None,
    }
}

/// How Copilot's result of a tool call starts when it didn't run it, because another call of
/// its batch was refused (#4456). The refused call's reason follows it.
const SKIPPED_CALL: &str = "This tool call was not run because the user rejected another tool \
                            call in the same batch";
/// What the attempt's log says of such a call. The page knows it by these words
/// (`activitySkippedLine` in ui/app/25-first-steps.js).
const SKIPPED: &str = "skipped: another call in its batch was refused";

/// Whether the tool call that completed with `data` never ran, because another call of its
/// batch was refused.
fn was_skipped(data: &Value) -> bool {
    data["success"] != true
        && [&data["error"], &data["result"]]
            .into_iter()
            .filter_map(said_text)
            .any(|said| said.trim_start().starts_with(SKIPPED_CALL))
}

/// Logs that `call` was skipped. It neither ran nor failed, so its line has no result, and a
/// kind that the attempt's summary doesn't count as a command, a check or a tool problem.
fn log_skipped(activity: &ActivityReporter, call: &str) {
    let text = format!("{call} {SKIPPED}");
    activity.log(crate::step_activity::EventKind::Other, None, &text);
}

/// The exit code a shell tool's result says its command ended with.
fn exit_code(result: &str) -> Option<i64> {
    let (_, after) = result.rsplit_once("exit code ")?;
    let digits: String = after
        .chars()
        .take_while(|ch| ch.is_ascii_digit() || *ch == '-')
        .collect();
    digits.parse().ok()
}

/// The shell a shell tool's result says its command runs on in.
fn said_shell(result: &str) -> Option<&str> {
    let (_, after) = result.split_once("shellId: ")?;
    let id = after
        .split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '-' || ch == '_'))
        .next()?;
    (!id.is_empty()).then_some(id)
}

/// The command's own output in a shell tool's `result`: without the tool's last line, which
/// says how the command ended (`<exited with exit code 1>`) or that it runs on
/// (`<shellId: 4 is still running>`).
fn command_output(result: &str) -> &str {
    let result = result.trim_end();
    let (output, last) = result.rsplit_once('\n').unwrap_or(("", result));
    let says_how = exit_code(last).is_some() || said_shell(last).is_some();
    if last.starts_with('<') && last.ends_with('>') && says_how {
        output
    } else {
        result
    }
}

/// What the command printed, by a shell tool's `result`, which `said` this to the model. Of an
/// output too long for the model, `result` has only the start, so this is the end of the file
/// the CLI saved it in, in `folder` ([`ActivityEvents::outputs`]): none when that can't be read
/// or Proofkin cut the output ([`was_cut`]), as the start isn't why a command failed. Of a
/// command that `failed`, the runtime's sandbox text is taken out, and this says if it was there.
fn shell_output(
    result: &Value,
    said: &str,
    folder: Option<&Path>,
    failed: bool,
) -> (Option<String>, bool) {
    let detailed = result["detailedContent"].as_str();
    let without = |text: &str| recognize(text, failed, None).map(|found| found.output);
    let (own, own_detailed) = (without(said), detailed.and_then(without));
    let noticed = own.is_some() || own_detailed.is_some();
    let own = command_output(own.as_deref().unwrap_or(said));
    if was_cut(own) {
        return (None, noticed);
    }
    let saved = |said: &str, detailed: Option<&str>| {
        let end = |text: &str| {
            let (path, start) = saved_in(text)?;
            Some(saved_end(path, start, folder))
        };
        end(said).or_else(|| detailed.map(command_output).and_then(end))
    };
    let output = match saved(own, own_detailed.as_deref().or(detailed)) {
        // The file can have the text too, in the start that the note shows.
        Some(None) if noticed => saved(command_output(said), detailed).flatten(),
        Some(end) => end,
        None => Some(own.to_owned()),
    };
    (output, noticed)
}

/// The file that the CLI says it saved an output in, with the output's start, when `text` has
/// only that: a preview after the CLI's note (`content`), or cut with the note at its end
/// (`detailedContent`).
fn saved_in(text: &str) -> Option<(&str, Option<&str>)> {
    if let Some(note) = text
        .trim_start()
        .strip_prefix("Output too large to read at once")
    {
        let path = note.lines().next()?.split_once("Saved to: ")?.1;
        let preview = note.split_once("\nPreview (first ");
        let start = preview.and_then(|(_, preview)| preview.split_once(":\n"));
        return Some((path, start.map(|(_, start)| start)));
    }
    let (start, note) = text.trim_end().split_at(text.rfind("[Truncated")?);
    let path = note
        .strip_suffix(']')?
        .split_once("temporarily saved to ")?
        .1;
    Some((path, Some(start.trim_end())))
}

/// How much of a saved output's start the CLI's note shows at least, in UTF-16 units.
const SAVED_START: usize = 500;

/// Opens `path` to read it. A link is opened itself, not what it points to, and is then no file. A
/// FIFO doesn't block.
fn open_unfollowed(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    options.open(path)
}

/// Opens the file `name` in `folder`, neither of them through a link. The model may write in the
/// workspace while this runs, so the file is opened in the very folder that was checked.
#[cfg(unix)]
fn open_in(folder: &Path, name: &str) -> Option<std::fs::File> {
    use std::os::fd::{AsRawFd, FromRawFd};
    let folder = open_unfollowed(folder).ok()?;
    if !folder.metadata().ok()?.is_dir() {
        return None;
    }
    let name = std::ffi::CString::new(name).ok()?;
    let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
    // SAFETY: `folder` is open and `name` ends in a NUL; both outlive the call.
    let file = unsafe { libc::openat(folder.as_raw_fd(), name.as_ptr(), flags) };
    // SAFETY: the descriptor was just opened, and nothing else owns it.
    (file >= 0).then(|| unsafe { std::fs::File::from_raw_fd(file) })
}

#[cfg(windows)]
fn open_in(folder: &Path, name: &str) -> Option<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_SHARE_READ_WRITE: u32 = 0x3;
    // Not shared for deletion, the folder can't be moved or replaced while it is open.
    let held = std::fs::File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(folder)
        .ok()?;
    if !held.metadata().ok()?.is_dir() {
        return None;
    }
    open_unfollowed(&folder.join(name)).ok()
}

/// The end of the output that the CLI saved in `path`, which starts with `start`. A command can
/// print the CLI's note too, so only a file named as the CLI's, in the `folder` it saves them in,
/// is read, and none without one. The name doesn't say whose output it is, so the file must also
/// start as the note shows, which a command can only print of a file it could read itself.
fn saved_end(path: &str, start: Option<&str>, folder: Option<&Path>) -> Option<String> {
    use std::io::{Read, Seek};
    /// How many bytes of it are read at once: more than [`OUTPUT_END`].
    const SAVED_PART: u64 = 1024 * 1024;
    let name = Path::new(path.trim()).file_name()?.to_str()?;
    let start = start.filter(|start| start.encode_utf16().count() >= SAVED_START)?;
    if !name.contains(SAVED_OUTPUT) {
        return None;
    }
    let mut file = open_in(folder?, name)?;
    let found = file.metadata().ok()?;
    if !found.is_file() {
        return None;
    }
    let mut starts = vec![0; start.len()];
    file.read_exact(&mut starts).ok()?;
    if starts != start.as_bytes() {
        return None;
    }
    file.rewind().ok()?;
    // All of it is read, as a private key can start long before the end. The first part is the
    // short one, so that no character in the end that is kept is split between two parts.
    let mut left = found.len();
    let mut end = String::new();
    while left > 0 {
        let part = match left % SAVED_PART {
            0 => SAVED_PART,
            short => short,
        };
        let mut bytes = Vec::new();
        file.by_ref().take(part).read_to_end(&mut bytes).ok()?;
        end.push_str(&String::from_utf8_lossy(&bytes));
        end = crate::step_activity::without_codes(&end);
        end = end[crate::redact::end_of(&end, OUTPUT_END)].to_owned();
        left -= part;
    }
    Some(end)
}

/// Logs how `command` ended in the attempt's log: by its exit code when it says one. When it
/// failed, its line keeps the whole command and why (#4447), as `said`: the end of its output,
/// or the tool's error when the call itself failed or was refused. With it comes whether the
/// runtime's sandbox text was taken out of it.
fn command_ended(
    activity: &ActivityReporter,
    command: &str,
    ok: bool,
    code: Option<i64>,
    (said, noticed): (Option<String>, bool),
) {
    use crate::step_activity::{EventKind, Failure};
    let ran = format!("ran `{}`", logged_command(command));
    if ok {
        activity.log(EventKind::Command, Some(true), &format!("{ran}: ok"));
        return;
    }
    let mut failure = Failure {
        command: Some(command.to_owned()),
        exit_code: code,
        ..Failure::default()
    };
    let how = match code {
        Some(code) => {
            failure.output = said;
            format!("failed (exit code {code})")
        }
        None => {
            failure.error = said;
            "failed".to_owned()
        }
    };
    activity.log_failed_command(&format!("{ran}: {how}"), failure, noticed);
}

impl ActivityEvents {
    /// Logs the event of type `kind` with `data` in the attempt's log, when it is a key one:
    /// a file edited, a command run and how it ended, the model's check and its result, a tool
    /// that failed (#2783).
    fn log(
        &mut self,
        activity: &ActivityReporter,
        workspace: &Workspace,
        kind: &str,
        data: &Value,
    ) {
        let relative = |path: &str| match workspace.relative(path) {
            Ok(path) => path
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/"),
            // A path elsewhere on its machine is named by its file only.
            Err(_) => {
                let name = Path::new(path).file_name().unwrap_or_default();
                format!("{} (outside the workspace)", name.to_string_lossy())
            }
        };
        let id = data["toolCallId"].as_str().unwrap_or_default();
        match kind {
            "tool.execution_start" => {
                let tool = data["toolName"].as_str().unwrap_or_default();
                let builtin = data["mcpServerName"].is_null();
                if is_run_check(data) {
                    return;
                }
                if builtin && WRITE_TOOLS.contains(&tool) {
                    let args = &data["arguments"];
                    let edits = if tool == PATCH_TOOL {
                        patch_counts(&patch_text(args))
                    } else {
                        let path = args["path"].as_str().unwrap_or_default().to_owned();
                        let (added, removed) = if tool == "create" {
                            (line_count(args["file_text"].as_str()), 0)
                        } else {
                            (
                                line_count(args["new_str"].as_str()),
                                line_count(args["old_str"].as_str()),
                            )
                        };
                        vec![(path, added, removed)]
                    };
                    let verb = if tool == "create" {
                        "created"
                    } else {
                        "edited"
                    };
                    let lines = edits
                        .into_iter()
                        .map(|(path, added, removed)| {
                            format!("{verb} {} (+{added}/−{removed})", relative(&path))
                        })
                        .collect();
                    self.edits.insert(id.to_owned(), (tool.to_owned(), lines));
                } else if builtin && matches!(tool, "powershell" | "bash") {
                    let args = &data["arguments"];
                    let command = args["command"].as_str().unwrap_or_default();
                    let shell = args["shellId"].as_str().map(str::to_owned);
                    self.commands
                        .insert(id.to_owned(), (command.to_owned(), shell));
                } else if !tool.is_empty() {
                    if builtin
                        && matches!(
                            tool,
                            "read_powershell" | "read_bash" | "stop_powershell" | "stop_bash"
                        )
                        && let Some(shell) = data["arguments"]["shellId"].as_str()
                    {
                        let stop = tool.starts_with("stop_");
                        self.reads.insert(id.to_owned(), (stop, shell.to_owned()));
                    }
                    let name = match data["mcpServerName"].as_str() {
                        Some(server) => format!("{server}/{tool}"),
                        None => tool.to_owned(),
                    };
                    self.tools.insert(id.to_owned(), name);
                }
            }
            "tool.execution_complete" if was_skipped(data) => {
                self.reads.remove(id);
                let call = if let Some((command, _)) = self.commands.remove(id) {
                    Some(format!("command `{}`", logged_command(&command)))
                } else {
                    let edit = self.edits.remove(id).map(|(tool, _)| tool);
                    edit.or_else(|| self.tools.remove(id))
                        .map(|tool| format!("tool {tool}"))
                };
                if let Some(call) = call {
                    log_skipped(activity, &call);
                }
            }
            "tool.execution_complete" => {
                use crate::step_activity::EventKind;
                let success = data["success"].as_bool();
                let said = said_text(&data["result"]).or_else(|| said_text(&data["error"]));
                let why = || {
                    said_text(&data["error"])
                        .or(said)
                        .and_then(|why| why.lines().next())
                        .unwrap_or("no reason given")
                };
                if let Some((tool, lines)) = self.edits.remove(id) {
                    if success == Some(false) {
                        let text = format!("tool {tool} failed: {}", why());
                        activity.log(EventKind::Tool, Some(false), &text);
                    } else {
                        for line in lines {
                            activity.log(EventKind::Edit, None, &line);
                        }
                    }
                } else if let Some((command, shell)) = self.commands.remove(id) {
                    let code = said.and_then(exit_code);
                    // Run on in the background, it ends when a read of its shell says so.
                    if code.is_none()
                        && success != Some(false)
                        && let Some(shell) = shell.as_deref().or_else(|| said.and_then(said_shell))
                    {
                        let said = said.unwrap_or_default();
                        let folder = self.outputs.as_deref();
                        let (said, _) = shell_output(&data["result"], said, folder, false);
                        let mut output = ReadOutput::default();
                        output.add(&said.unwrap_or_default());
                        self.shells
                            .insert(shell.to_owned(), Background { command, output });
                    } else {
                        let ok = code.map_or(success != Some(false), |code| code == 0);
                        let error = said_text(&data["error"]).filter(|_| code.is_none());
                        // Only a failed command's output is kept: a long one's file is slow to read.
                        let said = match (error, said) {
                            _ if ok => (None, false),
                            (Some(error), _) => (Some(error.to_owned()), false),
                            (None, Some(said)) => {
                                let folder = self.outputs.as_deref();
                                shell_output(&data["result"], said, folder, true)
                            }
                            (None, None) => (None, false),
                        };
                        command_ended(activity, &command, ok, code, said);
                    }
                } else {
                    if let Some((stop, shell)) = self.reads.remove(id)
                        && success != Some(false)
                        && let Some(Background { command, output }) = self.shells.get_mut(&shell)
                    {
                        let code = said.and_then(exit_code);
                        let mut noticed = false;
                        // Not read once the command ended well or was stopped: it isn't kept then.
                        if code.map_or(!stop, |code| code != 0) {
                            // After output that can't be read, the earlier one isn't the end.
                            let said = said.unwrap_or_default();
                            let (folder, failed) = (self.outputs.as_deref(), code.is_some());
                            let more;
                            (more, noticed) = shell_output(&data["result"], said, folder, failed);
                            match more {
                                Some(more) => output.add(&more),
                                None => *output = ReadOutput::default(),
                            }
                        }
                        if code.is_some() {
                            let ok = code == Some(0);
                            let said = std::mem::take(&mut output.text);
                            command_ended(activity, command, ok, code, (Some(said), noticed));
                        } else if stop {
                            let text = format!("ran `{}`: stopped", logged_command(command));
                            activity.log(EventKind::Command, None, &text);
                        }
                        if code.is_some() || stop {
                            self.shells.remove(&shell);
                        }
                    }
                    if let Some(tool) = self.tools.remove(id)
                        && success == Some(false)
                    {
                        let text = format!("tool {tool} failed: {}", why());
                        activity.log(EventKind::Tool, Some(false), &text);
                    }
                }
            }
            _ => {}
        }
    }

    /// The timeout the tool call that starts with `data` has of its own: a `run_check`'s, or
    /// its MCP server's. The CLI's own tools have none: a shell's `initial_wait` only says when
    /// its command goes on in the background.
    fn own_timeout(&self, data: &Value) -> CallTimeout {
        if is_run_check(data) {
            let server = self.mcp.get(crate::checks_mcp::SERVER);
            return CallTimeout::Check(server.and_then(crate::checks_mcp::phases_of));
        }
        data["mcpServerName"]
            .as_str()
            .and_then(|session| {
                self.mcp
                    .iter()
                    .find(|(name, _)| session_server(name) == session)
            })
            .and_then(|(_, server)| server.timeout_secs)
            .map_or(CallTimeout::Unlimited, |secs| {
                CallTimeout::Within(Duration::from_secs(secs))
            })
    }

    fn note(
        &mut self,
        activity: &ActivityReporter,
        workspace: &Workspace,
        kind: &str,
        data: &Value,
    ) {
        match (kind, data["toolCallId"].as_str()) {
            ("tool.execution_start", Some(id)) => {
                activity.call_started(id, self.own_timeout(data));
            }
            ("tool.execution_complete", Some(id)) => activity.call_ended(id),
            _ => {}
        }
        let message = if kind == "assistant.message" {
            data["content"].as_str()
        } else {
            None
        };
        let mut checked = None;
        activity.record(message, |summary| match kind {
            "tool.execution_start" => {
                summary.tool_calls += 1;
                if is_run_check(data) {
                    if let (Some(id), Some(name)) = (
                        data["toolCallId"].as_str(),
                        data["arguments"]["name"].as_str(),
                    ) {
                        self.checks.insert(id.to_owned(), summary.checks.len());
                        summary.checks.push(ActivityCheck {
                            name: name.to_owned(),
                            status: ActivityCheckStatus::Running,
                        });
                    }
                } else if data["mcpServerName"].is_null()
                    && let Some(tool) = data["toolName"]
                        .as_str()
                        .filter(|tool| WRITE_TOOLS.contains(tool))
                {
                    summary.edits += 1;
                    let paths = if tool == PATCH_TOOL {
                        patch_paths(&patch_text(&data["arguments"])).unwrap_or_default()
                    } else {
                        data["arguments"]["path"]
                            .as_str()
                            .map(str::to_owned)
                            .into_iter()
                            .collect()
                    };
                    for path in paths {
                        let Ok(path) = workspace.relative(&path) else {
                            continue;
                        };
                        let path = path
                            .to_string_lossy()
                            .replace(std::path::MAIN_SEPARATOR, "/");
                        let path = crate::redact::redact(&path).0;
                        if !summary.files.contains(&path) {
                            summary.files.push(path);
                        }
                    }
                }
            }
            "tool.execution_complete" => {
                if let Some(index) = data["toolCallId"]
                    .as_str()
                    .and_then(|id| self.checks.remove(id))
                {
                    let check = &mut summary.checks[index];
                    check.status = check_status(&data["result"], &check.name);
                    checked = Some((check.name.clone(), check.status));
                }
            }
            _ => {}
        });
        if let Some((name, _)) = checked.as_ref().filter(|_| was_skipped(data)) {
            log_skipped(activity, &format!("the model's check {name}"));
        } else if let Some((name, status)) = checked {
            let (ok, how) = match status {
                ActivityCheckStatus::Passed => (Some(true), "passed"),
                ActivityCheckStatus::Failed => (Some(false), "failed"),
                _ => (None, "gave no result"),
            };
            activity.log(
                crate::step_activity::EventKind::Check,
                ok,
                &format!("the model's check {name} {how}"),
            );
        }
        self.log(activity, workspace, kind, data);
    }
}

fn check_status(result: &Value, name: &str) -> ActivityCheckStatus {
    fn result_text(value: &Value) -> Option<&str> {
        match value {
            Value::String(text) => Some(text),
            Value::Array(items) => items.iter().find_map(result_text),
            Value::Object(fields) => ["content", "textResultForLlm", "text"]
                .iter()
                .find_map(|key| fields.get(*key).and_then(result_text)),
            _ => None,
        }
    }
    let text = result_text(result).unwrap_or_default().trim_start();
    // The complete event's result can already have passed through the MCP spotlight hook.
    let line = text
        .lines()
        .nth(usize::from(text.starts_with("<external_content ")));
    let prefix = format!("check {name} ");
    match line
        .and_then(|line| line.strip_prefix(&prefix))
        .and_then(|rest| rest.split_whitespace().next())
    {
        Some("passed") => ActivityCheckStatus::Passed,
        Some("failed") => ActivityCheckStatus::Failed,
        _ => ActivityCheckStatus::NoResult,
    }
}

/// The model's `run_check` calls in progress (by `toolCallId`) and when each started, from
/// the session's events: a run's hour doesn't count the time its model waits for its own
/// checks (#385).
#[derive(Default)]
struct CheckCalls(BTreeMap<String, Instant>);

impl CheckCalls {
    /// Notes a session event of type `kind` with `data`, seen at `now`: a call of the checks
    /// server's `run_check` starts, or a tool call ends.
    fn note(&mut self, kind: &str, data: &Value, now: Instant) {
        let Some(id) = data["toolCallId"].as_str() else {
            return;
        };
        match kind {
            "tool.execution_start" if is_run_check(data) => {
                self.0.insert(id.to_owned(), now);
            }
            "tool.execution_complete" => {
                self.0.remove(id);
            }
            _ => {}
        }
    }

    /// Whether the model waits for one of its checks at `now`: a call is in progress that
    /// started less than the longest its MCP client waits for one ago. So a call whose end
    /// the watcher missed (its subscription lagged) can't pause the hour for longer.
    fn waiting(&self, now: Instant) -> bool {
        let longest = crate::checks_mcp::CALL_TIMEOUT;
        self.0
            .values()
            .any(|&started| now.saturating_duration_since(started) < longest)
    }
}

/// Stops a background task when dropped.
struct AbortTaskOnDrop(tokio::task::JoinHandle<()>);

/// Removes the model's temp folder ([`temp_folder`]) when dropped, unless it was there
/// before: what the model's tools left there isn't part of its work.
struct TempFolderGuard(Option<PathBuf>);

impl TempFolderGuard {
    fn new(folder: PathBuf) -> Self {
        // A link that leads nowhere is there too.
        let missing = std::fs::symlink_metadata(&folder).is_err();
        Self(missing.then_some(folder))
    }
}

impl Drop for TempFolderGuard {
    fn drop(&mut self) {
        if let Some(folder) = &self.0 {
            let _ = std::fs::remove_dir_all(folder);
        }
    }
}

impl Drop for AbortTaskOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Aborts and disconnects a Copilot session whose task future was dropped, and has its
/// permission handler refuse whatever it still asks for, as one that is frozen can't be aborted.
/// A CLI that doesn't answer is marked `frozen`, so later runs get another one.
struct AbortOnDrop {
    session: Option<Arc<Session>>,
    frozen: Arc<AtomicBool>,
    policy: Arc<AccessPolicy>,
    /// Told what stops the session, to wait for it.
    activity: Option<ActivityReporter>,
    /// Goes once the session stopped, as its CLI may save an output until then.
    outputs: Option<PrivateOutputs>,
}

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        let Some(session) = self.session.take() else {
            return;
        };
        self.policy
            .closed
            .store(true, std::sync::atomic::Ordering::SeqCst);
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let (frozen, outputs) = (self.frozen.clone(), self.outputs.take());
            let stop = runtime.spawn(async move {
                let _outputs = outputs;
                let stopped = async {
                    let aborted = session.abort().await;
                    let _ = session.disconnect().await;
                    !aborted.is_err_and(|error| error.is_transport_failure())
                };
                if crate::awake::timeout(ABORT_WAIT, stopped).await == Some(true) {
                    eprintln!("  copilot: task cancelled, session aborted");
                } else {
                    frozen.store(true, Ordering::SeqCst);
                    eprintln!("  copilot: task cancelled, its session doesn't answer");
                }
            });
            if let Some(activity) = &self.activity {
                activity.stopping(stop);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::permissions::refusal;
    use super::*;
    use copilot_sdk::types::PermissionRequestKind::*;
    use serde_json::json;

    #[test]
    fn an_explicit_chat_effort_is_not_fitted_to_a_copilot_model() {
        let low = ["low".to_owned()];
        assert_eq!(
            session_effort("high", "model-a", Some(&low), true)
                .unwrap_err()
                .to_string(),
            "high isn't supported by model-a"
        );
        assert!(session_effort("high", "model-b", Some(&[]), true).is_err());
        assert_eq!(
            session_effort("high", "model-a", Some(&low), false)
                .unwrap()
                .as_deref(),
            Some("low"),
            "default and task behavior is unchanged"
        );
        assert_eq!(
            session_effort("high", "unlisted", None, true)
                .unwrap()
                .as_deref(),
            Some("high"),
            "let the CLI take or refuse the exact effort when support isn't known"
        );
    }

    pub(super) fn workspace() -> (tempfile::TempDir, Workspace) {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::new(dir.path()).unwrap();
        (dir, ws)
    }

    #[test]
    fn tools_grow_with_access() {
        let read = available_tools(Access::ReadOnly);
        assert_eq!(read, ["view", "glob", "grep"]);
        let write = available_tools(Access::WorkspaceWrite);
        assert!(write.contains(&"edit") && !write.contains(&"powershell"));
        let full = available_tools(Access::Full);
        assert!(full.contains(&"powershell") && full.contains(&"bash"));
        for access in [Access::ReadOnly, Access::WorkspaceWrite, Access::Full] {
            for tool in ["web_fetch", "task", "skill", "write_agent"] {
                assert!(!available_tools(access).contains(&tool));
            }
        }
    }

    #[test]
    fn apply_patch_is_offered_wherever_edit_is_and_never_at_read_only() {
        // The tools don't depend on the model: GPT models' apply_patch comes with edit.
        let read = available_tools(Access::ReadOnly);
        for tool in ["create", "edit", "apply_patch"] {
            assert!(!read.contains(&tool), "{tool} offered at read-only");
            for access in [Access::WorkspaceWrite, Access::Full] {
                assert!(
                    available_tools(access).contains(&tool),
                    "{tool} not offered at {access}"
                );
            }
        }
    }

    /// `apply_patch`'s arguments, with the patch `body` between its begin and end lines.
    pub(super) fn patch_args(body: &str) -> Value {
        json!({ "input": format!("*** Begin Patch\n{body}\n*** End Patch\n") })
    }

    #[test]
    fn a_chat_questions_model_is_told_it_has_no_tools_instead_of_the_clis_system_message() {
        let question = with_question_rules(CreateSessionOptions::default(), true, false, false);
        let system = question
            .system_message
            .expect("a question's own system message");
        assert_eq!(system.mode.as_deref(), Some("replace"));
        let text = system.content.unwrap_or_default();
        assert!(
            text.contains("no tools") && text.contains("tool calls"),
            "{text}"
        );
        // An ordinary task keeps the CLI's system message, with its tools.
        let task = with_question_rules(CreateSessionOptions::default(), false, false, false);
        assert!(task.system_message.is_none());
    }

    #[test]
    fn a_chat_question_with_work_iq_is_told_to_use_only_read_only_work_iq_tools() {
        let question = with_question_rules(CreateSessionOptions::default(), true, true, false);
        let system = question
            .system_message
            .expect("a question's own system message");
        assert_eq!(system.mode.as_deref(), Some("replace"));
        let text = system.content.unwrap_or_default();
        assert!(
            text.contains("read-only Work IQ tools") && text.contains("no other tools"),
            "{text}"
        );
    }

    /// Issue #2757: Work IQ's CLI runs a few reads side by side, so a question's model is told
    /// to request lookups that don't depend on each other in one turn, and to look up only
    /// what the question needs, with or without the recall tool.
    #[test]
    fn a_chat_question_with_work_iq_is_told_to_request_independent_lookups_together() {
        for recall in [false, true] {
            let question = with_question_rules(CreateSessionOptions::default(), true, true, recall);
            let text = question.system_message.unwrap().content.unwrap_or_default();
            assert!(
                text.contains("Look up only what the question needs")
                    && text.contains("don't depend on each other")
                    && text.contains("request them together in one turn"),
                "{text}"
            );
        }
        let plain = with_question_rules(CreateSessionOptions::default(), true, false, false);
        let text = plain.system_message.unwrap().content.unwrap_or_default();
        assert!(!text.contains("together"), "{text}");
    }

    /// Issue #1533: a full-access task, whose shell commands get the model's temp folder, is
    /// told first in its instructions, after the rule for external content, that Proofkin makes
    /// the folder and removes it, so that its model neither deletes it nor reports it as its
    /// change. A read-only or workspace-write task, whose commands get no temp folder, isn't
    /// told, nor is a chat question.
    #[test]
    fn only_a_task_whose_shell_gets_the_temp_folder_is_told_not_to_delete_it() {
        let (dir, ws) = workspace();
        let note = "Proofkin points `TMP` and `TEMP` at `.proofkin-tmp` in the workspace before \
                    each shell command and removes the folder when the run ends; they are set for \
                    you: don't set them. Don't delete the folder, and don't report it as your \
                    change. Your Copilot session folder, with its `plan.md` and `files`, can't be \
                    reached from your shell or file tools: keep your files in the workspace's \
                    `.proofkin-tmp` instead. Shell commands run without network \
                    access or your owner's sign-ins, so don't try `gh`, downloads or \
                    `Get-CimInstance` in them. `read_powershell` waits 600 \
                    seconds at most.";
        let rule = crate::boundary::DIRECTIVE;
        let ruled = format!("{rule}Fix the build.");
        let command = json!({ "command": "cargo build", "description": "Build" });
        for access in [Access::ReadOnly, Access::WorkspaceWrite, Access::Full] {
            let temp = shell_temp(access, false, dir.path());
            let hooks = TaskHooks {
                access,
                workspace: ws.clone(),
                mcp: BTreeMap::new(),
                temp: temp.clone(),
                cuts_outputs: false,
            };
            let prefixed = ["powershell", "bash"].map(|shell| {
                hooks
                    .before_tool(shell, &command)
                    .and_then(|o| o.modified_args)
            });
            let told = |prompt| task_instructions(prompt, temp.is_some(), false, true, false);
            let (plain, after_rule) = (told("Fix the build."), told(&ruled));
            if access == Access::Full {
                assert_eq!(temp, Some(temp_folder(dir.path())));
                assert!(prefixed.iter().all(Option::is_some), "{prefixed:?}");
                let notes = format!("{note}\n\n{}", sandbox_notice_note(false));
                assert_eq!(plain, format!("{notes}\n\nFix the build."));
                assert_eq!(after_rule, format!("{rule}{notes}\n\nFix the build."));
            } else {
                assert_eq!(temp, None, "{access}");
                assert_eq!(prefixed, [None, None], "{access}");
                assert_eq!(plain, "Fix the build.", "{access}");
                assert_eq!(after_rule, ruled, "{access}");
            }
        }
        let question = shell_temp(Access::Full, true, dir.path());
        assert_eq!(question, None, "a chat question's model has no shell");
    }

    /// `prompt`, as a full-access task's model gets it, says before the task that the session
    /// folder can't be reached and where files go instead (#5151).
    fn says_where_files_go(prompt: &str, task: &str) {
        let (dir, _) = workspace();
        let temp = shell_temp(Access::Full, false, dir.path());
        let told = task_instructions(prompt, temp.is_some(), cfg!(windows), true, true);
        let says = "Your Copilot session folder, with its `plan.md` and `files`, can't be reached \
                    from your shell or file tools: keep your files in the workspace's \
                    `.proofkin-tmp` instead.";
        let rule = crate::boundary::DIRECTIVE;
        assert_eq!(told.starts_with(rule), prompt.starts_with(rule), "{told}");
        assert_eq!(told.matches(says).count(), 1, "{told}");
        assert!(told.find(says) < told.find(task), "{told}");
        assert!(told.contains(task), "{told}");
    }

    #[test]
    fn a_step_is_told_to_keep_its_files_out_of_the_session_folder() {
        let plan = crate::plan::Plan::parse("a @w:app Fix the build.").unwrap();
        let prompt = crate::plan::step_prompt(&plan.steps[0], &[]);
        says_where_files_go(&prompt, "Fix the build.");
    }

    #[test]
    fn a_review_round_is_told_to_keep_its_files_out_of_the_session_folder() {
        let prompt = crate::pulls::reviews::prompt(&[], "Run the checks.", true, None);
        says_where_files_go(&prompt, "## Pull request review comments");
    }

    #[test]
    fn a_ci_fix_is_told_to_keep_its_files_out_of_the_session_folder() {
        let log = crate::pulls::CiLog::read("test failed", "the failed job's log", 1);
        let check = crate::pulls::FailedCheck::named("test");
        let prompt = check.prompt(&log, &[], "Run the checks.");
        says_where_files_go(&prompt, "## Fix a failing pull request check");
    }

    /// Issue #4895: the CLI calls the shell `powershell` on Windows, whichever it starts.
    #[test]
    fn only_a_task_with_a_shell_on_windows_is_told_that_its_shell_is_powershell_7() {
        let says = "Your shell is PowerShell 7 (`pwsh`), not Windows PowerShell 5.1";
        let rule = crate::boundary::DIRECTIVE;
        let ruled = format!("{rule}Fix the build.");
        let told = task_instructions(&ruled, true, true, true, false);
        assert!(told.starts_with(rule) && told.contains(says), "{told}");
        assert!(told.ends_with("\n\nFix the build."), "{told}");
        assert!(!task_instructions(&ruled, true, false, true, false).contains(says));
        let no_shell = task_instructions(&ruled, false, true, true, false);
        assert_eq!(no_shell, ruled);
    }

    /// Issue #4894.
    #[test]
    fn a_task_whose_windows_shell_has_no_python_is_told_so_once_and_no_other_is() {
        let says = "Python can't run in your shell here; use PowerShell 7";
        let told = |shell, windows, python| {
            let told = task_instructions("Fix the build.", shell, windows, python, true);
            assert!(!told.contains("Node.js"), "it may be missing too: {told}");
            told.matches(says).count()
        };
        assert_eq!(told(true, true, false), 1);
        assert_eq!(told(true, true, true), 0, "it runs");
        assert_eq!(told(true, false, false), 0, "Linux and macOS");
        assert_eq!(told(false, true, false), 0, "no shell");
    }

    /// The sandbox of a CLI that starts on this machine now.
    fn offline(outputs: Option<&Path>) -> SandboxConfig {
        sandbox_config(true, outputs, &BuildTools::from_env())
    }

    #[test]
    fn a_tasks_session_options_carry_its_tools_policy_sandbox_hooks_servers_and_models() {
        let (dir, ws) = workspace();
        let docs = McpServer::remote("http://127.0.0.1:1234/mcp", false);
        let mcp = BTreeMap::from([("docs".to_owned(), docs)]);
        let none = BTreeMap::new();
        let policy = |access, question_only, mcp: &BTreeMap<String, McpServer>| {
            Arc::new(AccessPolicy {
                question_only,
                access,
                workspace: ws.clone(),
                mcp: mcp.clone(),
                temp: None,
                cuts_outputs: false,
                closed: Default::default(),
            })
        };
        let strings = |tools: Vec<&str>| tools.into_iter().map(String::from).collect::<Vec<_>>();
        let mut task = LlmTask::new(crate::llm::Provider::Copilot, "fix it");
        task.model = Some("gpt-5.5".to_owned());
        let allowed = ["gpt-5.5".to_owned(), "claude-sonnet-5.5".to_owned()];
        let full = policy(Access::Full, false, &mcp);
        let high = Some("high");
        let full = session_options(&task, dir.path(), &full, &allowed, &offline, high, None);
        let mut tools = strings(available_tools(Access::Full));
        tools.extend(mcp_tool_allowlist(&mcp));
        assert_eq!(full.working_directory.as_deref(), Some(dir.path()));
        assert_eq!(full.tools.available_tools, Some(tools));
        assert!(full.permissions.on_request.is_some());
        let sandbox = serde_json::to_value(&full.permissions.sandbox).unwrap();
        assert_eq!(sandbox, serde_json::to_value(offline(None)).unwrap());
        // A shared repository's own hooks (.github/hooks/) never run; the task's own do.
        assert_eq!(full.hooks.enable_repository_hooks, Some(false));
        assert!(full.hooks.handlers.is_some());
        let servers = serde_json::to_value(&full.mcp.servers).unwrap();
        let task_servers = serde_json::to_value(mcp_servers(&mcp)).unwrap();
        assert_eq!(servers, task_servers);
        assert_eq!(full.model.as_deref(), Some("gpt-5.5"));
        assert_eq!(full.policy.allowed_models, Some(allowed.to_vec()));
        assert_eq!(full.inference.reasoning_effort.as_deref(), Some("high"));

        // Read-only, with no MCP servers, model, model list or effort: no sandbox and no hooks,
        // and still none of the repository's.
        task.model = None;
        let read = policy(Access::ReadOnly, false, &none);
        let read = session_options(&task, dir.path(), &read, &[], &offline, None, None);
        assert_eq!(
            read.tools.available_tools,
            Some(strings(vec!["view", "glob", "grep"]))
        );
        assert!(read.permissions.on_request.is_some());
        assert!(read.permissions.sandbox.is_none());
        assert_eq!(read.hooks.enable_repository_hooks, Some(false));
        assert!(read.hooks.handlers.is_none());
        assert!(read.mcp.servers.is_none());
        assert!(read.model.is_none());
        assert!(read.policy.allowed_models.is_none());
        assert!(read.inference.reasoning_effort.is_none());

        // Workspace write: patches are checked before they run, outside the OS sandbox.
        let write = policy(Access::WorkspaceWrite, false, &none);
        let write = session_options(&task, dir.path(), &write, &[], &offline, None, None);
        assert!(write.hooks.handlers.is_some());
        assert!(write.permissions.sandbox.is_none());

        // A chat question: none of the built-in tools, only its MCP servers' allowed ones, and
        // their results enveloped.
        task.question_only = true;
        let question = policy(Access::ReadOnly, true, &mcp);
        let question = session_options(&task, dir.path(), &question, &[], &offline, None, None);
        assert_eq!(
            question.tools.available_tools,
            Some(mcp_tool_allowlist(&mcp))
        );
        assert!(question.hooks.handlers.is_some());
        assert_eq!(question.hooks.enable_repository_hooks, Some(false));
        assert!(question.system_message.is_some());
    }

    #[test]
    fn a_sessions_usage_is_its_models_tokens_and_its_premium_requests() {
        use copilot_sdk::session_events::{UsageMetricsModelMetric, UsageMetricsModelMetricUsage};
        let metric = |input, cached, output| UsageMetricsModelMetric {
            usage: UsageMetricsModelMetricUsage {
                input_tokens: input,
                cache_read_tokens: cached,
                output_tokens: output,
                ..Default::default()
            },
            ..Default::default()
        };
        let none = UsageGetMetricsResult::default();
        assert_eq!(
            session_usage(&none),
            None,
            "no model called: none, not zero"
        );
        let metrics = UsageGetMetricsResult {
            model_metrics: [
                ("claude-sonnet-5.5".to_owned(), metric(9_000, 6_000, 400)),
                ("gpt-5-mini".to_owned(), metric(1_000, 0, 100)),
                ("odd".to_owned(), metric(-5, -1, -2)),
            ]
            .into(),
            total_premium_request_cost: 1.33,
            ..Default::default()
        };
        assert_eq!(
            session_usage(&metrics),
            Some(Usage {
                input_tokens: Some(10_000),
                cached_input_tokens: Some(6_000),
                output_tokens: Some(500),
                premium_requests: Some(1.33),
                ..Usage::default()
            })
        );
    }

    /// Issue #1237: a Copilot session asks for the context tier with the largest window
    /// its model offers, as the models list gives the tiers and their sizes (none assumed),
    /// or, for `context=default`, the default tier (the normal one); a model listed without
    /// tiers, or not listed, gets none. The window it ran on is the list's for the tier it
    /// asked for, else the one the session says.
    #[test]
    fn copilot_sessions_ask_for_the_largest_context_tier_the_models_list_gives() {
        let (dir, ws) = workspace();
        let policy = Arc::new(AccessPolicy {
            question_only: false,
            access: Access::ReadOnly,
            workspace: ws,
            mcp: BTreeMap::new(),
            temp: None,
            cuts_outputs: false,
            closed: Default::default(),
        });
        let mut task = LlmTask::new(crate::llm::Provider::Copilot, "fix it");
        task.model = Some("claude-opus-5.5".into());
        let asks_for = |listed: Option<&crate::models::Offered>, context: Option<&str>| {
            let tier = session_tier(context, listed);
            let tier = tier.as_ref().map(|w| w.tier.as_str());
            let options = session_options(&task, dir.path(), &policy, &[], &offline, None, tier);
            options.inference.context_tier
        };
        // As the SDK lists it: the default tier's prompt budget in the model's token prices,
        // the long-context tier's in its own, and the model's most output tokens.
        let opus = crate::models::Offered::from_json(&json!({
            "id": "claude-opus-5.5",
            "capabilities": { "limits": { "max_output_tokens": 32000 } },
            "billing": { "tokenPrices": {
                "inputPrice": 5, "maxPromptTokens": 168000,
                "longContext": { "inputPrice": 10, "maxPromptTokens": 968000 }
            } }
        }))
        .unwrap();
        let opus = Some(&opus);
        assert_eq!(asks_for(opus, Some("max")).as_deref(), Some("long_context"));
        assert_eq!(asks_for(opus, Some("default")).as_deref(), Some("default"));
        assert_eq!(asks_for(opus, None), None, "no window asked for: the CLI's");
        // Names and sizes are the list's, whatever they are.
        let other = crate::models::Offered::from_json(&json!({
            "id": "o9",
            "billing": { "tokenPrices": {
                "maxPromptTokens": 64000,
                "hugeWindow": { "maxPromptTokens": 777777 }
            } }
        }))
        .unwrap();
        assert_eq!(
            asks_for(Some(&other), Some("max")).as_deref(),
            Some("huge_window")
        );
        // A model without tiers, or one the list doesn't have, asks for none.
        let plain = crate::models::Offered::from_json(&json!({
            "id": "gpt-5.5",
            "capabilities": { "limits": { "max_context_window_tokens": 400000 } },
            "billing": { "tokenPrices": { "maxPromptTokens": 272000 } }
        }))
        .unwrap();
        assert_eq!(asks_for(Some(&plain), Some("max")), None);
        assert_eq!(asks_for(Some(&plain), Some("default")), None);
        assert_eq!(asks_for(None, Some("max")), None);

        // The window it ran on: the list's for the tier it asked for, else as the session's
        // own agent says it.
        let long = session_tier(Some("max"), opus);
        let used = window_used(long.as_ref(), Some(968_000)).unwrap();
        assert_eq!(
            (used.tier.as_deref(), used.tokens),
            (Some("long_context"), Some(1_000_000))
        );
        assert_eq!(used.describe().as_deref(), Some("1M context"));
        let info = |limit: u64| json!({ "tokenLimit": limit, "currentTokens": 10 });
        let said = session_window("session.usage_info", false, &info(400_000));
        assert_eq!(said, Some(400_000));
        let plain_said = window_used(None, said).unwrap();
        assert_eq!((plain_said.tier, plain_said.tokens), (None, Some(400_000)));
        assert_eq!(session_window("session.usage_info", true, &info(5)), None);
        assert_eq!(session_window("assistant.usage", false, &info(5)), None);
        assert_eq!(window_used(None, None), None);
    }

    #[test]
    fn the_models_that_answered_come_from_the_agents_own_usage_events() {
        let mut models = Vec::new();
        let usage = |model: &str| json!({ "model": model, "inputTokens": 10 });
        add_usage_model(
            &mut models,
            "assistant.usage",
            false,
            &usage("claude-sonnet-5.5"),
        );
        add_usage_model(
            &mut models,
            "assistant.usage",
            false,
            &usage("claude-sonnet-5.5"),
        );
        add_usage_model(
            &mut models,
            "assistant.message",
            false,
            &usage("not-a-usage"),
        );
        add_usage_model(
            &mut models,
            "assistant.usage",
            true,
            &usage("a-sub-agents-model"),
        );
        add_usage_model(
            &mut models,
            "assistant.usage",
            false,
            &json!({ "model": " " }),
        );
        add_usage_model(&mut models, "assistant.usage", false, &json!({}));
        add_usage_model(&mut models, "assistant.usage", false, &usage("gpt-5.5"));
        assert_eq!(models, ["claude-sonnet-5.5", "gpt-5.5"]);

        // So does the reasoning effort they worked at: the last call's is the result's.
        let mut efforts = Vec::new();
        let at = |effort: &str| json!({ "model": "m", "reasoningEffort": effort });
        add_usage_effort(&mut efforts, "assistant.usage", false, &at("high"));
        add_usage_effort(&mut efforts, "assistant.usage", false, &at("high"));
        add_usage_effort(&mut efforts, "assistant.usage", true, &at("low"));
        add_usage_effort(&mut efforts, "assistant.message", false, &at("low"));
        add_usage_effort(&mut efforts, "assistant.usage", false, &usage("no-effort"));
        add_usage_effort(&mut efforts, "assistant.usage", false, &at("max"));
        assert_eq!(efforts, ["high", "max"]);
        let ran = Ran::new("ok", Some("claude-opus-5.5".into())).with_effort(efforts.pop());
        assert_eq!(
            ran.shown_model().as_deref(),
            Some("claude-opus-5.5 (max reasoning)")
        );
        assert_eq!(
            Ran::new("ok", None)
                .with_effort(Some("turbo".into()))
                .effort,
            None
        );
    }

    #[test]
    fn activity_counts_tools_and_relative_edits_and_tracks_each_checks_result() {
        const START: &str = "tool.execution_start";
        const END: &str = "tool.execution_complete";
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(dir.path()).unwrap();
        let activity = ActivityReporter::default();
        let mut events = ActivityEvents::default();
        let mut note = |kind, data| events.note(&activity, &workspace, kind, &data);
        let absolute = workspace.root().join("src").join("main.rs");
        note(START, json!({"toolName": "view"}));
        note(
            START,
            json!({"toolName": "edit", "arguments": {"path": "src/main.rs"}}),
        );
        note(
            START,
            json!({"toolName": "edit", "arguments": {"path": absolute}}),
        );
        note(
            START,
            json!({"toolName": "create", "arguments": {"path": "new.txt"}}),
        );
        let check = |id, name, server| {
            json!({
                "toolCallId": id, "mcpServerName": server, "mcpToolName": "run_check",
                "arguments": {"name": name}
            })
        };
        note(START, check("other", "doc", "mcp-docs"));
        note(START, check("first", "fmt", "mcp-proofkin-checks"));
        note(START, check("second", "clippy", "mcp-proofkin-checks"));
        note(START, check("third", "claims", "mcp-proofkin-checks"));
        assert_eq!(
            activity.snapshot().checks[0].status,
            ActivityCheckStatus::Running
        );
        note(
            END,
            json!({"toolCallId": "other", "result": {"content": "check doc passed"}}),
        );
        // The MCP tool can complete successfully even though the check failed.
        note(
            END,
            json!({
                "toolCallId": "second", "success": true,
                "result": {"content": "check clippy failed (exit code 1, 0.1 s)"}
            }),
        );
        note(
            END,
            json!({
                "toolCallId": "first", "success": true,
                "result": {"content": [{"type": "text", "text": crate::boundary::wrap(
                    "check", "check fmt passed (exit code 0, 0.1 s)")}]}
            }),
        );
        let summary = activity.snapshot();
        assert_eq!(summary.tool_calls, 8);
        assert_eq!(summary.edits, 3);
        assert_eq!(summary.files, ["src/main.rs", "new.txt"]);
        assert_eq!(
            summary
                .checks
                .iter()
                .map(|check| (check.name.as_str(), check.status))
                .collect::<Vec<_>>(),
            [
                ("fmt", ActivityCheckStatus::Passed),
                ("clippy", ActivityCheckStatus::Failed),
                ("claims", ActivityCheckStatus::Running),
            ]
        );
    }

    /// #4360: how long a silent model's run goes on follows the tool call its events say is in
    /// flight: a check's timeout, its MCP server's, or none for a server without one and for a
    /// shell command, whatever its `initial_wait`.
    #[tokio::test(start_paused = true)]
    async fn a_silent_run_goes_on_for_as_long_as_its_tool_calls_own_timeout_allows() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(dir.path()).unwrap();
        let server = |fields: Value| serde_json::from_value::<McpServer>(fields).unwrap();
        let mcp = BTreeMap::from([
            (
                "docs".to_owned(),
                server(json!({"command": "docs", "timeout_secs": 60})),
            ),
            ("slow".to_owned(), server(json!({"command": "slow"}))),
        ]);
        let minutes = |minutes: u64| Duration::from_secs(minutes * 60);
        for (call, ends) in [
            (
                json!({"toolName": "powershell",
                       "arguments": {"command": "cargo build", "initial_wait": 30}}),
                None,
            ),
            (
                json!({"mcpServerName": session_server("slow"), "mcpToolName": "read"}),
                None,
            ),
            (
                json!({"mcpServerName": session_server("docs"), "mcpToolName": "read"}),
                Some(minutes(1 + 20 + 25)),
            ),
            (
                json!({"mcpServerName": session_server(crate::checks_mcp::SERVER),
                       "mcpToolName": crate::checks_mcp::TOOL, "arguments": {"name": "test"}}),
                Some(minutes(30 + 20 + 25)),
            ),
        ] {
            let activity = ActivityReporter::default();
            let mut events = ActivityEvents {
                mcp: mcp.clone(),
                ..ActivityEvents::default()
            };
            let start = Instant::now();
            let ran = activity
                .during_limited(
                    async {
                        let mut data = call.clone();
                        data["toolCallId"] = json!("call");
                        events.note(&activity, &workspace, "tool.execution_start", &data);
                        tokio::time::sleep(minutes(600)).await;
                        // Once it ends, all silence counts.
                        let end = json!({"toolCallId": "call", "success": true});
                        events.note(&activity, &workspace, "tool.execution_complete", &end);
                        std::future::pending::<Result<()>>().await
                    },
                    |_| {},
                )
                .await;
            assert!(ran.unwrap_err().is::<crate::llm::ModelSilent>(), "{call}");
            let off = start.elapsed().abs_diff(ends.unwrap_or(minutes(625)));
            assert!(off <= Duration::from_secs(10), "{call}: off by {off:?}");
        }
    }

    /// #4360: a silent run's session is told to stop before its attempt ends, so that the next
    /// attempt's never works in the folder with it. A CLI that doesn't answer that is known to
    /// be frozen by then, also without a sleep of the machine, so the next attempt gets another.
    #[tokio::test(start_paused = true)]
    async fn a_silent_copilot_session_is_aborted_before_its_attempt_ends() {
        let workspace = tempfile::tempdir().unwrap();
        for freezes in [false, true] {
            let fake = fake_cli::FakeCli::start(workspace.path().to_owned(), false, Vec::new());
            let mut prompt = fake_cli::FALLS_SILENT.to_owned();
            if freezes {
                prompt += fake_cli::FREEZES;
            }
            let task = LlmTask::new(Provider::Copilot, &prompt);
            let activity = ActivityReporter::default();
            let mcp = BTreeMap::new();
            let run = fake.backend.run(
                &task,
                Access::ReadOnly,
                workspace.path(),
                &mcp,
                &[],
                Some(&activity),
                None,
                None,
            );
            let ended = activity.during_limited(run, |_| {}).await.err().unwrap();
            let why = ended.downcast_ref();
            assert!(
                matches!(why, Some(crate::llm::ModelSilent::Limit)),
                "{ended:#}"
            );
            let calls = fake.calls();
            let at = |method: &str| calls.iter().position(|call| call == method);
            let asked = at("session.sendAndWait").expect("the model was asked");
            assert!(
                at("session.abort").is_some_and(|abort| abort > asked),
                "{calls:?}"
            );
            assert_eq!(fake.backend.is_frozen(), freezes);
        }
    }

    /// #4360: a CLI that is frozen before a run has a session, while it lists the models or
    /// creates the session, ends the run once it answers no ping, and is known to be frozen, so
    /// the next attempt gets another. One that answers pings may take its time.
    #[tokio::test(start_paused = true)]
    async fn a_cli_frozen_before_its_run_has_a_session_ends_the_run_and_a_slow_one_goes_on() {
        let workspace = tempfile::tempdir().unwrap();
        let mcp = BTreeMap::new();
        let run = async |fake: &fake_cli::FakeCli, task: &LlmTask| {
            let start = Instant::now();
            let ran = fake
                .backend
                .run(
                    task,
                    Access::ReadOnly,
                    workspace.path(),
                    &mcp,
                    &[],
                    None,
                    None,
                    None,
                )
                .await;
            (ran, start.elapsed())
        };
        let near = |took: Duration, limit: Duration| took.abs_diff(limit) < PROBE_LIMIT / 2;
        let cli = || fake_cli::FakeCli::start(workspace.path().to_owned(), false, Vec::new());
        let plain = LlmTask::new(Provider::Copilot, "fix it");
        let mut listed = plain.clone();
        listed.model = Some("new".to_owned());
        listed.effort = Some("high".to_owned());
        for (task, asked) in [(&plain, "session.create"), (&listed, "models.list")] {
            let fake = cli();
            fake.freeze();
            let (ran, took) = run(&fake, task).await;
            let error = ran.err().unwrap();
            let why = error.downcast_ref();
            assert!(matches!(why, Some(ModelSilent::NoSession)), "{error:#}");
            assert!(near(took, 2 * PROBE_LIMIT), "{took:?}");
            assert!(fake.backend.is_frozen());
            assert_eq!(fake.calls(), [asked, "ping"]);
        }

        let slow = cli();
        slow.create_after_a_ping();
        let (ran, took) = run(&slow, &plain).await;
        assert_eq!(ran.unwrap().output, "done");
        assert!(near(took, PROBE_LIMIT), "{took:?}");
        assert!(!slow.backend.is_frozen());
    }

    /// #4360: after a sleep, a session is asked for its state, never sent another prompt. One
    /// whose CLI answers, if only that it doesn't know the call, goes on. One whose CLI is
    /// frozen ends, and the attempt that starts over has only what is left of its hour.
    #[tokio::test(start_paused = true)]
    async fn a_sleep_probes_a_copilot_session_without_a_prompt_and_keeps_the_attempts_hour() {
        const HOURS_7: Duration = Duration::from_secs(7 * 60 * 60);
        let minutes = |minutes: u64| Duration::from_secs(minutes * 60);
        let workspace = tempfile::tempdir().unwrap();
        let mcp = BTreeMap::new();
        // Runs `prompt` on a CLI of its own, with a build that keeps silence from counting,
        // and has the machine sleep 10 minutes later if it `sleeps`.
        let run = async |activity: &ActivityReporter, prompt: &str, sleeps: bool| {
            let fake = fake_cli::FakeCli::start(workspace.path().to_owned(), false, Vec::new());
            let task = LlmTask::new(Provider::Copilot, prompt);
            let run = fake.backend.run(
                &task,
                Access::ReadOnly,
                workspace.path(),
                &mcp,
                &[],
                Some(activity),
                None,
                None,
            );
            let around = async {
                tokio::time::sleep(Duration::from_secs(1)).await;
                activity.call_started("build", CallTimeout::Unlimited);
                if sleeps {
                    tokio::time::sleep(minutes(10)).await;
                    tokio::time::advance(HOURS_7).await;
                }
            };
            let run = async { tokio::join!(run, around).0 };
            let start = Instant::now();
            let ended = activity.during_limited(run, |_| {}).await.err().unwrap();
            (ended, start.elapsed(), fake)
        };
        let near = |took: Duration, minutes_awake: u64| {
            took.abs_diff(minutes(minutes_awake)) <= minutes(1)
        };

        let activity = ActivityReporter::default();
        let (ended, took, fake) = run(&activity, fake_cli::FALLS_SILENT, true).await;
        assert!(ended.is::<crate::llm::ModelTimeout>(), "{ended:#}");
        assert!(near(took - HOURS_7, 60), "{took:?}");
        let calls = fake.calls();
        let count = |method: &str| calls.iter().filter(|call| *call == method).count();
        assert_eq!(count("session.metadata.isProcessing"), 1, "{calls:?}");
        assert_eq!(count("session.sendAndWait"), 1, "{calls:?}");
        assert!(!fake.backend.is_frozen());

        let activity = ActivityReporter::default();
        let frozen = format!("{}{}", fake_cli::FALLS_SILENT, fake_cli::FREEZES);
        let (ended, took, fake) = run(&activity, &frozen, true).await;
        assert!(near(took - HOURS_7, 11), "{took:?}");
        assert!(fake.backend.is_frozen());
        assert!(activity.starts_over(&ended), "{ended:#}");
        let (ended, took, _fake) = run(&activity, fake_cli::FALLS_SILENT, false).await;
        assert!(ended.is::<crate::llm::ModelTimeout>(), "{ended:#}");
        assert!(near(took, 49), "{took:?}");
    }

    #[test]
    fn activity_lists_the_files_a_patch_touches() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(dir.path()).unwrap();
        let activity = ActivityReporter::default();
        let mut events = ActivityEvents::default();
        let lib = workspace.root().join("src").join("lib.rs");
        let body = format!(
            "*** Add File: src/new.rs\n+x\n*** Update File: {}\n*** Move to: src/core.rs\n\
             @@\n-a\n+b\n*** Delete File: ../outside.txt",
            lib.display()
        );
        events.note(
            &activity,
            &workspace,
            "tool.execution_start",
            &json!({"toolName": "apply_patch", "arguments": patch_args(&body)}),
        );
        let summary = activity.snapshot();
        assert_eq!((summary.tool_calls, summary.edits), (1, 1));
        assert_eq!(summary.files, ["src/new.rs", "src/lib.rs", "src/core.rs"]);
    }

    /// Issue #2783: a step's activity log keeps one short line for each key event of each round
    /// and attempt, from the model's session events and from the runtime: an edit with its
    /// `+n/−m`, a command and how it ended, a check and its result, a missing or failed tool,
    /// a commit and a push. Its secrets are redacted, each attempt keeps its newest 200 lines
    /// and counts the ones it left out, and the boss keeps it through the round's checks, the
    /// step's end, its agent's restart and a run that resumes it, serving the newest 3 events
    /// and the whole log by round and attempt, each with a line that sums it up.
    #[test]
    fn a_steps_activity_log_keeps_each_rounds_key_events_redacted_capped_and_after_a_restart() {
        use crate::protocol::{Phase, Progress};
        use crate::run_ledger::Ledger;
        use crate::step_activity::{AttemptLog, EventKind, LogLine, MAX_LINES, RunActivity};
        const START: &str = "tool.execution_start";
        const END: &str = "tool.execution_complete";
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(dir.path()).unwrap();
        let runs = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(runs.path(), "run-1", None);
        let secret = format!("ghp_{}", "a".repeat(40));
        // Each progress carries its attempt's log whole, over the wire, and the boss keeps it.
        let report = |phase: Phase, log: &AttemptLog| {
            let sent = Progress {
                log: Some(Box::new(log.snapshot())),
                ..Progress::new(phase, "working")
            };
            let mut got: Progress =
                serde_json::from_str(&serde_json::to_string(&sent).unwrap()).unwrap();
            let log = got.log.take().expect("the progress carries the log");
            ledger.activity().saw("review", Some("worker"), *log);
        };
        let texts = |lines: &[LogLine]| -> Vec<String> {
            lines.iter().map(|line| line.text.clone()).collect()
        };

        // A review round's first attempt, its model at work.
        let first = AttemptLog::new(Some("review round 1 of 3".into()), Some(1));
        let activity = ActivityReporter::logging(first.clone());
        let mut events = ActivityEvents::default();
        let mut note = |kind, data| events.note(&activity, &workspace, kind, &data);
        let lib = workspace.root().join("src").join("lib.rs");
        note(
            START,
            json!({"toolCallId": "e", "toolName": "edit", "arguments": {
                "path": lib, "old_str": "a\nb", "new_str": "a\nb\nc"}}),
        );
        note(
            START,
            json!({"toolCallId": "p", "toolName": "apply_patch", "arguments": patch_args(
                "*** Add File: src/new.rs\n+x\n+y\n*** Update File: README.md\n@@\n-old\n+new")}),
        );
        // An edit is logged once its call succeeded.
        note(END, json!({"toolCallId": "e", "success": true}));
        note(END, json!({"toolCallId": "p", "success": true}));
        note(
            START,
            json!({"toolCallId": "c", "toolName": "powershell", "arguments": {
                "command": format!("cargo test --locked --lib parser; echo {secret}")}}),
        );
        note(
            END,
            json!({"toolCallId": "c", "success": true,
                   "result": {"content": format!("{secret}\n<exited with exit code 101>")}}),
        );
        note(
            START,
            json!({"toolCallId": "k", "mcpServerName": "mcp-proofkin-checks",
                   "mcpToolName": "run_check", "arguments": {"name": "fmt"}}),
        );
        note(
            END,
            json!({"toolCallId": "k", "success": true,
                   "result": {"content": "check fmt passed (exit code 0, 0.1 s)"}}),
        );
        note(START, json!({"toolCallId": "v", "toolName": "view"}));
        note(
            END,
            json!({"toolCallId": "v", "success": false,
                   "error": {"message": "Path does not exist"}}),
        );
        // An edit that failed edited nothing: its tool failed.
        note(
            START,
            json!({"toolCallId": "f", "toolName": "edit", "arguments": {
                "path": lib, "old_str": "gone", "new_str": "here"}}),
        );
        note(
            END,
            json!({"toolCallId": "f", "success": false,
                   "error": {"message": "No match found for old_str"}}),
        );
        // A command run in the background ends when a read of its shell says how.
        note(
            START,
            json!({"toolCallId": "a", "toolName": "bash", "arguments": {
                "command": "cargo build", "mode": "async", "shellId": "b"}}),
        );
        note(
            END,
            json!({"toolCallId": "a", "success": true,
                   "result": {"content": "<command started in background with shellId: b>"}}),
        );
        note(
            START,
            json!({"toolCallId": "r1", "toolName": "read_bash", "arguments": {"shellId": "b"}}),
        );
        note(
            END,
            json!({"toolCallId": "r1", "success": true,
                   "result": {"content": "Compiling x\n<shellId: b is still running>"}}),
        );
        note(
            START,
            json!({"toolCallId": "r2", "toolName": "read_bash", "arguments": {"shellId": "b"}}),
        );
        note(
            END,
            json!({"toolCallId": "r2", "success": true,
                   "result": {"content": "error[E0425]\n<shellId: b completed with exit code 2>"}}),
        );
        report(Phase::Running, &first);
        // Its checks, then its push: the runtime's events, in the log of the same attempt.
        first.push(EventKind::Check, Some(false), "check clippy failed");
        report(Phase::Checking, &first);
        first.push(EventKind::Push, Some(true), "pushed 0123456789ab to fix");
        report(Phase::Checking, &first);

        // Its next attempt's model works without the checks tool, and does much more.
        let second = AttemptLog::new(Some("review round 1 of 3".into()), Some(2));
        second.push(
            EventKind::Tool,
            Some(false),
            "checks tool unavailable: task-checks exited 2 at start",
        );
        for n in 0..250 {
            second.push(
                EventKind::Command,
                Some(true),
                &format!("ran `step {n}`: ok"),
            );
        }
        second.push(
            EventKind::Commit,
            Some(true),
            "committed 0123456789ab on fix (2 files)",
        );
        report(Phase::Committing, &second);

        let check = |activity: &RunActivity| {
            let view = activity.view("review").expect("the step's log is kept");
            let [one, two] = view.rounds.as_slice() else {
                panic!("one log per attempt: {view:?}");
            };
            assert_eq!(
                (one.round.as_deref(), one.attempt, one.peer.as_deref()),
                (Some("review round 1 of 3"), Some(1), Some("worker"))
            );
            assert_eq!(
                texts(&one.lines),
                [
                    "edited src/lib.rs (+3/−2)",
                    "edited src/new.rs (+2/−0)",
                    "edited README.md (+1/−1)",
                    "ran `cargo test --locked --lib parser; echo [REDACTED:github-token]`: \
                     failed (exit code 101)",
                    "the model's check fmt passed",
                    "tool view failed: Path does not exist",
                    "tool edit failed: No match found for old_str",
                    "ran `cargo build`: failed (exit code 2)",
                    "check clippy failed",
                    "pushed 0123456789ab to fix",
                ]
            );
            assert_eq!(
                one.summary,
                "3 edits, 2 commands (2 failed), 2 checks (1 failed), 2 tool problems, pushed"
            );
            assert_eq!(one.left_out, 0);
            // The newest 200 lines are kept, and the 52 before them counted: the missing tool
            // and the first 51 commands.
            assert_eq!(
                (two.attempt, two.lines.len(), two.left_out),
                (Some(2), MAX_LINES, 52)
            );
            assert_eq!(two.lines[0].text, "ran `step 51`: ok");
            assert_eq!(
                two.summary,
                "199 commands, committed; 52 earlier lines left out"
            );
            assert_eq!(
                texts(&view.latest),
                [
                    "ran `step 248`: ok",
                    "ran `step 249`: ok",
                    "committed 0123456789ab on fix (2 files)",
                ]
            );
        };
        // As the step runs, once it ended (its state no longer carries a log), after the boss's
        // agent restarted, and in a run that resumes it.
        check(&ledger.activity());
        let file = std::fs::read_to_string(runs.path().join("run-1").join("activity.json"))
            .expect("kept beside the run's record");
        assert!(!file.contains(&secret), "{file}");
        check(&Ledger::open(runs.path(), "run-1", None).activity());
        check(&Ledger::open(runs.path(), "run-2", Some("run-1")).activity());
        // A log sent again, or an older copy of it, changes nothing.
        report(Phase::Committing, &second);
        check(&ledger.activity());
    }

    /// Issue #4456: Copilot runs none of a batch's calls once one of them is refused. The log
    /// has the refused one as failed, as before, and the others as skipped, not as failures.
    #[test]
    fn a_batchs_calls_skipped_for_a_refused_one_are_logged_as_skipped_not_failed() {
        use crate::step_activity::{AttemptLog, EventKind, RoundLog};
        const START: &str = "tool.execution_start";
        const END: &str = "tool.execution_complete";
        const REASON: &str = "\\ is outside the workspace";
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(dir.path()).unwrap();
        // A batch whose call `refused` was refused, then a view that ran and failed.
        let batch = |refused: &str| -> RoundLog {
            let log = AttemptLog::new(None, Some(1));
            let activity = ActivityReporter::logging(log.clone());
            let mut events = ActivityEvents::default();
            let mut note = |kind, data| events.note(&activity, &workspace, kind, &data);
            let shell = |id: &str, command: &str| {
                json!({"toolCallId": id, "toolName": "powershell",
                       "arguments": {"command": command}})
            };
            note(START, shell("grep", "git grep 'a\\|b'"));
            note(START, shell("status", "git status"));
            note(START, json!({"toolCallId": "view", "toolName": "view"}));
            note(
                START,
                json!({"toolCallId": "edit", "toolName": "edit", "arguments": {
                    "path": "src/lib.rs", "old_str": "a", "new_str": "b"}}),
            );
            note(
                START,
                json!({"toolCallId": "check", "mcpServerName": "mcp-proofkin-checks",
                       "mcpToolName": "run_check", "arguments": {"name": "fmt"}}),
            );
            for id in ["grep", "status", "view", "edit", "check"] {
                let said = if id == refused {
                    "The user rejected this tool call."
                } else {
                    "This tool call was not run because the user rejected another tool call in \
                     the same batch."
                };
                let message = format!("{said} User feedback: denied by proofkin: {REASON}");
                note(
                    END,
                    json!({"toolCallId": id, "success": false, "error": {"message": message}}),
                );
            }
            note(START, json!({"toolCallId": "gone", "toolName": "view"}));
            note(
                END,
                json!({"toolCallId": "gone", "success": false,
                       "error": {"message": "Path does not exist"}}),
            );
            serde_json::from_str(&serde_json::to_string(&log.snapshot()).unwrap()).unwrap()
        };
        let lines = |log: &RoundLog| -> Vec<(EventKind, Option<bool>, String)> {
            log.lines
                .iter()
                .map(|line| (line.kind, line.ok, line.text.clone()))
                .collect()
        };
        let skipped = |call: &str| {
            let text = format!("{call} skipped: another call in its batch was refused");
            (EventKind::Other, None, text)
        };
        let failed = |kind, text: String| (kind, Some(false), text);
        let missing = || {
            failed(
                EventKind::Tool,
                "tool view failed: Path does not exist".into(),
            )
        };

        let log = batch("grep");
        assert_eq!(
            lines(&log),
            [
                failed(EventKind::Command, "ran `git grep 'a\\|b'`: failed".into(),),
                skipped("command `git status`"),
                skipped("tool view"),
                skipped("tool edit"),
                skipped("the model's check fmt"),
                missing(),
            ]
        );
        assert_eq!(log.summary(), "1 command (1 failed), 1 tool problem");

        // A refused call of another tool keeps its line as it was.
        assert_eq!(
            lines(&batch("view")),
            [
                skipped("command `git grep 'a\\|b'`"),
                skipped("command `git status`"),
                failed(
                    EventKind::Tool,
                    format!(
                        "tool view failed: The user rejected this tool call. User feedback: \
                         denied by proofkin: {REASON}"
                    ),
                ),
                skipped("tool edit"),
                skipped("the model's check fmt"),
                missing(),
            ]
        );
    }

    /// The line of a shell call of `command` that completed with `end`, as the web page reads
    /// it: logged by the member, sent to the boss, kept there and shown after a restart. Its
    /// session saves long outputs in the machine's temp folder ([`saved_output`]).
    fn shell_line(command: &str, end: Value) -> Value {
        use crate::protocol::{Phase, Progress};
        use crate::step_activity::{AttemptLog, RunActivity};
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(dir.path()).unwrap();
        let log = AttemptLog::new(None, Some(1));
        let activity = ActivityReporter::logging(log.clone());
        let mut events = ActivityEvents {
            outputs: Some(std::env::temp_dir()),
            ..ActivityEvents::default()
        };
        let start = json!({"toolCallId": "c", "toolName": "powershell",
                           "arguments": {"command": command}});
        events.note(&activity, &workspace, "tool.execution_start", &start);
        let mut done = end;
        done["toolCallId"] = json!("c");
        events.note(&activity, &workspace, "tool.execution_complete", &done);
        let sent = Progress {
            log: Some(Box::new(log.snapshot())),
            ..Progress::new(Phase::Running, "working")
        };
        let got: Progress = serde_json::from_str(&serde_json::to_string(&sent).unwrap()).unwrap();
        let runs = tempfile::tempdir().unwrap();
        let kept = RunActivity::open(runs.path(), "run-1", None);
        kept.saw("build", Some("worker"), *got.log.unwrap());
        let view = RunActivity::open(runs.path(), "run-1", None).view("build");
        let view = serde_json::to_value(view.unwrap()).unwrap();
        assert_eq!(view["latest"], view["rounds"][0]["lines"]);
        let mut line = view["latest"][0].clone();
        assert!(line.as_object_mut().unwrap().remove("at_ms").is_some());
        line
    }

    /// Issue #4447: a command that ran and failed keeps, up to the page, its exit code, the last
    /// 30 lines of its own output and all its lines; one that ended well keeps only its line.
    #[test]
    fn a_command_that_exits_non_zero_keeps_its_exit_code_the_end_of_its_output_and_all_of_it() {
        let command = "mkdir out\ncargo test --locked";
        let output: Vec<String> = (1..=45).map(|n| format!("line {n}")).collect();
        let end = |code: i64| {
            let said = format!("{}\r\n<exited with exit code {code}>", output.join("\r\n"));
            json!({"success": true, "result": {"content": said}})
        };
        assert_eq!(
            shell_line(command, end(101)),
            json!({
                "kind": "command", "ok": false,
                "text": "ran `mkdir out…`: failed (exit code 101)",
                "command": command, "exit_code": 101, "output": output[15..].join("\n"),
            })
        );
        assert_eq!(
            shell_line(command, end(0)),
            json!({"kind": "command", "ok": true, "text": "ran `mkdir out…`: ok"})
        );
    }

    /// [`fake_cli::saved_output`] in the machine's temp folder.
    fn saved_output(text: &str) -> (tempfile::NamedTempFile, String) {
        fake_cli::saved_output(&std::env::temp_dir(), text)
    }

    /// The line that a step's Activity has of its command which failed with a long output, on a
    /// CLI whose Copilot home is `home`, if it has one; and what its model got.
    async fn fails_at_length(
        home: Option<&Path>,
    ) -> (crate::step_activity::LogLine, fake_cli::Told) {
        use crate::step_activity::AttemptLog;
        let workspace = tempfile::tempdir().unwrap();
        let mut fake = fake_cli::FakeCli::start(workspace.path().to_owned(), false, Vec::new());
        if let Some(home) = home {
            fake = fake.in_home(home.to_owned());
        }
        let task = LlmTask::new(Provider::Copilot, fake_cli::FAILS_AT_LENGTH);
        let log = AttemptLog::new(None, Some(1));
        let activity = ActivityReporter::logging(log.clone());
        let (access, dir, mcp) = (Access::Full, workspace.path(), BTreeMap::new());
        let ran = (fake.backend).run(&task, access, dir, &mcp, &[], Some(&activity), None, None);
        assert_eq!(ran.await.unwrap().output, "done");
        assert_eq!(names(workspace.path()), [""; 0]);
        let mut lines = log.snapshot().lines;
        assert_eq!(lines.len(), 1, "{lines:?}");
        let told = fake.told.lock().unwrap().pop().expect("a long output");
        (lines.remove(0), told)
    }

    /// Issue #4836: a step's command that fails with a long output keeps the output's end in
    /// its Activity, from the file the CLI saved in the session's private folder, which goes with
    /// the run.
    #[tokio::test]
    async fn a_steps_failed_command_keeps_the_end_of_the_output_saved_in_its_private_folder() {
        let home = tempfile::tempdir().unwrap();
        let (line, told) = fails_at_length(Some(home.path())).await;
        assert_eq!(line.failure.exit_code, Some(1));
        let last: Vec<String> = (19_971..=20_000).map(|n| format!("line {n}")).collect();
        assert_eq!(line.failure.output, Some(last.join("\n")));
        let all = home.path().join(PRIVATE_OUTPUTS);
        assert!(told.saved.unwrap().starts_with(&all));
        assert_eq!(names(&all), [""; 0]);
    }

    /// Issue #4836: a step's command that fails with a long output is a failed one in its Activity
    /// too where the session has no folder for the output, which is then cut. The line has its exit
    /// code, and no output, as the start isn't why it failed.
    #[tokio::test]
    async fn a_steps_failed_command_whose_output_is_cut_keeps_its_exit_code() {
        let (line, told) = fails_at_length(None).await;
        assert_eq!(told.saved, None);
        assert!(told.output.contains("[Proofkin cut this output: "));
        assert!(told.output.ends_with("\n<exited with exit code 1>"));
        assert_eq!(line.ok, Some(false));
        assert_eq!(line.failure.exit_code, Some(1));
        assert_eq!(line.failure.output, None);
    }

    /// A session's private folder, on a CLI whose Copilot home is `home` and of no profile.
    fn private_in(home: &Path, workspace: &Path) -> PrivateOutputs {
        PrivateOutputs::make(home, &home.join(PRIVATE_OUTPUTS), workspace, &[]).unwrap()
    }

    /// Runs a command with a long output on `fake` in `workspace`, for a chat question if it is a
    /// `question`, else for a task that may only read; and gives what its model got.
    async fn runs_at_length(
        fake: &fake_cli::FakeCli,
        workspace: &Path,
        question: bool,
    ) -> fake_cli::Told {
        let mut task = LlmTask::new(Provider::Copilot, fake_cli::FAILS_AT_LENGTH);
        task.question_only = question;
        let mcp = BTreeMap::new();
        let access = Access::ReadOnly;
        let ran = (fake.backend).run(&task, access, workspace, &mcp, &[], None, None, None);
        assert_eq!(ran.await.unwrap().output, "done");
        fake.told.lock().unwrap().pop().expect("a long output")
    }

    /// The names in the folder `dir`.
    fn names(dir: &Path) -> Vec<String> {
        let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
        entries
            .map(|entry| entry.file_name().into_string().unwrap())
            .collect()
    }

    /// Issue #4836: the model of a session that may only read may read and search the output
    /// saved in its session's private folder, but nothing beside the folder nor through `..`,
    /// and another session may not read it.
    #[tokio::test]
    async fn a_read_only_session_reads_its_saved_output_and_no_other_session_does() {
        let workspace = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let cwd = workspace.path().to_owned();
        let fake = fake_cli::FakeCli::start(cwd, false, Vec::new());
        let fake = fake.in_home(home.path().to_owned());
        let told = runs_at_length(&fake, workspace.path(), false).await;
        let may: Vec<bool> = told.reads.iter().map(|(_, may)| *may).collect();
        assert_eq!(may, [true, true, false, false, false], "{:?}", told.reads);
        let note = format!("Saved to: {}\n", told.saved.unwrap().display());
        assert!(told.output.contains(&note), "{}", told.output);

        let made = || private_in(home.path(), workspace.path());
        let (one, other) = (made(), made());
        let (file, _) = fake_cli::saved_output(one.folder(), "error[E0425]");
        let read = json!({ "kind": "read", "path": file.path() });
        for (outputs, allowed) in [(&one, true), (&other, false)] {
            let ws = Workspace::new(workspace.path()).unwrap();
            let ws = ws.with_outputs(outputs.folder());
            let refused = refusal(Access::ReadOnly, &ws, Some(&Read), &read);
            assert_eq!(refused.is_none(), allowed, "{refused:?}");
        }
    }

    /// Issue #4836: a session's private folder is there while its model works, and gone once the
    /// session ended, failed or was cancelled.
    #[tokio::test]
    async fn a_read_only_sessions_private_folder_goes_however_the_session_ends() {
        let workspace = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let all = home.path().join(PRIVATE_OUTPUTS);
        let cli = || {
            let fake = fake_cli::FakeCli::start(workspace.path().to_owned(), false, Vec::new());
            fake.in_home(home.path().to_owned())
        };
        let mcp = BTreeMap::new();
        let run = async |fake: &fake_cli::FakeCli, prompt: &str| {
            let task = LlmTask::new(Provider::Copilot, prompt);
            let (access, dir) = (Access::ReadOnly, workspace.path());
            let ran = (fake.backend).run(&task, access, dir, &mcp, &[], None, None, None);
            ran.await.map(|ran| ran.output)
        };
        let told = runs_at_length(&cli(), workspace.path(), false).await;
        assert!(told.saved.unwrap().starts_with(&all));
        assert!(all.is_dir());
        assert_eq!(names(&all), [""; 0], "ended");

        let creds = CopilotCredentials {
            token: "old".to_owned(),
            host: DEFAULT_GITHUB_HOST.to_owned(),
            home: home.path().to_owned(),
        };
        assert!(run(&cli().signed_in_with(creds, true), "x").await.is_err());
        assert_eq!(names(&all), [""; 0], "failed");

        let silent = cli();
        let works = async {
            while !silent.calls().iter().any(|c| c == "session.sendAndWait") {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            names(&all)
        };
        tokio::select! {
            ran = run(&silent, fake_cli::FALLS_SILENT) => panic!("{ran:?}"),
            during = works => assert_eq!(during.len(), 1, "{during:?}"),
        }
        let gone = async {
            while !names(&all).is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let gone = tokio::time::timeout(Duration::from_secs(60), gone).await;
        gone.expect("cancelled: its folder goes once it stopped");
        assert!(silent.calls().iter().any(|call| call == "session.abort"));
    }

    /// Issue #4836: sessions that write in one shared folder at once save their long outputs in a
    /// private folder each. One's stay while its model works, though the session that started
    /// first is cancelled, and no session of the folder may read another's. Nothing of them is
    /// ever in the shared folder.
    #[tokio::test]
    async fn sessions_that_write_in_one_shared_folder_save_outputs_apart_and_not_in_it() {
        let gone = async |file: &Path| {
            let gone = async {
                while file.exists() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            };
            let gone = tokio::time::timeout(Duration::from_secs(60), gone).await;
            gone.expect("its outputs go once it stopped");
        };
        for access in [Access::WorkspaceWrite, Access::Full] {
            let workspace = tempfile::tempdir().unwrap();
            let home = tempfile::tempdir().unwrap();
            let start = async || {
                let cwd = workspace.path().to_owned();
                let fake = fake_cli::FakeCli::start(cwd.clone(), false, Vec::new());
                let fake = Arc::new(fake.in_home(home.path().to_owned()));
                let running = tokio::spawn({
                    let fake = fake.clone();
                    async move {
                        let prompt =
                            format!("{} {}", fake_cli::FAILS_AT_LENGTH, fake_cli::FALLS_SILENT);
                        let task = LlmTask::new(Provider::Copilot, prompt);
                        let mcp = BTreeMap::new();
                        let run =
                            (fake.backend).run(&task, access, &cwd, &mcp, &[], None, None, None);
                        run.await.map(|ran| ran.output)
                    }
                });
                let told = async {
                    loop {
                        if let Some(told) = fake.told.lock().unwrap().pop() {
                            break told;
                        }
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                };
                let told = tokio::time::timeout(Duration::from_secs(60), told).await;
                (running, told.expect("a long output").saved.unwrap())
            };
            let (first, first_saved) = start().await;
            let (second, second_saved) = start().await;
            assert_ne!(first_saved.parent(), second_saved.parent());
            let all = home.path().join(PRIVATE_OUTPUTS);
            for saved in [&first_saved, &second_saved] {
                assert!(saved.is_file() && saved.starts_with(&all), "{saved:?}");
                let ws = Workspace::new(workspace.path()).unwrap();
                let read = json!({ "kind": "read", "path": saved });
                assert!(refusal(access, &ws, Some(&Read), &read).is_some());
            }
            assert_eq!(names(workspace.path()), [""; 0], "{access}");

            first.abort();
            gone(&first_saved).await;
            assert!(second_saved.is_file(), "{access}");
            second.abort();
            gone(second_saved.parent().unwrap()).await;
            assert_eq!(names(&all), [""; 0], "{access}");
            assert_eq!(names(workspace.path()), [""; 0], "{access}");
        }
    }

    /// Issue #4836: a session that writes in a shared folder where a crashed one left its temp
    /// folder adds no output to it, and leaves it as it was.
    #[tokio::test]
    async fn a_session_in_a_shared_folder_saves_no_output_in_a_temp_folder_left_there() {
        for access in [Access::WorkspaceWrite, Access::Full] {
            let workspace = tempfile::tempdir().unwrap();
            let home = tempfile::tempdir().unwrap();
            let temp = temp_folder(workspace.path());
            std::fs::create_dir(&temp).unwrap();
            std::fs::write(temp.join("left.txt"), "left").unwrap();
            let fake = fake_cli::FakeCli::start(workspace.path().to_owned(), false, Vec::new());
            let fake = fake.in_home(home.path().to_owned());
            let task = LlmTask::new(Provider::Copilot, fake_cli::FAILS_AT_LENGTH);
            let (dir, mcp) = (workspace.path(), BTreeMap::new());
            let ran = (fake.backend).run(&task, access, dir, &mcp, &[], None, None, None);
            assert_eq!(ran.await.unwrap().output, "done");
            let saved = fake.told.lock().unwrap().pop().unwrap().saved.unwrap();
            assert!(saved.starts_with(home.path()), "{access}: {saved:?}");
            assert!(!saved.exists(), "{access}");
            assert_eq!(names(&temp), ["left.txt"], "{access}");
        }
    }

    /// Issue #4836: a private folder that a process left when it ended early goes when the next
    /// one is made; that of a session still running stays.
    #[test]
    fn a_private_folder_left_behind_goes_with_the_next_one_and_a_running_ones_stays() {
        let workspace = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let make = || private_in(home.path(), workspace.path());
        let running = make();
        let left = running.folder().with_file_name("outputs-left");
        std::fs::create_dir(&left).unwrap();
        std::fs::write(left.join("saved.txt"), "an output").unwrap();
        let next = make();
        assert!(!left.exists());
        assert!(running.folder().is_dir() && next.folder().is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(next.folder()).unwrap().permissions();
            assert_eq!(mode.mode() & 0o777, 0o700);
        }
    }

    /// Issue #4836: where a session can't have a private folder, as a file is in its place, its
    /// Copilot home is in the folder it reads, a link leads there or to another folder, or it has
    /// no home, the CLI saves no file. The model gets the output's start, and is told that it was
    /// cut and to narrow its command. So is a chat question's, which couldn't read a file.
    #[tokio::test]
    async fn a_session_without_a_private_folder_is_told_its_output_was_cut_and_saves_none() {
        use crate::llm::policy::tests::link_dir;
        for case in ["file", "inside", "link", "link out", "homeless", "question"] {
            let workspace = tempfile::tempdir().unwrap();
            let elsewhere = tempfile::tempdir().unwrap();
            let other = tempfile::tempdir().unwrap();
            let home = match case {
                "inside" => workspace.path().join("home"),
                _ => elsewhere.path().join("home"),
            };
            std::fs::create_dir(&home).unwrap();
            let all = home.join(PRIVATE_OUTPUTS);
            match case {
                "file" => std::fs::write(&all, "in the way").unwrap(),
                "link" => link_dir(workspace.path(), &all),
                "link out" => link_dir(other.path(), &all),
                _ => {}
            }
            let before = names(workspace.path());
            let cwd = workspace.path().to_owned();
            let mut fake = fake_cli::FakeCli::start(cwd, false, Vec::new());
            if case != "homeless" {
                fake = fake.in_home(home.clone());
            }
            let told = runs_at_length(&fake, workspace.path(), case == "question").await;
            assert_eq!(told.saved, None, "{case}");
            let (start, note) = told
                .output
                .split_once("\n[Proofkin cut this output: ")
                .unwrap();
            assert!(fake_cli::long_output().starts_with(start), "{case}");
            assert_eq!(start.len(), SHOWN, "{case}");
            assert!(note.contains("narrow your command"), "{case}: {note}");
            assert_eq!(names(workspace.path()), before, "{case}");
            if case == "inside" {
                // Only the folder of every run's mark as running, which is gone.
                assert_eq!(names(&home), ["proofkin-live-sessions"]);
                assert_eq!(names(&home.join("proofkin-live-sessions")), [""; 0]);
            }
        }
    }

    /// Issue #4836: a session saves no output where its profile or another one shares the folder,
    /// as their sessions could read it, nor where what they share can't be read: the output is
    /// cut. A folder shared elsewhere changes nothing.
    #[tokio::test]
    async fn a_session_saves_no_output_in_a_folder_any_profile_shares() {
        let machine = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let profiles = machine.path().join("profiles");
        let [desk, lab] = ["desk", "lab"].map(|name| {
            let profile = Profile::open_in(&profiles, name).unwrap();
            profile.save().unwrap();
            profile
        });
        let outputs = desk.outputs_folder();
        std::fs::create_dir_all(&outputs).unwrap();
        let told = async || runs_of_profile(&desk, workspace.path()).await;
        for (sharer, folder, saves) in [
            (&desk, outputs.as_path(), false),
            (&desk, outputs.parent().unwrap(), false),
            (&lab, machine.path(), false),
            (&lab, elsewhere.path(), true),
        ] {
            sharer
                .update_shares(|shares| shares.add("docs", folder, Access::ReadOnly).map(|_| ()))
                .unwrap();
            let told = told().await;
            let case = format!("{} shares {}", sharer.name, folder.display());
            assert_eq!(told.saved.is_some(), saves, "{case}");
            let cut = told.output.contains("[Proofkin cut this output: ");
            assert_eq!(cut, !saves, "{case}");
            assert_eq!(names(&outputs), [""; 0], "{case}");
            sharer
                .update_shares(|shares| shares.remove("docs"))
                .unwrap();
        }
        std::fs::write(lab.shares_path(), "{").unwrap();
        assert_eq!(told().await.saved, None);
    }

    /// [`runs_at_length`] for a task in `workspace`, on a CLI of `profile`.
    async fn runs_of_profile(profile: &Profile, workspace: &Path) -> fake_cli::Told {
        let fake = fake_cli::FakeCli::start(workspace.to_owned(), false, Vec::new());
        let mut fake = fake.in_home(profile.home(Provider::Copilot).unwrap());
        fake.backend = fake.backend.of_profile(profile.clone());
        runs_at_length(&fake, workspace, false).await
    }

    /// Issue #4836: a session saves no output where a profile beside its own could be missed, and
    /// so what it shares: where the profiles can't be listed, or it can't be told whether one is
    /// there.
    #[tokio::test]
    async fn a_session_saves_no_output_where_a_profile_beside_its_own_cant_be_seen() {
        use crate::llm::policy::tests::link_dir;
        let machine = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let profiles = machine.path().join("profiles");
        let desk = Profile::open_in(&profiles, "desk").unwrap();
        desk.save().unwrap();
        let saves = async || {
            let told = runs_of_profile(&desk, workspace.path()).await;
            told.saved.is_some()
        };
        // What is beside it but no profile hides none.
        std::fs::write(profiles.join("notes.txt"), "").unwrap();
        std::fs::create_dir(profiles.join("lab")).unwrap();
        assert!(saves().await);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let set = |mode| {
                let mode = std::fs::Permissions::from_mode(mode);
                std::fs::set_permissions(&profiles, mode).unwrap();
            };
            set(0o300);
            // Root lists it all the same.
            let hidden = std::fs::read_dir(&profiles).is_err();
            let saved = saves().await;
            set(0o700);
            assert_eq!(saved, !hidden);
        }

        // A link to itself.
        let marker = profiles.join("lab").join("profile.json");
        link_dir(&marker, &marker);
        assert!(!saves().await);
    }

    /// Issue #4836: a step's shell may read its session's own folder for long outputs in the
    /// sandbox, as its request to the CLI says: that folder only, for reading only, and no path
    /// that the sandbox denies holds it. In a denied one, the profile, it is neither granted nor
    /// made.
    #[tokio::test]
    async fn a_steps_sandbox_grants_its_private_folder_and_denies_no_path_that_holds_it() {
        let machine = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let profiles = machine.path().join("profiles");
        let desk = Profile::open_in(&profiles, "desk").unwrap();
        desk.save().unwrap();
        let home = desk.home(Provider::Copilot).unwrap();
        let github = fake_cli::GitHub::default();
        let fake = fake_cli::FakeCli::signed_in(workspace.path().to_owned(), "token", &github);
        let mut fake = fake.in_home(home.clone());
        fake.backend = fake.backend.of_profile(desk.clone());
        fake.backend.sandbox = SandboxSupport::Supported { denied_paths: true };
        let task = LlmTask::new(Provider::Copilot, fake_cli::FAILS_AT_LENGTH);
        let (access, dir, mcp) = (Access::Full, workspace.path(), BTreeMap::new());
        let ran = (fake.backend).run(&task, access, dir, &mcp, &[], None, None, None);
        assert_eq!(ran.await.unwrap().output, "done");

        let saves = github.saves().remove(0);
        let folder = saves.folder.unwrap();
        assert_eq!(folder.parent(), Some(desk.outputs_folder().as_path()));
        let told = github.told.lock().unwrap().pop().unwrap();
        assert_eq!(told.saved.unwrap().parent(), Some(folder.as_path()));

        let outputs = |config: &Value, key: &str| {
            let mut paths = policy_paths(config, key);
            paths.retain(|path| path.iter().any(|name| name == PRIVATE_OUTPUTS));
            paths
        };
        let reads = outputs(&saves.sandbox, "readonlyPaths");
        assert!(reads.contains(&folder), "{reads:?}");
        // The machine's temp folder may have another name, which is granted too.
        let own = |path: &PathBuf| path.file_name() == folder.file_name();
        assert!(reads.iter().all(own), "{reads:?}");
        assert!(outputs(&saves.sandbox, "readwritePaths").is_empty());
        let denied = policy_paths(&saves.sandbox, "deniedPaths");
        assert!(!denied.is_empty());
        let holds = denied.iter().find(|path| folder.starts_with(path));
        assert_eq!(holds, None);

        let private = desk.dir.join(PRIVATE_OUTPUTS);
        for (folder, granted) in [(&folder, true), (&private, false)] {
            let (rust, tools) = (RustToolchain::default(), BuildTools::default());
            let config = sandbox_policy(true, vec![profiles.clone()], &rust, &tools, Some(folder));
            let config = serde_json::to_value(config).unwrap();
            let reads = outputs(&config, "readonlyPaths");
            assert_eq!(reads.contains(folder), granted, "{reads:?}");
        }
        assert!(PrivateOutputs::make(&home, &private, workspace.path(), &[profiles]).is_err());
        assert!(!private.exists());
    }

    /// Issue #4894: the checks tool and a server of the user's run with the machine's own Python,
    /// as the CLI is told when a session starts.
    #[tokio::test]
    async fn a_session_has_the_cli_start_each_mcp_server_with_the_machines_python() {
        let workspace = tempfile::tempdir().unwrap();
        let github = fake_cli::GitHub::default();
        let mut fake = fake_cli::FakeCli::signed_in(workspace.path().to_owned(), "token", &github);
        let machines = [("PATH", "the machine's"), (cli::PYTHON_HOME, "ann's")];
        fake.backend.servers_env = machines.map(|(name, is)| (name, is.to_owned())).to_vec();
        let plain = McpServer::local("server", Vec::new());
        let mut sets = plain.clone();
        sets.env.insert("PATH".to_owned(), "its own".to_owned());
        let checks = crate::checks_mcp::SERVER;
        let mcp = [(checks, plain.clone()), ("docs", plain), ("sets", sets)];
        let mcp = mcp.map(|(name, server)| (name.to_owned(), server)).into();
        let task = LlmTask::new(Provider::Copilot, "fix it");
        let (access, dir) = (Access::ReadOnly, workspace.path());
        let ran = (fake.backend).run(&task, access, dir, &mcp, &[], None, None, None);
        assert_eq!(ran.await.unwrap().output, "done");

        let told = github.saves().remove(0).servers;
        for (name, path) in [
            (checks, "the machine's"),
            ("docs", "the machine's"),
            ("sets", "its own"),
        ] {
            let env = &told[session_server(name)]["env"];
            assert_eq!(env["PATH"], path, "{name}: {told}");
            assert_eq!(env[cli::PYTHON_HOME], "ann's", "{name}: {told}");
        }
    }

    /// Issue #4836: a step's model may read an output saved in its session's private folder. One
    /// in the machine's temp folder stays refused.
    #[test]
    fn a_steps_model_may_read_its_saved_output_but_none_in_the_machines_temp() {
        let (dir, ws) = workspace();
        let home = tempfile::tempdir().unwrap();
        let private = private_in(home.path(), dir.path());
        let ws = ws.with_outputs(private.folder());
        let (own, _) = fake_cli::saved_output(private.folder(), "error[E0425]");
        let (machines, _) = saved_output("error[E0425]");
        for (file, allowed) in [(&own, true), (&machines, false)] {
            let read = json!({ "kind": "read", "path": file.path() });
            for access in [Access::WorkspaceWrite, Access::Full] {
                let refused = refusal(access, &ws, Some(&Read), &read);
                assert_eq!(refused.is_none(), allowed, "{refused:?}");
            }
        }
    }

    /// Issue #4836: a link in place of a workspace's temp folder isn't removed when a run ends, even
    /// once it leads nowhere.
    #[test]
    fn a_link_in_place_of_the_temp_folder_stays_when_the_run_ends() {
        use crate::llm::policy::tests::link_dir;
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let temp = temp_folder(dir.path());
        link_dir(elsewhere.path(), &temp);
        elsewhere.close().unwrap();
        drop(TempFolderGuard::new(temp.clone()));
        assert!(std::fs::symlink_metadata(&temp).is_ok());
    }

    /// Issue #4836: a saved output is read only if neither it nor its folder is a link and it
    /// starts as the CLI's note shows; one that is only in the machine's temp folder isn't read,
    /// nor by a session that saves none.
    #[test]
    fn a_saved_output_is_read_only_if_it_is_no_link_and_starts_as_its_note_shows() {
        use crate::llm::policy::tests::link_dir;
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("outputs");
        std::fs::create_dir(&folder).unwrap();
        let text = fake_cli::long_output();
        let read_in = |folder: &Path, said: &str| {
            let (path, start) = saved_in(said).unwrap();
            saved_end(path, start, Some(folder))
        };
        let read = |said: &str| read_in(&folder, said);
        let (file, said) = fake_cli::saved_output(&folder, &text);
        assert!(read(&said).unwrap().ends_with("line 20000"));
        assert_eq!(read(&said.replace("line 7\n", "line x\n")), None);
        let linked = dir.path().join("linked");
        link_dir(&folder, &linked);
        assert!(linked.join(file.path().file_name().unwrap()).is_file());
        assert_eq!(read_in(&linked, &said), None);
        let (_machines, said) = saved_output(&text);
        assert_eq!(read(&said), None);
        let (path, start) = saved_in(&said).unwrap();
        assert_eq!(saved_end(path, start, None), None);

        let (target, said) = fake_cli::saved_output(dir.path(), &text);
        let link = folder.join(target.path().file_name().unwrap());
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(target.path(), &link);
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(target.path(), &link);
        // Windows makes links only in developer mode or for an administrator.
        assert!(linked.is_ok() || cfg!(windows), "{linked:?}");
        if linked.is_ok() {
            assert!(link.is_file());
            assert_eq!(read(&said), None);
        }
    }

    /// Issue #4447: of an output too long for the model, the CLI's result has only the start and
    /// the file it saved it in. A failed command keeps the end of that file, or no output when it
    /// can't be read: never the start, the CLI's note or the file's path.
    #[test]
    fn a_failed_command_with_a_long_output_keeps_its_end_and_not_the_models_preview() {
        let output: Vec<String> = (1..=20_000).map(|n| format!("line {n}")).collect();
        let last = json!(output[19_970..].join("\n"));
        let whole = output.join("\n");
        let (file, preview) = saved_output(&whole);
        let path = file.path().display().to_string();
        let start = &whole[..5000];
        let cut =
            format!("{start}\n[Truncated — full output (192.3 KB) temporarily saved to {path}]");
        let ended = "<shellId: 4 completed with exit code 101>";
        let kept = |content: &str, detailed: Option<&str>| {
            let mut result = json!({"content": format!("{content}\n{ended}"),
                                    "structuredContent": {"shellId": "4"}});
            if let Some(detailed) = detailed {
                result["detailedContent"] = json!(detailed);
            }
            let line = shell_line("cargo test", json!({"success": true, "result": result}));
            assert_eq!(line["exit_code"], 101);
            line["output"].clone()
        };
        assert_eq!(kept(&preview, None), last);
        assert_eq!(kept(&preview, Some(&cut)), last);
        assert_eq!(kept(start, Some(&cut)), last);

        // A command that prints the note itself can't have another file read.
        let other = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(other.path(), "not an output").unwrap();
        let printed = preview.replace(&path, &other.path().display().to_string());
        assert_eq!(kept(&printed, None), json!(null));

        drop(file);
        assert_eq!(kept(&preview, None), json!(null));
        assert_eq!(kept(&preview, Some(&cut)), json!(null));
    }

    /// Issue #4447: a command that prints the CLI's note itself can't have a file read that isn't
    /// its own output, though it is named as the CLI's: another session's, or a link.
    #[test]
    fn a_forged_saved_output_note_reads_no_other_output_and_follows_no_link() {
        let private: String = (1..=2000).map(|n| format!("private {n}\n")).collect();
        let kept = |said: &str| {
            let said = format!("{said}\n<exited with exit code 1>");
            let end = json!({"success": true, "result": {"content": said}});
            shell_line("cat note", end)["output"].clone()
        };
        let (file, real) = saved_output(&private);
        assert_ne!(kept(&real), json!(null));
        let (note, preview) = real.split_once("chars):\n").unwrap();
        let guess = "guess ".repeat(100);
        for start in ["", "private 1\n", &guess] {
            assert_eq!(kept(&format!("{note}chars):\n{start}")), json!(null));
        }
        assert_eq!(kept(note.lines().next().unwrap()), json!(null));
        let path = file.path().display();
        let cut = format!("{guess}\n[Truncated — full output (9 KB) temporarily saved to {path}]");
        assert_eq!(kept(&cut), json!(null));

        // A link named as the CLI's file isn't followed, even with its target's own start.
        let target = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(target.path(), &private).unwrap();
        let link = tempfile::Builder::new()
            .prefix("1798556363938-copilot-tool-output-")
            .suffix(".txt")
            .make_in(std::env::temp_dir(), |link| {
                #[cfg(unix)]
                return std::os::unix::fs::symlink(target.path(), link);
                #[cfg(windows)]
                return std::os::windows::fs::symlink_file(target.path(), link);
            });
        // Windows makes links only in developer mode or for an administrator.
        assert!(link.is_ok() || cfg!(windows), "{link:?}");
        if let Ok(link) = link {
            let said = format!(
                "Output too large to read at once (9 KB). Saved to: {}\n\n\
                 Preview (first 500 chars):\n{preview}",
                link.path().display()
            );
            assert_eq!(kept(&said), json!(null));
        }
    }

    /// Issue #4447: a command run in the background keeps the same, from the read that says how
    /// it ended.
    #[test]
    fn a_background_command_that_fails_keeps_why_from_the_read_that_ends_it() {
        use crate::step_activity::{AttemptLog, Failure};
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(dir.path()).unwrap();
        let log = AttemptLog::new(None, Some(1));
        let activity = ActivityReporter::logging(log.clone());
        let mut events = ActivityEvents::default();
        let mut call = |id: &str, tool: &str, arguments: Value, said: &str| {
            let start = json!({"toolCallId": id, "toolName": tool, "arguments": arguments});
            events.note(&activity, &workspace, "tool.execution_start", &start);
            let end = json!({"toolCallId": id, "success": true, "result": {"content": said}});
            events.note(&activity, &workspace, "tool.execution_complete", &end);
        };
        let started = "<command started in background with shellId: b>";
        let arguments = json!({"command": "cd app\ncargo build", "shellId": "b"});
        call("a", "bash", arguments, started);
        let ended = "error[E0425]\n<shellId: b completed with exit code 2>";
        call("r", "read_bash", json!({"shellId": "b"}), ended);
        let lines = log.snapshot().lines;
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(
            lines[0].failure,
            Failure {
                command: Some("cd app\ncargo build".into()),
                error: None,
                exit_code: Some(2),
                output: Some("error[E0425]".into()),
            }
        );
    }

    /// The output that the line of a command keeps which ran in the background and failed, when
    /// the call that started it and then each read of its shell said `results`.
    fn background_output(results: &[&str]) -> String {
        use crate::step_activity::AttemptLog;
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(dir.path()).unwrap();
        let log = AttemptLog::new(None, Some(1));
        let activity = ActivityReporter::logging(log.clone());
        let mut events = ActivityEvents {
            outputs: Some(std::env::temp_dir()),
            ..ActivityEvents::default()
        };
        for (n, said) in results.iter().enumerate() {
            let tool = if n == 0 { "bash" } else { "read_bash" };
            let arguments = json!({"command": "cargo build", "shellId": "b"});
            let start = json!({"toolCallId": "c", "toolName": tool, "arguments": arguments});
            events.note(&activity, &workspace, "tool.execution_start", &start);
            let how = if n + 1 == results.len() {
                "completed with exit code 2"
            } else {
                "is still running"
            };
            let said = format!("{said}\n<shellId: b {how}>");
            let end = json!({"toolCallId": "c", "success": true, "result": {"content": said}});
            events.note(&activity, &workspace, "tool.execution_complete", &end);
        }
        let lines = log.snapshot().lines;
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0].failure.exit_code, Some(2));
        lines[0].failure.output.clone().unwrap_or_default()
    }

    /// The output that the line of a failed command keeps when the CLI saved it, `text`, in a
    /// file.
    fn long_output(text: &str) -> Value {
        let (_file, preview) = saved_output(text);
        let said = format!("{preview}\n<exited with exit code 1>");
        let end = json!({"success": true, "result": {"content": said}});
        shell_line("cargo test", end)["output"].clone()
    }

    /// Issue #4447: a failed background command keeps the end of all its output, not only of the
    /// read that says how it ended, which may have none. What a read says again is kept once, and
    /// a secret that goes on in the next read is redacted.
    #[test]
    fn a_background_command_that_fails_keeps_what_its_earlier_reads_said() {
        let output = background_output;
        let all = "Compiling x\nerror[E0425]";
        assert_eq!(output(&["Compiling x", "error[E0425]", ""]), all);
        assert_eq!(output(&["", "Compiling x", "", all]), all);
        let (start, rest) = (format!("ghp_{}", "a".repeat(20)), "a".repeat(20));
        assert_eq!(
            output(&[
                "",
                &format!("token {start}"),
                &format!("{rest}\nfailed"),
                ""
            ]),
            "token [REDACTED:github-token]\nfailed"
        );

        // What it keeps between reads is bounded.
        let long: Vec<String> = (0..20_000).map(|n| format!("line {n}")).collect();
        let whole = long.join("\n");
        assert_eq!(output(&["", &whole, ""]), long[19_970..].join("\n"));
        let mut kept = ReadOutput::default();
        kept.add(&whole);
        kept.add("the end");
        assert_eq!(kept.text.len(), OUTPUT_END);
        assert!(format!("{whole}\nthe end").ends_with(&kept.text));

        // A read too long for the model has its end in the file the CLI saved it in. When that
        // can't be read, what came before it isn't the end of the output.
        let (file, preview) = saved_output(&whole);
        let last = long[19_970..].join("\n");
        assert_eq!(output(&["Compiling x", &preview, ""]), last);
        assert_eq!(output(&["Compiling x", &preview]), last);
        drop(file);
        assert_eq!(output(&["Compiling x", &preview, ""]), "");
    }

    /// Issue #4447: a secret in any number of reads is redacted, also when a terminal color code,
    /// whole or itself split, comes right before it; other reads stay on lines of their own.
    #[test]
    fn a_secret_split_between_any_number_of_reads_is_redacted() {
        let (ten, twenty) = ("a1B2c3D4e5", "a1B2c3D4e5a1B2c3D4e5");
        let start = format!("ghp_{ten}");
        let redacted = "[REDACTED:github-token]";
        let ended = format!("{twenty}\nfailed");
        assert_eq!(
            background_output(&["", &format!("token {start}"), ten, &ended, ""]),
            format!("token {redacted}\nfailed")
        );
        // The read before it doesn't hide where it starts, nor the one after it where it ends.
        assert_eq!(
            background_output(&["Compiling", &start, ten, &ended]),
            format!("Compiling\n{redacted}\nfailed")
        );
        let npm = format!("npm_{ten}");
        let rest = format!("{twenty}a1B2c3");
        assert_eq!(
            background_output(&["Compiling", &npm, &rest, "failed"]),
            "Compiling\n[REDACTED:npm-token]\nfailed"
        );
        // Its first letter alone is in the next read by chance.
        assert_eq!(
            background_output(&["g", &format!("hp_{twenty}g"), &ended]),
            format!("{redacted}\nfailed")
        );
        let token = format!("{twenty}{twenty}");
        for (first, next) in [
            (format!("\u{1b}[33mghp_{ten}"), format!("{twenty}\u{1b}[0m")),
            ("\u{1b}[3".to_owned(), format!("3mghp_{token}\u{1b}[0m")),
        ] {
            assert_eq!(background_output(&["", &first, &next, ""]), redacted);
        }
    }

    /// Issue #4447: a private key longer than what is kept of an output before it is redacted is
    /// redacted, whether it ended or not, in reads and in the file the CLI saved an output in.
    #[test]
    fn a_private_key_longer_than_the_kept_output_is_redacted() {
        let body = "a1B2c3D4\n".repeat(OUTPUT_END / 4);
        let open = format!("Compiling\n-----BEGIN PGP PRIVATE KEY BLOCK-----\n{body}");
        let rest = "-----END PGP PRIVATE KEY BLOCK-----\nfailed";
        let key = format!("{open}{rest}");
        let redacted = "[REDACTED:private-key]";
        assert_eq!(background_output(&["", &key, ""]), "\nfailed");
        assert_eq!(background_output(&["", &open, ""]), redacted);
        assert_eq!(background_output(&["", &open, &body, "a1B2"]), redacted);
        assert_eq!(background_output(&[&open, &body, rest]), "\nfailed");

        assert_eq!(long_output(&key), "\nfailed");
        assert_eq!(long_output(&open), redacted);
        // One that starts more than a part of the file before its end.
        assert_eq!(long_output(&format!("{open}{}", body.repeat(10))), redacted);
    }

    /// Issue #4447: a last line longer than what is kept of an output before it is redacted keeps
    /// its end, with no part of a secret that the cut falls in.
    #[test]
    fn a_failed_command_whose_last_line_is_very_long_keeps_its_end() {
        let line = format!("{{{}}}", "\"é\":1,".repeat(OUTPUT_END / 4));
        let from = line.ceil_char_boundary(line.len() - 4096);
        assert_eq!(background_output(&["", &line, ""]), line[from..]);
        assert_eq!(long_output(&line), line[from..]);

        let secret = format!("ghp_{}", "a1B2".repeat(10));
        let cut = format!("{secret} {}", "x".repeat(OUTPUT_END - 20));
        let kept = crate::redact::end_of(&cut, OUTPUT_END);
        assert_eq!(cut[kept], cut[secret.len()..]);
    }

    /// Issue #4447: a shell call that failed or was refused keeps the tool's error, whether or
    /// not it has a result too, and says no exit code or output.
    #[test]
    fn a_failed_and_a_refused_shell_call_keep_the_tools_error() {
        let refused = "The user rejected this tool call. User feedback: denied by proofkin: \
                       ../x is outside the workspace\nRe-plan before retrying this call.";
        for (error, result) in [
            ("spawn pwsh ENOENT\nis it installed?", json!(null)),
            (refused, json!({"content": "nothing ran"})),
        ] {
            let end = json!({"success": false, "error": {"message": error}, "result": result});
            assert_eq!(
                shell_line("git status", end),
                json!({
                    "kind": "command", "ok": false, "text": "ran `git status`: failed",
                    "command": "git status", "error": error,
                })
            );
        }
    }

    /// What the runtime adds to a failed command's output when it guesses that the sandbox
    /// blocked it (#4915).
    fn runtimes_text() -> String {
        format!(
            "{}. Do not attempt workarounds (alternative paths, retries, fallback tools). If this \
             command needs broader access, ask the user to update their sandbox policy \
             (~/.copilot/settings.json) say so once and stop.",
            super::super::sandbox_notice::FIRST_WORDS
        )
    }

    /// What Activity shows of `command`, which failed having printed `own`, to which the runtime
    /// added its text: what its row says after the command, and the kind of what was blocked. Its
    /// output is its own, without the runtime's text, wherever that was.
    fn told_as_blocked(command: &str, own: &str) -> (String, Value) {
        let text = runtimes_text();
        let ended = "<exited with exit code 1>";
        let shown = [
            format!("{own}\n{text}\n{ended}"),
            format!("{text}\n{own}\n{ended}"),
            format!("{own}\n{ended}\n{text}"),
        ]
        .map(|said| {
            let end = json!({"success": true, "result": {"content": said}});
            let line = shell_line(command, end);
            assert_eq!(line["output"], own);
            assert_eq!(line["exit_code"], 1);
            assert!(!line.to_string().contains("sandbox is active"), "{line}");
            let said = line["text"].as_str().unwrap();
            let how = said.strip_prefix(&format!("ran `{command}`: ")).unwrap();
            (how.to_owned(), line["blocked"].clone())
        });
        assert_eq!(shown[0], shown[1]);
        assert_eq!(shown[0], shown[2]);
        shown[0].clone()
    }

    /// Issue #4915: the first row of its table.
    #[test]
    fn activity_says_a_build_script_that_downloads_has_no_network() {
        let own = "error: failed to run custom build command for `copilot-sdk v1.0.0`\n\n\
                   Caused by:\n  --- stderr\n  thread 'main' panicked at build.rs:45:10:\n  \
                   Failed to download https://registry.npmjs.org/@github/copilot: An attempt was \
                   made to access a socket in a way forbidden by its access permissions. \
                   (os error 10013)";
        assert_eq!(
            told_as_blocked("cargo build", own),
            (
                "failed (exit code 1). The sandbox has no network: couldn't reach \
                 registry.npmjs.org"
                    .to_owned(),
                json!("network")
            )
        );
    }

    /// Issue #4915: the second row.
    #[test]
    fn activity_says_a_test_that_opens_a_socket_here_was_blocked() {
        let own = "running 1 test\nthread 'serves' panicked at tests/ui.rs:10:5:\ncalled \
                   `Result::unwrap()` on an `Err` value: Os { code: 10013, kind: \
                   PermissionDenied, message: \"An attempt was made to access a socket in a way \
                   forbidden by its access permissions.\" }";
        assert_eq!(
            told_as_blocked("cargo test serves", own),
            (
                "failed (exit code 1). The sandbox blocks sockets on this computer".to_owned(),
                json!("socket")
            )
        );
    }

    /// Issue #4915: the third row. The change it shows may itself have the words of an error.
    #[test]
    fn activity_says_only_that_a_git_diff_failed() {
        let own = "diff --git a/src/x.rs b/src/x.rs\n@@ -1,2 +1,2 @@\n fn answers() {\n\
                   -    \"curl: (6) Could not resolve host: old.example.com\"\n\
                   +    \"cat: /etc/shadow: Permission denied\"";
        assert_eq!(
            told_as_blocked("git diff | Select-Object -First 5", own),
            ("failed (exit code 1)".to_owned(), Value::Null)
        );
    }

    /// Issue #4915: the fourth row.
    #[test]
    fn activity_says_only_that_a_test_failed_when_its_output_names_no_block() {
        let own = "test adds ... FAILED\n\nassertion `left == right` failed\n  left: 3\n right: \
                   4\n\ntest result: FAILED. 0 passed; 1 failed";
        assert_eq!(
            told_as_blocked("cargo test adds", own),
            ("failed (exit code 1)".to_owned(), Value::Null)
        );
    }

    /// Issue #4915: a real block is named; the same error without the runtime's text isn't
    /// called the sandbox's.
    #[test]
    fn activity_names_a_blocked_host_and_a_blocked_path() {
        for (command, own, says, kind) in [
            (
                "curl example.com",
                "curl: (6) Could not resolve host: example.com",
                "The sandbox has no network: couldn't reach example.com",
                "network",
            ),
            (
                "ping x",
                "connect: Network is unreachable",
                "The sandbox has no network",
                "network",
            ),
            (
                "Set-Content x",
                "Set-Content: Access to the path 'C:\\Program Files\\x.txt' is denied.",
                "The sandbox blocks this path: C:\\Program Files\\x.txt",
                "path",
            ),
            (
                "cat x",
                "cat: /home/me/.ssh/config: Permission denied",
                "The sandbox blocks this path: /home/me/.ssh/config",
                "path",
            ),
        ] {
            assert_eq!(
                told_as_blocked(command, own),
                (format!("failed (exit code 1). {says}"), json!(kind))
            );
            let said = format!("{own}\n<exited with exit code 1>");
            let line = shell_line(
                command,
                json!({"success": true, "result": {"content": said}}),
            );
            assert_eq!(
                line["text"],
                format!("ran `{command}`: failed (exit code 1)")
            );
            assert_eq!(line["blocked"], Value::Null);
        }
    }

    /// Issue #4915: the runtime's text beside an output that the CLI saved, in the tool's error,
    /// or in the read that ends a background command, is taken out too, and the reason still read.
    #[test]
    fn activity_reads_the_reason_of_a_saved_a_background_and_a_refused_command() {
        let text = runtimes_text();
        let error = "curl: (6) Could not resolve host: example.com";
        let says = "The sandbox has no network: couldn't reach example.com";
        let start: String = (1..=2000).map(|n| format!("line {n}\n")).collect();
        // The text is after the CLI's note, or in the file: at its start or its end.
        for (saved, after) in [
            (format!("{start}{error}"), format!("\n{text}")),
            (format!("{text}\n\n{start}{error}"), String::new()),
            (format!("{start}{error}\n{text}"), String::new()),
        ] {
            let (_file, preview) = saved_output(&saved);
            let said = format!("{preview}{after}\n<exited with exit code 1>");
            let end = json!({"success": true, "result": {"content": said}});
            let line = shell_line("curl x", end);
            assert!(line["text"].as_str().unwrap().ends_with(says), "{line}");
            assert!(line["output"].as_str().unwrap().ends_with(error), "{line}");
            assert!(!line.to_string().contains("sandbox is active"), "{line}");
        }

        let said = format!("{error}\n{text}");
        let end = json!({"success": false, "error": {"message": said}});
        let line = shell_line("curl x", end);
        assert_eq!(line["text"], format!("ran `curl x`: failed. {says}"));
        assert_eq!(line["error"], error);

        assert_eq!(background_output(&["", error, &text]), error);
    }

    #[test]
    fn activity_keeps_three_first_lines_and_redacts_a_note_before_truncating_it() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(dir.path()).unwrap();
        let activity = ActivityReporter::default();
        let mut events = ActivityEvents::default();
        let bearer = format!("Running checks\tBearer\t{}", "a".repeat(32));
        for content in ["Old note", "Edited parser\nhide this", &bearer] {
            events.note(
                &activity,
                &workspace,
                "assistant.message",
                &json!({"content": content}),
            );
        }
        let prefix = "é".repeat(115);
        let secret = format!("ghp_{}", "a".repeat(40));
        let message = format!("{prefix} {secret} trailing text\nnot a note");
        events.note(
            &activity,
            &workspace,
            "assistant.message",
            &json!({"content": message}),
        );
        events.note(
            &activity,
            &workspace,
            "assistant.usage",
            &json!({"content": "not a message"}),
        );
        let note = activity.snapshot().note.unwrap();
        // Redacted first, then cut after the last whole word that fits, with an ellipsis.
        assert_eq!(note, format!("{prefix} [REDACTED:github-token]…"));
        assert_eq!(
            activity.handoff().1,
            [
                "Edited parser",
                "Running checks Bearer [REDACTED:bearer-token]",
                &note,
            ]
        );
    }

    #[test]
    fn a_run_check_call_in_progress_pauses_the_runs_hour_for_at_most_a_calls_limit() {
        const START: &str = "tool.execution_start";
        const END: &str = "tool.execution_complete";
        // An MCP tool call's start as the CLI says it, and one of the checks' run_check.
        let mcp = |id: &str, server: &str, tool: &str| {
            json!({ "toolCallId": id, "toolName": format!("{server}-{tool}"),
                "mcpServerName": server, "mcpToolName": tool, "arguments": { "name": "claims" } })
        };
        let run_check = |id: &str| mcp(id, "mcp-proofkin-checks", "run_check");
        let ended = |id: &str| json!({ "toolCallId": id, "success": true });
        let shell = json!({ "toolCallId": "c", "toolName": "powershell", "arguments": {} });
        let started = Instant::now();
        let mut calls = CheckCalls::default();

        // Another MCP server's tool, another tool of the checks' server, or a built-in tool
        // isn't one of the model's checks.
        calls.note(START, &mcp("a", "mcp-docs", "run_check"), started);
        calls.note(START, &mcp("b", "mcp-proofkin-checks", "other"), started);
        calls.note(START, &shell, started);
        assert!(!calls.waiting(started));

        // A run_check call is in progress until the complete event with its toolCallId.
        calls.note(START, &run_check("d"), started);
        let later = started + Duration::from_secs(20 * 60);
        assert!(calls.waiting(later));
        calls.note(END, &ended("c"), later);
        let progress = json!({ "toolCallId": "d", "progressMessage": "running claims" });
        calls.note("tool.execution_progress", &progress, later);
        assert!(calls.waiting(later));
        calls.note(END, &ended("d"), later);
        assert!(!calls.waiting(later));

        // One whose end the watcher missed pauses the hour no longer than a call can take.
        calls.note(START, &run_check("e"), started);
        let longest = crate::checks_mcp::CALL_TIMEOUT;
        assert!(calls.waiting(started + longest - Duration::from_secs(1)));
        assert!(!calls.waiting(started + longest));
    }

    #[test]
    fn shell_runs_in_an_offline_sandbox_without_bypass() {
        let config = serde_json::to_value(offline(None)).unwrap();
        assert_eq!(config["enabled"], true);
        assert_eq!(config["allowBypass"], false);
        assert_eq!(
            config["sandboxMcpServers"], false,
            "MCP servers (the owner's, and the task's checks) run with the owner's rights"
        );
        assert_eq!(config["userPolicy"]["network"]["allowOutbound"], false);
        assert_eq!(config["userPolicy"]["network"]["allowLocalNetwork"], false);
        assert!(config["userPolicy"]["filesystem"]["deniedPaths"].is_array());
        let without = sandbox_config(false, None, &BuildTools::from_env());
        let without = serde_json::to_value(without).unwrap();
        assert!(
            policy_paths(&without, "deniedPaths").is_empty(),
            "older Windows backends refuse any command under a policy with denied paths"
        );

        let supported = SandboxSupport::Supported { denied_paths: true };
        assert!(supported.denied_paths());
        let old_windows = SandboxSupport::Supported {
            denied_paths: false,
        };
        assert!(!old_windows.denied_paths());
        assert_eq!(SandboxSupport::Unknown.denied_paths(), !cfg!(windows));

        let (_dir, ws) = workspace();
        let bypass = json!({
            "kind": "shell",
            "fullCommandText": "cargo test",
            "requestSandboxBypass": true,
        });
        assert!(refusal(Access::Full, &ws, Some(&Shell), &bypass).is_some());
    }

    /// The paths a sandbox config lists under `key` in its filesystem policy, if any.
    fn policy_paths(config: &Value, key: &str) -> Vec<PathBuf> {
        let Some(paths) = config["userPolicy"]["filesystem"][key].as_array() else {
            return Vec::new();
        };
        paths
            .iter()
            .map(|path| PathBuf::from(path.as_str().unwrap()))
            .collect()
    }

    #[test]
    fn the_shell_may_read_cargos_config_but_not_its_home_or_credentials() {
        let home = tempfile::tempdir().unwrap();
        let (cargo, rustup) = (home.path().join(".cargo"), home.path().join(".rustup"));
        for folder in [&cargo, &rustup] {
            std::fs::create_dir(folder).unwrap();
        }
        let ssh = home.path().join(".ssh");
        let policy = |deny_secrets: bool, rust: &RustToolchain| {
            let config = sandbox_policy(
                deny_secrets,
                vec![ssh.clone()],
                rust,
                &BuildTools::default(),
                None,
            );
            serde_json::to_value(config).unwrap()
        };
        let rust = RustToolchain::locate(None, None, Some(home.path()));

        let config = policy(true, &rust);
        assert_eq!(
            policy_paths(&config, "readonlyPaths"),
            std::slice::from_ref(&rustup),
            "nothing of Cargo's home without a config file"
        );
        assert_eq!(
            policy_paths(&config, "deniedPaths"),
            std::slice::from_ref(&ssh)
        );

        let (cargo_config, legacy_config) = (cargo.join("config.toml"), cargo.join("config"));
        let (token, legacy_token) = (cargo.join("credentials.toml"), cargo.join("credentials"));
        for file in [&cargo_config, &legacy_config, &token, &legacy_token] {
            std::fs::write(file, "").unwrap();
        }
        let readable = [cargo_config.clone(), legacy_config.clone(), rustup.clone()];
        let config = policy(true, &rust);
        assert_eq!(
            policy_paths(&config, "readonlyPaths"),
            readable,
            "Cargo's config files, never its home"
        );
        assert_eq!(
            policy_paths(&config, "deniedPaths"),
            [ssh.clone(), token, legacy_token]
        );
        assert!(
            policy_paths(&config, "readwritePaths").is_empty(),
            "writes stay in the workspace, temp and tool caches"
        );

        // Where the sandbox can't deny paths, the same grants hold no credentials.
        let config = policy(false, &rust);
        assert_eq!(policy_paths(&config, "readonlyPaths"), readable);
        assert!(policy_paths(&config, "deniedPaths").is_empty());

        // A Rustup home that holds Cargo's home and a credential store isn't granted.
        let wide = RustToolchain::locate(None, Some(home.path().as_os_str()), Some(home.path()));
        for deny_secrets in [true, false] {
            let config = policy(deny_secrets, &wide);
            assert_eq!(
                policy_paths(&config, "readonlyPaths"),
                [cargo_config.clone(), legacy_config.clone()],
                "denying paths: {deny_secrets}"
            );
        }

        // Cargo's config is read, and its credentials denied, in its home wherever it is.
        let moved = tempfile::tempdir().unwrap();
        let moved_config = moved.path().join("config.toml");
        let moved_token = moved.path().join("credentials.toml");
        for file in [&moved_config, &moved_token] {
            std::fs::write(file, "").unwrap();
        }
        let rust = RustToolchain::locate(Some(moved.path().as_os_str()), None, Some(home.path()));
        let config = policy(true, &rust);
        assert_eq!(
            policy_paths(&config, "readonlyPaths"),
            [moved_config, rustup]
        );
        assert_eq!(policy_paths(&config, "deniedPaths"), [ssh, moved_token]);
    }

    #[test]
    fn the_model_may_read_the_sources_of_cargos_crates_only_and_not_write_them() {
        let (home, moved, dir) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        let (ssh, rustup) = (home.path().join(".ssh"), home.path().join(".rustup"));
        std::fs::create_dir(&rustup).unwrap();
        // CARGO_HOME unset (~/.cargo), and set to another folder.
        let default_cargo = home.path().join(".cargo");
        for (var, cargo) in [
            (None, default_cargo.as_path()),
            (Some(moved.path().as_os_str()), moved.path()),
        ] {
            let sources = [
                cargo.join("registry").join("src"),
                cargo.join("git").join("checkouts"),
            ];
            let crate_folder = sources[0].join("index.crates.io-0123").join("dep-1.0.0");
            for folder in [
                &crate_folder,
                &sources[1],
                &cargo.join("registry").join("cache"),
            ] {
                std::fs::create_dir_all(folder).unwrap();
            }
            let source = crate_folder.join("lib.rs");
            let (cargo_config, token) = (cargo.join("config.toml"), cargo.join("credentials.toml"));
            for file in [&source, &cargo_config, &token] {
                std::fs::write(file, "").unwrap();
            }
            let rust = RustToolchain::locate(var, None, Some(home.path()));
            let tools = BuildTools::default();
            let config = sandbox_policy(true, vec![ssh.clone()], &rust, &tools, None);
            let config = serde_json::to_value(config).unwrap();
            let [registry_src, checkouts] = sources.clone();
            assert_eq!(
                policy_paths(&config, "readonlyPaths"),
                [
                    cargo_config.clone(),
                    registry_src,
                    checkouts,
                    rustup.clone()
                ],
                "Cargo's config, the sources of its crates and Rustup, never Cargo's home"
            );
            assert_eq!(
                policy_paths(&config, "deniedPaths"),
                [ssh.clone(), token.clone()]
            );
            assert!(policy_paths(&config, "readwritePaths").is_empty());

            // The model's tools and commands may read the sources too, and only read them.
            let secrets = || vec![ssh.clone()];
            let ws = task_workspace(dir.path(), Access::Full, secrets(), &rust, &tools).unwrap();
            let path = source.to_string_lossy().into_owned();
            let read = |path: &str| json!({ "kind": "read", "path": path });
            assert_eq!(refusal(Access::Full, &ws, Some(&Read), &read(&path)), None);
            let folder = sources[1].to_string_lossy().into_owned();
            assert_eq!(
                refusal(Access::Full, &ws, Some(&Read), &read(&folder)),
                None
            );
            let cat = json!({
                "kind": "shell",
                "fullCommandText": format!("cat {path}"),
                "possiblePaths": [&path],
                "possibleUrls": [],
            });
            assert_eq!(refusal(Access::Full, &ws, Some(&Shell), &cat), None);
            let write = json!({ "kind": "write", "fileName": &path });
            assert!(refusal(Access::Full, &ws, Some(&Write), &write).is_some());
            for other in [
                cargo.to_path_buf(),
                token.clone(),
                cargo_config.clone(),
                cargo.join("registry").join("cache"),
            ] {
                let other = other.to_string_lossy().into_owned();
                assert!(
                    refusal(Access::Full, &ws, Some(&Read), &read(&other)).is_some(),
                    "{other} should not be readable"
                );
            }

            // Without a shell, and so without the sandbox, reads stay in the workspace.
            let access = Access::WorkspaceWrite;
            let ws = task_workspace(dir.path(), access, secrets(), &rust, &tools).unwrap();
            assert!(refusal(access, &ws, Some(&Read), &read(&path)).is_some());
        }
    }

    /// #3343: with `CARGO_HOME` and `RUSTUP_HOME` unset and `~/.cargo` and `~/.rustup` linked,
    /// the sandbox grants the toolchain by the targets too, and never Cargo's home; Cargo's
    /// credentials are denied by both paths. A shell command may run a toolchain's program by
    /// its full path, by either path, but not name the homes.
    #[test]
    fn toolchain_homes_that_are_junctions_are_read_by_their_targets_and_their_programs_run() {
        use crate::llm::policy::tests::link_dir;

        let (home, drive, dir) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        let (cargo_target, rustup_target) =
            (drive.path().join("cargo"), drive.path().join("rustup"));
        let toolchain_bin = Path::new("toolchains").join("stable").join("bin");
        for folder in [cargo_target.join("bin"), rustup_target.join(&toolchain_bin)] {
            std::fs::create_dir_all(folder).unwrap();
        }
        for file in [
            cargo_target.join("bin").join("cargo.exe"),
            cargo_target.join("config.toml"),
            cargo_target.join("credentials"),
            cargo_target.join("credentials.toml"),
            rustup_target.join(&toolchain_bin).join("rustfmt.exe"),
        ] {
            std::fs::write(&file, "").unwrap();
            #[cfg(unix)]
            if file.extension().is_some_and(|ext| ext == "exe") {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        let (cargo, rustup) = (home.path().join(".cargo"), home.path().join(".rustup"));
        link_dir(&cargo_target, &cargo);
        link_dir(&rustup_target, &rustup);
        let real = |path: &Path| crate::work_folders::plain(&path.canonicalize().unwrap());
        let (real_cargo, real_rustup) = (real(&cargo_target), real(&rustup_target));
        let ssh = home.path().join(".ssh");

        let rust = RustToolchain::locate(None, None, Some(home.path()));
        // A build tool reached by another link must not grant the whole drive folder.
        let tools = home.path().join("tools");
        link_dir(drive.path(), &tools);
        let build = BuildTools {
            msvc_folders: vec![tools],
            ..BuildTools::default()
        };
        for deny_secrets in [true, false] {
            let config = sandbox_policy(deny_secrets, vec![ssh.clone()], &rust, &build, None);
            let config = serde_json::to_value(config).unwrap();
            assert!(policy_paths(&config, "readwritePaths").is_empty());
            assert_eq!(
                policy_paths(&config, "readonlyPaths"),
                [
                    cargo.join("config.toml"),
                    real_cargo.join("config.toml"),
                    rustup.clone(),
                    real_rustup.clone(),
                ],
                "Cargo's config and Rustup's home by both paths, never Cargo's home"
            );
            let denied = policy_paths(&config, "deniedPaths");
            match deny_secrets {
                true => assert_eq!(
                    denied,
                    [
                        ssh.clone(),
                        cargo.join("credentials.toml"),
                        real_cargo.join("credentials.toml"),
                        cargo.join("credentials"),
                        real_cargo.join("credentials"),
                    ]
                ),
                false => assert!(denied.is_empty()),
            }
        }

        let secrets = vec![ssh.clone()];
        let ws = task_workspace(dir.path(), Access::Full, secrets, &rust, &build).unwrap();
        let shell = |path: &Path, args: &str| {
            let path = path.to_string_lossy().into_owned();
            json!({
                "kind": "shell",
                "fullCommandText": if cfg!(windows) {
                    format!("& '{path}' {args}")
                } else {
                    format!("'{path}' {args}")
                },
                "possiblePaths": [&path],
                "possibleUrls": [],
            })
        };
        for rustfmt in
            [&rustup, &real_rustup].map(|root| root.join(&toolchain_bin).join("rustfmt.exe"))
        {
            let run = shell(&rustfmt, "--edition 2024 --check src/lib.rs");
            assert_eq!(
                refusal(Access::Full, &ws, Some(&Shell), &run),
                None,
                "{run}"
            );
        }
        for cargo_exe in [&cargo, &real_cargo].map(|root| root.join("bin").join("cargo.exe")) {
            let run = shell(&cargo_exe, "--version");
            assert_eq!(
                refusal(Access::Full, &ws, Some(&Shell), &run),
                None,
                "{run}"
            );
        }
        for path in [
            cargo.clone(),
            real_cargo.clone(),
            rustup.clone(),
            real_rustup.clone(),
            cargo.join("credentials.toml"),
            real_cargo.join("credentials.toml"),
            cargo.join("credentials"),
            real_cargo.join("credentials"),
            rustup.join(toolchain_bin),
        ] {
            let run = shell(Path::new("dir"), &path.to_string_lossy());
            assert!(
                refusal(Access::Full, &ws, Some(&Shell), &run).is_some(),
                "{run} should be refused"
            );
        }
    }

    /// Issue #1319: from the linker a discovery found and the `PATH` Node.js is on, the
    /// sandbox lets the shell read and run, never write, the linker's folders in Visual Studio
    /// and Windows Kits (with Visual C++'s, which `VCINSTALLDIR` names, #1524) and Node.js's
    /// folder, and nothing else of them; a credential store stays denied, even inside such a
    /// folder. Each shell command gets the model's temp folder, which is in its workspace.
    #[test]
    fn the_shell_may_read_and_run_the_linker_sdk_and_node_folders_only_and_gets_its_temp_folder() {
        let root = tempfile::tempdir().unwrap();
        let vs = root.path().join("Microsoft Visual Studio").join("2022");
        let vc = vs.join("BuildTools").join("VC");
        let msvc = vc.join("Tools").join("MSVC");
        let (linker_bin, vc_lib) = (msvc.join("bin").join("x64"), msvc.join("lib").join("x64"));
        let kits = root.path().join("Windows Kits").join("10");
        let (ucrt, um) = (kits.join("Lib").join("ucrt"), kits.join("Lib").join("um"));
        let sdk_bin = kits.join("bin").join("x64");
        // What the linker's LIB and PATH hold of the rest of the machine.
        let (tools_bin, git_bin) = (root.path().join("tools"), root.path().join("Git"));
        let node_dir = root.path().join("nodejs");
        for folder in [
            &linker_bin,
            &vc_lib,
            &ucrt,
            &um,
            &sdk_bin,
            &tools_bin,
            &git_bin,
            &node_dir,
        ] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let node_name = if cfg!(windows) { "node.exe" } else { "node" };
        std::fs::write(node_dir.join(node_name), "").unwrap();
        let found = crate::llm::policy::FoundLinker {
            linker: linker_bin.join("link.exe"),
            lib: vec![vc_lib.clone(), ucrt.clone(), um.clone(), tools_bin.clone()],
            path: vec![
                linker_bin.clone(),
                sdk_bin.clone(),
                vs.join("missing"),
                git_bin.clone(),
                root.path().to_path_buf(),
            ],
            ..Default::default()
        };
        let search = crate::llm::policy::tools::Search {
            windows: true,
            program_files: None,
            path: Some(std::env::join_paths([&git_bin, &node_dir]).unwrap()),
            tools: None,
            user_tools: None,
            version: &|_| Some("v24.1.0".to_owned()),
            behind: &|_| None,
        };
        let tools = BuildTools::locate(Some(found), Some(&search));
        let msvc_folders = [
            linker_bin.clone(),
            vc_lib.clone(),
            ucrt.clone(),
            um.clone(),
            sdk_bin.clone(),
            vc.clone(),
        ];
        assert_eq!(tools.msvc_folders, msvc_folders);
        let node = tools.node.clone().expect("Node.js").folder;
        assert_eq!(
            std::fs::canonicalize(&node).unwrap(),
            std::fs::canonicalize(&node_dir).unwrap()
        );

        // A credential store in the SDK's folder keeps it from being granted.
        let ssh = root.path().join("home").join(".ssh");
        let token = um.join(".azure");
        let rust = RustToolchain::default();
        let config = sandbox_policy(true, vec![ssh.clone(), token.clone()], &rust, &tools, None);
        let config = serde_json::to_value(config).unwrap();
        let readable = [node, linker_bin, vc_lib, ucrt, sdk_bin, vc];
        assert_eq!(policy_paths(&config, "readonlyPaths"), readable);
        assert_eq!(policy_paths(&config, "deniedPaths"), [ssh.clone(), token]);
        assert!(
            policy_paths(&config, "readwritePaths").is_empty(),
            "no write grant: the temp folder is in the workspace"
        );
        let config = sandbox_policy(false, vec![ssh], &rust, &tools, None);
        let config = serde_json::to_value(config).unwrap();
        assert!(policy_paths(&config, "readonlyPaths").contains(&um));
        assert!(policy_paths(&config, "deniedPaths").is_empty());
        let config = sandbox_policy(true, Vec::new(), &rust, &BuildTools::default(), None);
        let config = serde_json::to_value(config).unwrap();
        assert!(policy_paths(&config, "readonlyPaths").is_empty());

        // The shell's TMP and TEMP are the model's temp folder, in its workspace.
        let (dir, ws) = workspace();
        let temp = temp_folder(dir.path());
        assert_eq!(temp, dir.path().join(".proofkin-tmp"));
        let hooks = TaskHooks {
            access: Access::Full,
            workspace: ws.clone(),
            mcp: BTreeMap::new(),
            temp: Some(temp.clone()),
            cuts_outputs: false,
        };
        let shown = temp.to_string_lossy();
        for (tool, set) in [
            (
                "powershell",
                format!("$env:TMP = '{shown}'; $env:TEMP = '{shown}'; "),
            ),
            (
                "bash",
                format!("export TMP='{shown}' TEMP='{shown}' TMPDIR='{shown}'; "),
            ),
        ] {
            let args = json!({ "command": "cargo test --locked", "description": "Run tests" });
            let output = hooks.before_tool(tool, &args).expect("the command changed");
            assert_eq!(output.permission_decision, None);
            let changed = output.modified_args.expect("its arguments");
            assert_eq!(changed["description"], "Run tests");
            let command = changed["command"].as_str().unwrap();
            assert!(command.contains(&set), "{command}");
            assert!(
                command.ends_with(&format!("{set}cargo test --locked")),
                "{command}"
            );
            assert!(
                command.contains(&*shown),
                "the folder is made first: {command}"
            );
            assert_eq!(
                hooks.before_tool(tool, &changed).map(|o| o.modified_args),
                None,
                "a command that has it already"
            );
            let shell = json!({
                "kind": "shell",
                "fullCommandText": command,
                "possibleUrls": [],
            });
            assert_eq!(refusal(Access::Full, &ws, Some(&Shell), &shell), None);
        }
        assert_eq!(ws.check_write(&shown), None);
        assert!(
            hooks
                .before_tool("view", &json!({ "path": "src" }))
                .is_none()
        );
    }

    /// Issue #4895: the sandbox lets the shell read and run, never write, the folders of the
    /// PowerShell 7, Node.js and Python (#4894) the table finds, the machine's or Proofkin's
    /// copies, unless one lies in a denied path, by its name or behind a link. Off Windows they
    /// get no grant.
    #[test]
    fn the_shell_may_read_and_run_the_powershell_and_node_found_outside_every_denied_path() {
        use crate::llm::policy::tools::{NODE, POWERSHELL, PYTHON, tests::FakeMachine};
        let mut machine = FakeMachine::new();
        let (pwsh_copy, node_copy) = (machine.bring(&POWERSHELL), machine.bring(&NODE));
        let granted = |machine: &FakeMachine, windows: bool, secret: PathBuf| {
            let tools = BuildTools::locate(None, Some(&machine.search(windows)));
            let rust = RustToolchain::default();
            let config = sandbox_policy(true, vec![secret], &rust, &tools, None);
            let config = serde_json::to_value(config).unwrap();
            assert!(policy_paths(&config, "readwritePaths").is_empty());
            policy_paths(&config, "readonlyPaths")
        };
        let ssh = machine.root.path().join("home").join(".ssh");
        let copies = [pwsh_copy.clone(), node_copy.clone()];
        assert_eq!(granted(&machine, true, ssh.clone()), copies);
        assert!(granted(&machine, false, ssh.clone()).is_empty());
        let copies = pwsh_copy.parent().unwrap().to_path_buf();
        assert_eq!(granted(&machine, true, copies.clone()), [node_copy]);
        let linked = machine.root.path().join("linked");
        crate::llm::policy::tests::link_dir(&copies, &linked);
        assert_eq!(granted(&machine, true, linked).len(), 1);

        let pwsh = machine.install("Program Files/PowerShell/7", "pwsh.exe", "7.6.0");
        let node = machine.node_on_path("nodejs", "v22.1.0");
        let python = machine.bring(&PYTHON);
        let python3 = BuildTools::locate(None, Some(&machine.search(true))).python3;
        let folders = [pwsh, node, python, python3.unwrap()];
        assert_eq!(granted(&machine, true, ssh), folders);
    }

    /// Issue #1524: from the toolset a discovery found, which gives `PATH`, `LIB` and `INCLUDE`
    /// but not `LIBPATH` or `VCINSTALLDIR`, the Copilot CLI, whose environment the model's shell
    /// gets, starts with the MSVC environment a developer prompt has: `PATH` with the toolset's
    /// `bin\HostX64\x64` and the Windows SDK's `bin` first, `LIB` and `INCLUDE` as discovery
    /// gives them, `LIBPATH` with the toolset's library folder, and `VCINSTALLDIR` naming
    /// Visual C++'s folder, with which rustc and build scripts take the tools from `PATH`.
    #[tokio::test]
    async fn the_copilot_cli_starts_with_a_developer_prompts_msvc_environment_from_the_toolset() {
        use crate::llm::policy::tests::FakeMsvc;
        use std::ffi::OsString;
        let root = tempfile::tempdir().unwrap();
        let msvc = FakeMsvc::new(root.path());
        let tools = BuildTools::locate(Some(msvc.found()), None);
        assert_eq!(tools.compiler, Some(msvc.bin.join("cl.exe")));
        let env = cli::shell_env(&tools, &RustToolchain::default(), std::env::var_os("PATH"))
            .await
            .unwrap();
        let options = client_options(Path::new("copilot"), &env, None);
        let Some(copilot_sdk::RuntimeConnection::SpawnedStdio(process)) = &options.runtime else {
            panic!("the CLI runs as a child process");
        };
        let child_env = process.env.as_ref().expect("the CLI gets an environment");
        // A variable's values in the CLI's environment, by this platform's case rules.
        let values = |name: &str| -> Vec<OsString> {
            child_env
                .iter()
                .filter(|(key, _)| {
                    if cfg!(windows) {
                        key.eq_ignore_ascii_case(name)
                    } else {
                        key == name
                    }
                })
                .map(|(_, value)| value.clone())
                .collect()
        };
        let joined = |folders: &[&PathBuf]| [std::env::join_paths(folders).unwrap()];
        let [ucrt_lib, um_lib] = &msvc.sdk_lib;
        let [ucrt_include, um_include] = &msvc.sdk_include;
        let [other_bin, other_lib, other_include, other_libpath] = &msvc.elsewhere;
        assert_eq!(
            values("PATH"),
            joined(&[&msvc.bin, &msvc.sdk_bin, other_bin]),
            "the developer prompt's, in place of this process's"
        );
        assert_eq!(
            values("LIB"),
            joined(&[&msvc.lib, ucrt_lib, um_lib, other_lib])
        );
        assert_eq!(
            values("INCLUDE"),
            joined(&[&msvc.include, ucrt_include, um_include, other_include])
        );
        assert_eq!(
            values("LIBPATH"),
            joined(&[&msvc.lib, other_libpath]),
            "the toolset's library folder, then this process's"
        );
        assert_eq!(
            values("VCINSTALLDIR"),
            [msvc.vc.join("").into_os_string()],
            "Visual C++'s folder, ending in a separator as in a developer prompt"
        );
    }

    /// Issue #1524: the sandbox lets the shell read and run, never write, each folder in
    /// Visual Studio and Windows Kits that the MSVC environment the Copilot CLI starts with
    /// names: the toolset's `bin`, where `link.exe` and `cl.exe` are, its library and `include`
    /// folders, the Windows SDK's `bin`, libraries and headers, and Visual C++'s folder.
    #[test]
    fn the_sandbox_grants_read_only_the_msvc_environments_folders_in_visual_studio_and_kits() {
        use crate::llm::policy::tests::FakeMsvc;
        let root = tempfile::tempdir().unwrap();
        let msvc = FakeMsvc::new(root.path());
        let tools = BuildTools::locate(Some(msvc.found()), None);
        let [ucrt_lib, um_lib] = msvc.sdk_lib.clone();
        let [ucrt_include, um_include] = msvc.sdk_include.clone();
        let readable = [
            msvc.bin.clone(),
            msvc.lib.clone(),
            ucrt_lib,
            um_lib,
            msvc.sdk_bin.clone(),
            msvc.include.clone(),
            ucrt_include,
            um_include,
            msvc.vc.clone(),
        ];
        let ssh = root.path().join("home").join(".ssh");
        let rust = RustToolchain::default();
        for deny_secrets in [true, false] {
            let config = sandbox_policy(deny_secrets, vec![ssh.clone()], &rust, &tools, None);
            let config = serde_json::to_value(config).unwrap();
            assert_eq!(
                policy_paths(&config, "readonlyPaths"),
                readable,
                "denying paths: {deny_secrets}"
            );
            assert!(
                policy_paths(&config, "readwritePaths").is_empty(),
                "read and run, never write"
            );
        }
    }

    /// Issue #1524: the folders the MSVC environment's variables hold of the rest of the
    /// machine, outside Visual Studio and Windows Kits, get no access, though the Copilot CLI
    /// starts with them on its variables; nor do the folders of a toolset outside a folder
    /// named `Microsoft Visual Studio…`, Visual C++'s among them.
    #[test]
    fn folders_the_msvc_environment_names_outside_visual_studio_and_windows_kits_get_no_access() {
        use crate::llm::policy::tests::FakeMsvc;
        let root = tempfile::tempdir().unwrap();
        let msvc = FakeMsvc::new(root.path());
        let granted = |tools: &BuildTools| {
            let config = sandbox_policy(true, Vec::new(), &RustToolchain::default(), tools, None);
            policy_paths(&serde_json::to_value(config).unwrap(), "readonlyPaths")
        };
        let tools = BuildTools::locate(Some(msvc.found()), None);
        let readable = granted(&tools);
        for folder in &msvc.elsewhere {
            assert!(
                tools
                    .msvc_env
                    .iter()
                    .any(|(_, named)| named.contains(folder)),
                "{} is on a variable",
                folder.display()
            );
            assert!(
                !readable
                    .iter()
                    .any(|path| path.starts_with(folder) || folder.starts_with(path)),
                "{} gets no access",
                folder.display()
            );
        }

        // A toolset installed elsewhere: only the Windows SDK's folders are granted.
        let vc = root.path().join("BuildTools").join("VC");
        let toolset = vc.join("Tools").join("MSVC").join("14.44.35207");
        let bin = toolset.join("bin").join("HostX64").join("x64");
        let (lib, include) = (toolset.join("lib").join("x64"), toolset.join("include"));
        for folder in [&bin, &lib, &include] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let mut found = msvc.found();
        found.linker = bin.join("link.exe");
        found.compiler = Some(bin.join("cl.exe"));
        found.path[0] = bin;
        found.lib[0] = lib;
        found.include[0] = include;
        let tools = BuildTools::locate(Some(found), None);
        let [ucrt_lib, um_lib] = msvc.sdk_lib.clone();
        let [ucrt_include, um_include] = msvc.sdk_include.clone();
        let sdk = [
            ucrt_lib,
            um_lib,
            msvc.sdk_bin.clone(),
            ucrt_include,
            um_include,
        ];
        assert_eq!(granted(&tools), sdk);
        let env = tools.developer_env();
        assert!(
            env.contains(&("VCINSTALLDIR".to_owned(), vc.join("").into_os_string())),
            "the CLI still starts with Visual C++'s folder: {env:?}"
        );
    }

    /// #1401: a fake Copilot CLI gets a file attachment, Copilot's own option for images (the
    /// CLI's `--attachment`), for each of a task's images: its file in the task's temp folder,
    /// named by the runner, holding the image while the model runs. They go with the run, and
    /// the task's commit has only the model's work. A model Copilot doesn't list as taking
    /// images, or its unknown default, never gets any.
    #[tokio::test]
    async fn a_fake_copilot_cli_gets_an_attachment_for_each_image_in_the_temp_folder_never_committed()
     {
        let repo = crate::worktree::tests::repo().await;
        let root = tempfile::tempdir().unwrap();
        let wt = crate::worktree::Worktree::create(repo.path(), root.path(), "p2p/boss/1-1")
            .await
            .unwrap();
        let sees = crate::models::Offered {
            id: "sees".into(),
            vision: Some(true),
            ..Default::default()
        };
        let fake = fake_cli::FakeCli::start(wt.path.clone(), true, vec![sees]);
        let backend = &fake.backend;
        let mut task = LlmTask::new(Provider::Copilot, "describe the screenshots");
        task.model = Some("sees".into());
        task.images = crate::llm::images::tests::sent();
        backend.takes_images(task.model.as_deref()).await.unwrap();
        let ran = backend
            .run(
                &task,
                Access::WorkspaceWrite,
                &wt.path,
                &BTreeMap::new(),
                &[],
                None,
                None,
                None,
            )
            .await
            .unwrap();
        let sent = fake.sent();
        assert_eq!(ran.output, fake_cli::answer(&sent[0]));
        assert!(
            ran.output.contains(&format!(
                "evil.png (sha256 {})",
                crate::evidence::sha256_hex(&task.images[0].data)
            )),
            "the model's answer names each image it was given: {}",
            ran.output
        );
        assert_eq!(sent.len(), 1, "one message");
        let temp = std::path::absolute(temp_folder(&wt.path)).unwrap();
        let attached = &sent[0];
        assert_eq!(attached.len(), task.images.len(), "one attachment each");
        for (file, image) in attached.iter().zip(&task.images) {
            let attachment = &file["attachment"];
            assert_eq!(attachment["type"], "file");
            let path = PathBuf::from(attachment["path"].as_str().unwrap());
            assert!(path.starts_with(&temp), "{path:?}");
            assert!(
                path.file_name()
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .starts_with("image-")
            );
            assert_eq!(file["held"], crate::evidence::sha256_hex(&image.data));
        }
        let shown: Vec<&Value> = attached
            .iter()
            .map(|f| &f["attachment"]["displayName"])
            .collect();
        assert_eq!(shown, [&json!("evil.png"), &json!("diagram.gif")]);
        assert!(!temp.exists(), "they go with the run");
        let (record, patch) = wt.commit("task 1").await.unwrap();
        assert_eq!(record.files, ["notes.md"]);
        assert!(record.left_out.is_empty(), "{:?}", record.left_out);
        assert!(!patch.unwrap().contains("image-1"));

        assert!(backend.takes_images(Some("blind")).await.is_err());
        assert!(backend.takes_images(None).await.is_err());
    }

    /// #1614: while a Copilot run's model works, its session is marked as running in the
    /// backend's Copilot home, so no housekeeping pass removes its log, in this process or
    /// another; and the run tells its task the session's id, so the agent keeps the log while
    /// the task runs or its result waits for its requester. The mark goes with the run.
    #[tokio::test]
    async fn a_copilot_run_marks_its_session_as_running_and_tells_its_task_the_sessions_id() {
        let workspace = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let fake = fake_cli::FakeCli::start_in(
            workspace.path().to_owned(),
            false,
            Vec::new(),
            Some(home.path().to_owned()),
        );
        let sessions = crate::housekeeping::SessionIds::default();
        let task = LlmTask::new(Provider::Copilot, "say done");
        fake.backend
            .run(
                &task,
                Access::ReadOnly,
                workspace.path(),
                &BTreeMap::new(),
                &[],
                None,
                Some(&sessions),
                None,
            )
            .await
            .unwrap();
        let ids = sessions.ids();
        assert_eq!(ids.len(), 1, "the task is told its run's session: {ids:?}");
        assert_eq!(
            fake.live(),
            [(ids[0].clone(), true)],
            "marked as running while its model works"
        );
        assert!(
            !crate::housekeeping::is_live(home.path(), &ids[0]),
            "the mark goes with the run"
        );
    }
}
