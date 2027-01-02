//! Finding and starting the Copilot CLI agents use: the one found, or another one here that
//! speaks this build's protocol.

use std::ffi::{OsStr, OsString};
use std::process::Stdio;

use copilot_sdk::{ClientMode, ClientOptions, RuntimeConnection, SpawnedProcessOptions};

use super::*;
use crate::llm::policy::tools::NODE_NAMES;
use crate::profile::{INHERITED_CREDENTIAL_VARS, MODEL_SHELL_VAR};

/// Why there is no Copilot CLI to start.
const NO_CLI: &str = "Copilot CLI not found; install it or set COPILOT_CLI_PATH";

/// `COPILOT_CLI_PATH`, else `copilot` on `PATH` (the SDK itself does not search `PATH`).
pub fn find_copilot_cli() -> Result<PathBuf> {
    pinned_copilot_cli()
        .or_else(default_copilot_cli)
        .context(NO_CLI)
}

/// The Copilot CLI that `COPILOT_CLI_PATH` names, if it is set.
fn pinned_copilot_cli() -> Option<PathBuf> {
    std::env::var_os("COPILOT_CLI_PATH").map(PathBuf::from)
}

/// `copilot` on `PATH`: the Copilot CLI used unless `COPILOT_CLI_PATH` names another.
fn default_copilot_cli() -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["copilot.exe", "copilot.cmd"]
    } else {
        &["copilot"]
    };
    std::env::var_os("PATH")
        .iter()
        .flat_map(std::env::split_paths)
        .flat_map(|dir| names.iter().map(move |n| dir.join(n)))
        .find(|p| p.is_file())
}

/// `path` (a `PATH`) with the folder of the Node.js that its `node` really runs first, when
/// that `node` is a version manager's shim (nvm for Windows, Volta): inside the model's
/// sandboxed shell a shim may not find which version to run, and the shell has no Node.js
/// (#17). None when nothing changes: no `node`, or it is the real one.
pub(super) async fn path_with_real_node(path: &OsStr) -> Option<OsString> {
    let found = std::env::split_paths(path)
        .flat_map(|dir| NODE_NAMES.iter().map(move |n| dir.join(n)))
        .find(|p| p.is_file())?;
    let mut command = tokio::process::Command::new(&found);
    command
        .args(["-p", "process.execPath"])
        .env("PATH", path)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(10), command.output())
        .await
        .ok()?
        .ok()?;
    let real = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    if !out.status.success() || !real.is_absolute() || !real.is_file() {
        return None;
    }
    let dir = real.parent()?;
    if found.parent() == Some(dir) {
        return None;
    }
    prepend_path(dir, std::env::split_paths(path)).ok()
}

fn prepend_path(
    dir: &Path,
    path: impl Iterator<Item = PathBuf>,
) -> Result<OsString, std::env::JoinPathsError> {
    let rest = path.filter(|d| d != dir);
    std::env::join_paths(std::iter::once(dir.to_path_buf()).chain(rest))
}

/// That a Copilot CLI didn't start because it speaks another protocol than this build: the
/// CLI updates itself, so it can get ahead of this build's SDK, and `COPILOT_CLI_PATH` can
/// name one that is behind it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Mismatch {
    /// The CLI's protocol version.
    server: u32,
    /// The first protocol version this build speaks.
    min: u32,
    /// The last protocol version this build speaks.
    max: u32,
}

impl Mismatch {
    /// The mismatch, if that's why the CLI didn't start.
    fn of(e: &copilot_sdk::Error) -> Option<Self> {
        use copilot_sdk::{ErrorKind, ProtocolErrorKind};
        match e.kind() {
            ErrorKind::Protocol(ProtocolErrorKind::VersionMismatch { server, min, max }) => {
                Some(Self {
                    server: *server,
                    min: *min,
                    max: *max,
                })
            }
            _ => None,
        }
    }

    /// Whether the CLI is older than this build (else it is newer).
    fn older(&self) -> bool {
        self.server < self.min
    }

    /// The protocol versions this build speaks, e.g. `v4`.
    fn ours(&self) -> String {
        supported(self.min, self.max)
    }
}

fn supported(min: u32, max: u32) -> String {
    if min == max {
        format!("v{min}")
    } else {
        format!("v{min} to v{max}")
    }
}

/// The protocol version of the Copilot CLI that this build's SDK speaks, e.g. `v4` (it
/// speaks only its own).
fn sdk_protocol() -> String {
    format!("v{}", copilot_sdk::SDK_PROTOCOL_VERSION)
}

/// Why a Copilot CLI didn't start.
struct StartFailure {
    /// Its protocol, if that's why.
    mismatch: Option<Mismatch>,
    error: anyhow::Error,
}

impl From<copilot_sdk::Error> for StartFailure {
    fn from(e: copilot_sdk::Error) -> Self {
        Self {
            mismatch: Mismatch::of(&e),
            error: anyhow::Error::new(e),
        }
    }
}

/// The Copilot CLIs here that agents could use.
struct Candidates {
    /// The one found ([`find_copilot_cli`]): it is used if it speaks this build's protocol.
    found: PathBuf,
    /// Whether `COPILOT_CLI_PATH` names `found`.
    pinned: bool,
    /// `copilot` on `PATH`, if there is one.
    default: Option<PathBuf>,
    /// The `copilot-runtime` of each version the Copilot CLI keeps, newest first.
    kept: Vec<PathBuf>,
}

impl Candidates {
    fn here() -> Result<Self> {
        let default = default_copilot_cli();
        let (found, pinned) = match pinned_copilot_cli() {
            Some(pin) => (pin, true),
            None => (default.clone().context(NO_CLI)?, false),
        };
        Ok(Self {
            found,
            pinned,
            default,
            kept: cached_runtimes(),
        })
    }

    /// The found one, said so that it names the pin if it is one.
    fn found(&self) -> String {
        if self.pinned {
            format!(
                "the Copilot CLI that COPILOT_CLI_PATH names ({})",
                self.found.display()
            )
        } else {
            format!("the Copilot CLI at {}", self.found.display())
        }
    }
}

/// How to update the Copilot CLI.
pub(crate) const UPDATE_CLI: &str = "update the Copilot CLI (e.g. npm install -g @github/copilot@latest or \
                          winget upgrade GitHub.Copilot)";

/// A started client of a Copilot CLI.
#[derive(Debug)]
pub(super) struct Started<C> {
    pub(super) client: C,
    /// The CLI program it runs.
    program: PathBuf,
    /// Why it isn't the one found, if it isn't.
    pub(super) note: Option<String>,
}

/// Starts a client, with `start`, of the first of `cli` that speaks this build's protocol.
/// The one found is used if it does. If it speaks a newer protocol (it updates itself) and
/// `COPILOT_CLI_PATH` doesn't name it, the newest version it keeps that does is used. If it
/// speaks an older one (e.g. an old version that `COPILOT_CLI_PATH` names), the default
/// Copilot CLI is tried, then the versions it keeps, newest first. The note says which one
/// is used and what to do, and the error what to do when none is.
async fn start_first<C, F>(cli: Candidates, start: impl Fn(&Path) -> F) -> Result<Started<C>>
where
    F: Future<Output = Result<C, StartFailure>>,
{
    let failure = match start(&cli.found).await {
        Ok(client) => {
            return Ok(Started {
                client,
                program: cli.found,
                note: None,
            });
        }
        Err(failure) => failure,
    };
    let Some(mismatch) = failure.mismatch else {
        let starting = format!("starting Copilot CLI {}", cli.found.display());
        return Err(failure.error.context(starting));
    };
    let others: Vec<&PathBuf> = if mismatch.older() {
        cli.default.iter().chain(&cli.kept).collect()
    } else if cli.pinned {
        Vec::new()
    } else {
        cli.kept.iter().collect()
    };
    for program in others.into_iter().filter(|p| **p != cli.found) {
        if let Ok(client) = start(program).await {
            return Ok(Started {
                client,
                program: program.clone(),
                note: Some(switch_note(&cli, mismatch, program)),
            });
        }
    }
    Err(mismatch_error(&cli, mismatch))
}

/// Why `used` is used in place of the one found, which speaks another protocol, and what to do.
fn switch_note(cli: &Candidates, mismatch: Mismatch, used: &Path) -> String {
    let found = cli.found();
    let (server, ours) = (mismatch.server, mismatch.ours());
    let used_at = used.display();
    if !mismatch.older() {
        return format!(
            "{found} speaks protocol v{server} and this proofkin {ours}, so it uses the earlier \
             version the CLI keeps at {used_at} (set COPILOT_CLI_PATH to choose one)"
        );
    }
    let which = if cli.default.as_deref() == Some(used) {
        format!("the Copilot CLI at {used_at}")
    } else {
        format!("the version the Copilot CLI keeps at {used_at}")
    };
    let todo = match (cli.pinned, &cli.default) {
        (false, _) => UPDATE_CLI,
        (true, Some(_)) => "the pin is no longer needed: remove COPILOT_CLI_PATH",
        (true, None) => {
            "the pin can go once the Copilot CLI is on PATH; until then set COPILOT_CLI_PATH \
             to that one"
        }
    };
    format!(
        "{found} speaks protocol v{server}, but this proofkin speaks {ours}, so it uses {which}, \
         which does; {todo}"
    )
}

/// Why no Copilot CLI here starts, when the one found speaks another protocol, and what to do.
fn mismatch_error(cli: &Candidates, mismatch: Mismatch) -> anyhow::Error {
    let (found, server, ours) = (cli.found(), mismatch.server, mismatch.ours());
    if mismatch.older() {
        let unpin = if cli.pinned {
            " or remove COPILOT_CLI_PATH"
        } else {
            ""
        };
        anyhow!(
            "{found} speaks protocol v{server}, but this proofkin speaks {ours}, and no other \
             Copilot CLI here does: {UPDATE_CLI}{unpin}"
        )
    } else {
        anyhow!(
            "{found} speaks protocol v{server}, but this proofkin speaks {ours}: set \
             COPILOT_CLI_PATH to a Copilot CLI that speaks it (e.g. one installed with \
             npm install -g @github/copilot@<version>), or update proofkin"
        )
    }
}

/// Starts a client of the Copilot CLI ([`start_first`] of the ones here), with `options` for
/// the CLI program used.
pub(super) async fn start_client(
    options: impl Fn(&Path) -> ClientOptions,
) -> Result<Started<Client>> {
    start_first(Candidates::here()?, |program| {
        let options = options(program);
        async move { Client::start(options).await.map_err(StartFailure::from) }
    })
    .await
}

fn same_env_name(a: &OsStr, b: &OsStr) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

/// The variables the Copilot CLI starts with in place of this process's for a model's shell,
/// which gets the CLI's environment: the MSVC environment a Visual Studio developer prompt has
/// for the toolset `tools` found (`PATH`, `LIB`, `INCLUDE`, `LIBPATH` and `VCINSTALLDIR`,
/// #1524), and a `PATH` (the developer prompt's, else `path`) with the Node.js its `node`
/// really runs first (#17). Where a Rust home is linked, use the targets for the CLI's
/// toolchain discovery and put Cargo's real `bin` ahead of the link (#3343). Ahead of all go
/// the folders the table of tools puts first ([`BuildTools::first_on_path`], #4895):
/// PowerShell 7's, which the CLI then takes for its shell, a brought Node.js's, and Python's. With
/// that Python, `PYTHONHOME` is empty, so not set ([`env_with_overrides`]): it may name another
/// Python's library, with which this one wouldn't start.
/// They reach the shell only through the CLI's environment
/// ([`env_with_overrides`]), never through a prefix of its commands: the CLI would take every
/// folder a `$env:PATH = …` names for a path the command uses, which the shell check refuses
/// (#1507).
pub(super) async fn shell_env(
    tools: &BuildTools,
    rust: &RustToolchain,
    path: Option<OsString>,
) -> Result<Vec<(String, OsString)>> {
    let granted = rust.readable_with(&denied_paths(home_secret_paths(), rust), tools);
    shell_env_granted(tools, rust, path, &granted).await
}

/// [`shell_env`] for a shell whose sandbox may read and run `granted`.
pub(super) async fn shell_env_granted(
    tools: &BuildTools,
    rust: &RustToolchain,
    path: Option<OsString>,
    granted: &[PathBuf],
) -> Result<Vec<(String, OsString)>> {
    let mut env = tools.developer_env();
    let developer = env.iter().position(|(name, _)| name == "PATH");
    let path = developer.map(|at| env[at].1.clone()).or(path);
    let mut updated = match &path {
        Some(path) => path_with_real_node(path).await,
        None => None,
    };
    let denied = denied_paths(home_secret_paths(), rust);
    if let Some(resolved) = rust.resolved_homes(&denied) {
        if let Some(cargo) = resolved.cargo_home {
            let rest = updated
                .as_deref()
                .or(path.as_deref())
                .into_iter()
                .flat_map(std::env::split_paths)
                .map(|dir| crate::work_folders::plain(&dir));
            updated = Some(
                prepend_path(&cargo.join("bin"), rest)
                    .context("adding the resolved Cargo bin to the Copilot CLI's PATH")?,
            );
            env.push(("CARGO_HOME".to_owned(), cargo.into_os_string()));
        }
        if let Some(rustup) = resolved.rustup_home {
            env.push(("RUSTUP_HOME".to_owned(), rustup.into_os_string()));
        }
    }
    let first = tools.first_on_path(granted);
    for folder in first.iter().rev() {
        let rest = updated.as_deref().or(path.as_deref());
        updated = Some(
            prepend_path(folder, rest.into_iter().flat_map(std::env::split_paths))
                .context("adding the shell's tools to the Copilot CLI's PATH")?,
        );
    }
    if let Some(real) = updated {
        match developer {
            Some(at) => env[at].1 = real,
            None => env.push(("PATH".to_owned(), real)),
        }
    }
    if tools.granted_python(granted).is_some() {
        env.push((PYTHON_HOME.to_owned(), OsString::new()));
    }
    Ok(env)
}

/// Where a Python looks for its standard library, if not beside itself.
pub(super) const PYTHON_HOME: &str = "PYTHONHOME";

/// The `PATH` and the machine's own `PYTHONHOME`, `python_home`, of the MCP servers the Copilot CLI
/// starts, the checks tool among them, where `tools` put a Python first on its `PATH`: they run
/// outside the sandbox, and there `python` stays the machine's, as in the checks after the model,
/// with the packages it may have (#4894). Empty: they have the CLI's own. One that isn't Unicode,
/// which the CLI can't be told, is an error: left out, they would have the shell's.
pub(super) async fn servers_env(
    tools: &BuildTools,
    rust: &RustToolchain,
    path: Option<OsString>,
    python_home: Option<OsString>,
) -> Result<Vec<(&'static str, String)>> {
    if tools.python.is_none() {
        return Ok(Vec::new());
    }
    let others = BuildTools {
        python: None,
        python3: None,
        ..tools.clone()
    };
    let env = shell_env(&others, rust, path.clone()).await?;
    let theirs = env.into_iter().find(|(name, _)| name == "PATH");
    let path = theirs.map(|(_, path)| path).or(path);
    let values = [("PATH", path), (PYTHON_HOME, python_home)];
    let mut servers = Vec::new();
    for (name, value) in values {
        match value.map(OsString::into_string) {
            Some(Ok(value)) => servers.push((name, value)),
            Some(Err(_)) => bail!(
                "{name} has characters that aren't valid Unicode, so MCP servers can't be given \
                 it: correct it, then start Proofkin again"
            ),
            None => {}
        }
    }
    Ok(servers)
}

/// `mcp`, with each of the variables `env` ([`servers_env`]) for each server that doesn't set it
/// itself.
pub(super) fn with_env(
    mcp: &BTreeMap<String, McpServer>,
    env: &[(&'static str, String)],
) -> BTreeMap<String, McpServer> {
    let mut mcp = mcp.clone();
    for server in mcp.values_mut() {
        for (name, value) in env {
            if !server.env.keys().any(|set| set.eq_ignore_ascii_case(name)) {
                server.env.insert((*name).to_owned(), value.clone());
            }
        }
    }
    mcp
}

/// The PowerShell 7 of `tools`, where the `PATH` of `env`, which [`shell_env`] gave for them,
/// starts with its folder: the CLI takes the first `pwsh` on it for its models' shell, and
/// Windows PowerShell 5.1 when there is none.
pub(super) fn first_powershell(env: &[(String, OsString)], tools: &BuildTools) -> Option<PathBuf> {
    let (_, path) = env.iter().find(|(name, _)| name == "PATH")?;
    let folder = &tools.powershell.as_ref()?.folder;
    let first = std::env::split_paths(path).next()?;
    (first == *folder).then(|| folder.join("pwsh.exe"))
}

/// The environment the Copilot CLI starts with: `inherited`, this process's, with `overrides`
/// in place of the variables they name (in this platform's case rules). The overrides hold
/// what a model's shell needs of it ([`shell_env`]), such as a developer prompt's MSVC
/// environment. A variable that is empty in them isn't set.
fn env_with_overrides(
    inherited: impl IntoIterator<Item = (OsString, OsString)>,
    overrides: &[(String, OsString)],
) -> Vec<(OsString, OsString)> {
    inherited
        .into_iter()
        .filter(|(name, _)| {
            !overrides
                .iter()
                .any(|(key, _)| same_env_name(name, OsStr::new(key)))
        })
        .chain(
            overrides
                .iter()
                .filter(|(_, value)| !value.is_empty())
                .map(|(key, value)| (key.into(), value.clone())),
        )
        .collect()
}

/// The options of a client of the Copilot CLI `program`, with `env` overriding its inherited
/// environment, signed in with `token` (none: as nobody), and never as the machine's signed-in
/// user or with the credential variables it would inherit. It has the CLI's own defaults, as
/// the SDK's 1.0 had: each session sets the tools, permissions and hooks of its task.
pub(super) fn client_options(
    program: &Path,
    env: &[(String, OsString)],
    token: Option<&str>,
) -> ClientOptions {
    let remove: Vec<&str> = INHERITED_CREDENTIAL_VARS
        .iter()
        .copied()
        .filter(|var| !env.iter().any(|(set, _)| set == var))
        .collect();
    let mut env = env.to_vec();
    env.push((MODEL_SHELL_VAR.to_owned(), "1".into()));
    // SDK 2 replaces the whole environment and applies the removals afterward.
    let process = SpawnedProcessOptions::new()
        .with_program(program.to_path_buf())
        .with_env_remove(remove)
        .with_env(env_with_overrides(std::env::vars_os(), &env));
    ClientOptions::new(ClientMode::CodingAgent)
        .with_runtime(RuntimeConnection::SpawnedStdio(process))
        .with_github(|github| {
            let github = match token {
                Some(token) => github.with_token(token.to_owned()),
                None => github,
            };
            github.with_use_logged_in_user(false)
        })
}

/// The `copilot-runtime` of each version the Copilot CLI keeps in its package cache
/// (it updates itself and keeps earlier versions a while), newest first.
fn cached_runtimes() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        roots.push(PathBuf::from(local).join("copilot").join("pkg"));
    }
    if let Some(home) = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }) {
        let home = PathBuf::from(home);
        roots.push(home.join(".copilot").join("pkg"));
        roots.push(
            home.join(".local")
                .join("share")
                .join("copilot")
                .join("pkg"),
        );
        roots.push(
            home.join("Library")
                .join("Caches")
                .join("copilot")
                .join("pkg"),
        );
    }
    runtimes_in(&roots)
}

/// [`cached_runtimes`] under the package caches `roots` (`<root>/<platform>/<version>/
/// prebuilds/<platform>/copilot-runtime`).
fn runtimes_in(roots: &[PathBuf]) -> Vec<PathBuf> {
    let exe = if cfg!(windows) {
        "copilot-runtime.exe"
    } else {
        "copilot-runtime"
    };
    let entries = |dir: &Path| {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .collect::<Vec<_>>()
    };
    let mut found = Vec::new();
    for root in roots {
        for platform in entries(root) {
            for version in entries(&platform.path()) {
                let runtime = version
                    .path()
                    .join("prebuilds")
                    .join(platform.file_name())
                    .join(exe);
                if runtime.is_file() {
                    found.push((version_key(&version.file_name().to_string_lossy()), runtime));
                }
            }
        }
    }
    // Newest first; a release before the pre-releases of its version.
    found.sort_by(|a, b| b.0.cmp(&a.0));
    found.into_iter().map(|(_, runtime)| runtime).collect()
}

/// How package versions like `1.0.112` and `1.0.102-0.unstable.r4.g5a1` sort: by their
/// numbers, then releases after the pre-releases of the same numbers.
fn version_key(version: &str) -> (Vec<u64>, bool) {
    let (numbers, release) = match version.split_once('-') {
        Some((numbers, _)) => (numbers, false),
        None => (version, true),
    };
    (
        numbers.split('.').map(|n| n.parse().unwrap_or(0)).collect(),
        release,
    )
}

/// The Copilot CLI program agents use ([`check_cli`]).
pub struct CliCheck {
    pub program: PathBuf,
    /// Why it isn't the one found, if it isn't: the found one speaks another protocol.
    pub note: Option<String>,
}

impl std::fmt::Display for CliCheck {
    /// Its protocol and that it matches this build's, or why another is used.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.note {
            Some(note) => f.write_str(note),
            None => write!(
                f,
                "speaks protocol {}, as this proofkin does",
                sdk_protocol()
            ),
        }
    }
}

/// Starts the Copilot CLI (signed in as nobody, in a throwaway home) to check that it, or
/// another one here ([`start_first`]), speaks this build's protocol: the program agents use,
/// and why it isn't the one found, if it isn't.
pub async fn check_cli() -> Result<CliCheck> {
    let home = std::env::temp_dir().join(format!("proofkin-cli-check-{}", std::process::id()));
    std::fs::create_dir_all(&home).with_context(|| format!("creating {}", home.display()))?;
    let env = [("COPILOT_HOME".to_owned(), home.clone().into_os_string())];
    let started = start_client(|program| client_options(program, &env, None)).await;
    if let Ok(started) = &started {
        let _ = started.client.stop().await;
    }
    let _ = std::fs::remove_dir_all(&home);
    started.map(|started| CliCheck {
        program: started.program,
        note: started.note,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `node` in `dir` that prints `says`, as `node -p process.execPath` prints the
    /// executable it really is.
    fn fake_node(dir: &Path, says: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        if cfg!(windows) {
            let script = format!("@echo {}\r\n", says.display());
            std::fs::write(dir.join("node.cmd"), script).unwrap();
        } else {
            let file = dir.join("node");
            std::fs::write(&file, format!("#!/bin/sh\necho '{}'\n", says.display())).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
    }

    #[tokio::test]
    async fn the_models_shell_gets_the_node_a_version_managers_shim_runs() {
        let dir = tempfile::tempdir().unwrap();
        let (shim, real, other) = (
            dir.path().join("shim"),
            dir.path().join("installs").join("v24"),
            dir.path().join("bin"),
        );
        // nvm for Windows' `node` is a shim that runs the version it is set to.
        let node = real.join(NODE_NAMES[0]);
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(&node, "").unwrap();
        fake_node(&shim, &node);
        let path = std::env::join_paths([&other, &shim, &real]).unwrap();
        let changed = path_with_real_node(&path).await.unwrap();
        let dirs: Vec<PathBuf> = std::env::split_paths(&changed).collect();
        assert_eq!(dirs, [real.clone(), other.clone(), shim.clone()]);

        // A `node` that is the real one changes nothing, and neither does no Node.js.
        let own = dir.path().join("own");
        let named = own.join(if cfg!(windows) { "node.cmd" } else { "node" });
        fake_node(&own, &named);
        let path = std::env::join_paths([&own, &other]).unwrap();
        assert_eq!(path_with_real_node(&path).await, None);
        let path = std::env::join_paths([&other]).unwrap();
        assert_eq!(path_with_real_node(&path).await, None);
    }

    /// Issue #4914: with no Copilot CLI here, a start fails before the SDK looks for a runtime
    /// of its own, even where there is one. A child process of this test has the environment.
    #[tokio::test]
    async fn without_a_copilot_cli_a_start_says_so_and_how_to_get_one() {
        const CHILD: &str = "PROOFKIN_TEST_NO_COPILOT_CLI";
        if std::env::var_os(CHILD).is_some() {
            let expected = "Copilot CLI not found; install it or set COPILOT_CLI_PATH";
            assert_eq!(find_copilot_cli().unwrap_err().to_string(), expected);
            let started = start_client(|program| client_options(program, &[], None)).await;
            assert_eq!(started.unwrap_err().to_string(), expected);
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("bin");
        std::fs::create_dir(&empty).unwrap();
        let wrapper = format!("copilot-runtime{}", std::env::consts::EXE_SUFFIX);
        for file in [wrapper.as_str(), "runtime.node"] {
            std::fs::write(dir.path().join(file), "not a runtime").unwrap();
        }
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "llm::copilot::cli::tests::without_a_copilot_cli_a_start_says_so_and_how_to_get_one",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("PATH", &empty)
            .env("COPILOT_CLI_EXTRACT_DIR", dir.path())
            .env_remove("COPILOT_CLI_PATH")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "{stdout}{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn earlier_cli_versions_kept_after_an_update_are_found_newest_first() {
        let cache = tempfile::tempdir().unwrap();
        let exe = if cfg!(windows) {
            "copilot-runtime.exe"
        } else {
            "copilot-runtime"
        };
        let runtime = |platform: &str, version: &str| {
            cache
                .path()
                .join(platform)
                .join(version)
                .join("prebuilds")
                .join(platform)
                .join(exe)
        };
        let versions = [
            "1.0.99-2",
            "1.0.112",
            "1.0.102-0.unstable.r4.g5a1",
            "1.0.114",
            "1.0.102",
        ];
        for v in versions {
            let path = runtime("win32-arm64", v);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "").unwrap();
        }
        // Being extracted (no runtime yet), or another platform's runtime folder: skipped.
        std::fs::create_dir_all(cache.path().join("win32-arm64/1.0.120")).unwrap();
        let x64 = cache.path().join("win32-x64/1.0.90/prebuilds/win32-arm64");
        std::fs::create_dir_all(&x64).unwrap();
        std::fs::write(x64.join(exe), "").unwrap();
        let found = runtimes_in(&[cache.path().to_owned(), cache.path().join("missing")]);
        let expected: Vec<PathBuf> = [
            "1.0.114",
            "1.0.112",
            "1.0.102",
            "1.0.102-0.unstable.r4.g5a1",
            "1.0.99-2",
        ]
        .into_iter()
        .map(|v| runtime("win32-arm64", v))
        .collect();
        assert_eq!(found, expected);
    }

    /// The Copilot CLIs here: the one found, whether `COPILOT_CLI_PATH` names it, the default
    /// one and the kept ones.
    fn clis(found: &str, pinned: bool, default: Option<&str>, kept: &[&str]) -> Candidates {
        Candidates {
            found: PathBuf::from(found),
            pinned,
            default: default.map(PathBuf::from),
            kept: paths(kept),
        }
    }

    fn paths(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(PathBuf::from).collect()
    }

    /// [`start_first`] of `cli` when this build speaks v4 and each program the protocol that
    /// `speaks` gives it (none: it fails for another reason). Its client is the program
    /// started; also the programs it tried, in order.
    async fn start_fake(
        cli: Candidates,
        speaks: &[(&str, Option<u32>)],
    ) -> (Result<Started<PathBuf>>, Vec<PathBuf>) {
        let tried = std::cell::RefCell::new(Vec::new());
        let started = start_first(cli, |program| {
            tried.borrow_mut().push(program.to_path_buf());
            let protocol = speaks
                .iter()
                .find(|(p, _)| Path::new(p) == program)
                .and_then(|(_, v)| *v);
            let result = match protocol {
                Some(4) => Ok(program.to_path_buf()),
                Some(server) => Err(StartFailure {
                    mismatch: Some(Mismatch {
                        server,
                        min: 4,
                        max: 4,
                    }),
                    error: anyhow!("protocol v{server}"),
                }),
                None => Err(StartFailure {
                    mismatch: None,
                    error: anyhow!("it crashed"),
                }),
            };
            std::future::ready(result)
        })
        .await;
        (started, tried.into_inner())
    }

    fn assert_says(text: &str, parts: &[&str]) {
        for part in parts {
            assert!(text.contains(part), "{text:?} doesn't say {part:?}");
        }
    }

    #[tokio::test]
    async fn a_copilot_cli_that_speaks_this_builds_protocol_is_used_as_it_is() {
        let speaks = [("bin/copilot", Some(4)), ("pkg/1.0.130", Some(4))];
        let kept = ["pkg/1.0.130"];
        for pinned in [false, true] {
            let cli = clis("bin/copilot", pinned, Some("bin/copilot"), &kept);
            let (started, tried) = start_fake(cli, &speaks).await;
            let started = started.unwrap();
            assert_eq!(started.program, Path::new("bin/copilot"));
            assert_eq!(started.note, None);
            assert_eq!(tried, paths(&["bin/copilot"]));
        }
        // One that fails for another reason isn't replaced: the error says which one it is.
        let cli = clis("bin/copilot", false, Some("bin/copilot"), &kept);
        let (started, tried) = start_fake(cli, &[("bin/copilot", None)]).await;
        let error = format!("{:#}", started.unwrap_err());
        assert_says(&error, &["Copilot CLI bin/copilot", "it crashed"]);
        assert_eq!(tried, paths(&["bin/copilot"]));
    }

    #[tokio::test]
    async fn a_newer_copilot_cli_gives_way_to_the_newest_version_it_keeps_that_speaks_v4() {
        let speaks = [
            ("bin/copilot", Some(5)),
            ("pkg/1.0.140", Some(5)),
            ("pkg/1.0.130", Some(4)),
            ("pkg/1.0.120", Some(4)),
        ];
        let kept = ["pkg/1.0.140", "pkg/1.0.130", "pkg/1.0.120"];
        let cli = clis("bin/copilot", false, Some("bin/copilot"), &kept);
        let (started, tried) = start_fake(cli, &speaks).await;
        let started = started.unwrap();
        assert_eq!(started.program, Path::new("pkg/1.0.130"));
        let note = started.note.unwrap();
        assert_says(
            &note,
            &["bin/copilot speaks protocol v5", "keeps at pkg/1.0.130"],
        );
        let all = ["bin/copilot", "pkg/1.0.140", "pkg/1.0.130"];
        assert_eq!(tried, paths(&all));
        // One that COPILOT_CLI_PATH names is kept to; and with no kept one that speaks v4,
        // it fails saying so.
        let pinned = clis("bin/copilot", true, Some("bin/copilot"), &kept);
        let none_kept = clis("bin/copilot", false, Some("bin/copilot"), &kept[..1]);
        for (cli, tries) in [(pinned, 1), (none_kept, 2)] {
            let (started, tried) = start_fake(cli, &speaks).await;
            let error = started.unwrap_err().to_string();
            assert_says(
                &error,
                &[
                    "speaks protocol v5, but this proofkin speaks v4",
                    "update proofkin",
                ],
            );
            assert_eq!(tried.len(), tries);
        }
    }

    #[tokio::test]
    async fn an_older_copilot_cli_gives_way_to_the_default_or_a_kept_one_that_speaks_v4() {
        let kept = ["pkg/1.0.140", "pkg/1.0.130"];
        // COPILOT_CLI_PATH names an old CLI, and the default one speaks v4: that one is used.
        let speaks = [
            ("old/copilot", Some(3)),
            ("bin/copilot", Some(4)),
            ("pkg/1.0.140", Some(4)),
        ];
        let cli = clis("old/copilot", true, Some("bin/copilot"), &kept);
        let (started, tried) = start_fake(cli, &speaks).await;
        let started = started.unwrap();
        assert_eq!(started.program, Path::new("bin/copilot"));
        assert_says(
            &started.note.unwrap(),
            &[
                "COPILOT_CLI_PATH names (old/copilot) speaks protocol v3",
                "this proofkin speaks v4",
                "uses the Copilot CLI at bin/copilot",
                "the pin is no longer needed: remove COPILOT_CLI_PATH",
            ],
        );
        assert_eq!(tried, paths(&["old/copilot", "bin/copilot"]));
        // The default one speaks another protocol too: the newest kept one that speaks v4.
        for default in [3, 5] {
            let speaks = [
                ("old/copilot", Some(3)),
                ("bin/copilot", Some(default)),
                ("pkg/1.0.140", Some(5)),
                ("pkg/1.0.130", Some(4)),
            ];
            let cli = clis("old/copilot", true, Some("bin/copilot"), &kept);
            let (started, tried) = start_fake(cli, &speaks).await;
            let started = started.unwrap();
            assert_eq!(started.program, Path::new("pkg/1.0.130"));
            assert_says(
                &started.note.unwrap(),
                &["keeps at pkg/1.0.130", "remove COPILOT_CLI_PATH"],
            );
            let all = ["old/copilot", "bin/copilot", "pkg/1.0.140", "pkg/1.0.130"];
            assert_eq!(tried, paths(&all));
        }
        // No default one: the pin can go once there is one.
        let speaks = [("old/copilot", Some(3)), ("pkg/1.0.140", Some(4))];
        let cli = clis("old/copilot", true, None, &kept);
        let (started, _) = start_fake(cli, &speaks).await;
        let started = started.unwrap();
        assert_eq!(started.program, Path::new("pkg/1.0.140"));
        assert_says(
            &started.note.unwrap(),
            &[
                "once the Copilot CLI is on PATH",
                "set COPILOT_CLI_PATH to that one",
            ],
        );
        // An old default one, not pinned, isn't tried twice, and the note says to update it.
        let speaks = [("bin/copilot", Some(3)), ("pkg/1.0.140", Some(4))];
        let cli = clis("bin/copilot", false, Some("bin/copilot"), &kept);
        let (started, tried) = start_fake(cli, &speaks).await;
        let started = started.unwrap();
        assert_eq!(started.program, Path::new("pkg/1.0.140"));
        let note = started.note.unwrap();
        assert_says(&note, &["speaks protocol v3", "@github/copilot@latest"]);
        assert!(!note.contains("COPILOT_CLI_PATH"), "{note}");
        assert_eq!(tried, paths(&["bin/copilot", "pkg/1.0.140"]));
    }

    #[tokio::test]
    async fn an_older_copilot_cli_with_no_other_here_that_speaks_v4_fails_saying_how_to_update() {
        let speaks = [
            ("old/copilot", Some(3)),
            ("bin/copilot", Some(3)),
            ("pkg/1.0.112", Some(3)),
            ("pkg/1.0.90", None),
        ];
        let kept = ["pkg/1.0.112", "pkg/1.0.90"];
        let pinned = clis("old/copilot", true, Some("bin/copilot"), &kept);
        let (started, tried) = start_fake(pinned, &speaks).await;
        assert_says(
            &started.unwrap_err().to_string(),
            &[
                "COPILOT_CLI_PATH names (old/copilot) speaks protocol v3",
                "this proofkin speaks v4, and no other Copilot CLI here does",
                "update the Copilot CLI (e.g. npm install -g @github/copilot@latest or \
                 winget upgrade GitHub.Copilot) or remove COPILOT_CLI_PATH",
            ],
        );
        let all = ["old/copilot", "bin/copilot", "pkg/1.0.112", "pkg/1.0.90"];
        assert_eq!(tried, paths(&all));
        // Not pinned: there is no pin to remove.
        let unpinned = clis("bin/copilot", false, Some("bin/copilot"), &kept);
        let (started, _) = start_fake(unpinned, &speaks).await;
        let error = started.unwrap_err().to_string();
        assert_says(&error, &["speaks protocol v3", "winget upgrade"]);
        assert!(!error.contains("COPILOT_CLI_PATH"), "{error}");
    }

    #[test]
    fn doctor_says_the_copilot_cli_speaks_protocol_v4_as_this_build_does_or_what_it_uses() {
        let check = |note: Option<&str>| CliCheck {
            program: PathBuf::from("bin/copilot"),
            note: note.map(String::from),
        };
        assert_eq!(
            check(None).to_string(),
            "speaks protocol v4, as this proofkin does"
        );
        let note = "the Copilot CLI at bin/copilot speaks protocol v3, so it uses another";
        assert_eq!(check(Some(note)).to_string(), note);
    }

    #[test]
    fn a_copilot_client_runs_the_chosen_cli_signed_in_only_as_the_agents_account() {
        let program = Path::new("copilot");
        let env = vec![("COPILOT_HOME".to_owned(), OsString::from("home"))];
        let options = client_options(program, &env, Some("t0ken"));
        assert_eq!(options.github.token.as_deref(), Some("t0ken"));
        assert_eq!(options.github.use_logged_in_user, Some(false));
        let Some(RuntimeConnection::SpawnedStdio(process)) = &options.runtime else {
            panic!("the CLI runs as a child process");
        };
        let copilot_sdk::CliProgram::Path(path) = &process.program else {
            panic!("the CLI is the one chosen");
        };
        assert_eq!(path, program);
        let child_env = process.env.as_ref().expect("the CLI gets an environment");
        let values = |name: &'static str| {
            child_env
                .iter()
                .filter(move |(key, _)| same_env_name(key, OsStr::new(name)))
                .map(|(_, value)| value.as_os_str())
        };
        let path = std::env::var_os("PATH").expect("the test process has PATH");
        assert!(
            values("PATH").eq([path.as_os_str()]),
            "the CLI inherits PATH when it isn't overridden"
        );
        assert!(
            values("COPILOT_HOME").eq([OsStr::new("home")]),
            "the CLI gets only the agent's COPILOT_HOME"
        );
        assert!(
            values(MODEL_SHELL_VAR).eq([OsStr::new("1")]),
            "the commands a model runs are known as its own"
        );
        // The credential variables this process has never reach it; the ones set for it do.
        let removed = |var: &str| process.env_remove.iter().any(|removed| removed == var);
        for &var in INHERITED_CREDENTIAL_VARS {
            assert_eq!(removed(var), var != "COPILOT_HOME", "{var}");
        }
        let nobody = client_options(program, &env, None);
        assert!(nobody.github.token.is_none());
        assert_eq!(nobody.github.use_logged_in_user, Some(false));
    }

    #[test]
    fn copilot_cli_env_overrides_use_platform_case_rules() {
        let var = |key: &str, value: &str| (OsString::from(key), OsString::from(value));
        let inherited = [
            var("SystemRoot", "system"),
            var("Path", "parent path"),
            var("COPILOT_HOME", "parent home"),
        ];
        let overrides = [
            ("PATH".to_owned(), OsString::from("child path")),
            ("COPILOT_HOME".to_owned(), OsString::from("child home")),
        ];
        let mut expected = vec![var("SystemRoot", "system")];
        if !cfg!(windows) {
            expected.push(var("Path", "parent path"));
        }
        expected.extend([var("PATH", "child path"), var("COPILOT_HOME", "child home")]);
        assert_eq!(env_with_overrides(inherited, &overrides), expected);
    }

    #[tokio::test]
    async fn the_cli_uses_the_targets_of_linked_default_and_configured_rust_homes() {
        use crate::llm::policy::tests::link_dir;

        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        let root = crate::work_folders::plain(&real);
        let drive = root.join("drive");
        let (cargo, rustup) = (drive.join("cargo"), drive.join("rustup"));
        std::fs::create_dir_all(cargo.join("bin")).unwrap();
        std::fs::create_dir(&rustup).unwrap();
        let (cargo_link, rustup_link) = (root.join(".cargo"), root.join(".rustup"));
        link_dir(&cargo, &cargo_link);
        link_dir(&rustup, &rustup_link);

        let other = root.join("other");
        let configured = root.join("my tools");
        link_dir(&drive, &configured);
        let custom_cargo = configured.join("cargo");
        let custom_rustup = configured.join("rustup");
        let (cargo_var, rustup_var) = (Some(cargo_link.as_os_str()), Some(rustup_link.as_os_str()));
        for (home, cargo_home, rustup_home) in [
            (&root, None, None),
            (&other, cargo_var, rustup_var),
            (&root, cargo_var, Some(rustup.as_os_str())),
            (&root, Some(cargo.as_os_str()), rustup_var),
            (
                &other,
                Some(custom_cargo.as_os_str()),
                Some(custom_rustup.as_os_str()),
            ),
        ] {
            let rust = RustToolchain::locate(cargo_home, rustup_home, Some(home));
            let bin = cargo_link.join("bin");
            let canonical_bin = cargo.join("bin").canonicalize().unwrap();
            let path = std::env::join_paths([&bin, &canonical_bin, &other]).unwrap();
            let env = shell_env(&BuildTools::default(), &rust, Some(path))
                .await
                .unwrap();
            let options = client_options(Path::new("copilot"), &env, None);
            let Some(RuntimeConnection::SpawnedStdio(process)) = &options.runtime else {
                panic!("the CLI runs as a child process");
            };
            let child = process.env.as_ref().unwrap();
            let values = |name: &str| {
                child
                    .iter()
                    .filter(|(key, _)| same_env_name(key, OsStr::new(name)))
                    .map(|(_, value)| value.as_os_str())
                    .collect::<Vec<_>>()
            };
            assert_eq!(values("CARGO_HOME"), [cargo.as_os_str()]);
            assert_eq!(values("RUSTUP_HOME"), [rustup.as_os_str()]);
            let expected = std::env::join_paths([cargo.join("bin"), bin, other.clone()]).unwrap();
            assert_eq!(values("PATH"), [expected]);
        }
    }

    #[tokio::test]
    async fn resolved_cargo_precedes_the_developer_path_without_redirecting_a_denied_rustup() {
        use crate::llm::policy::tests::{FakeMsvc, link_dir};

        let dir = tempfile::tempdir().unwrap();
        let home = crate::work_folders::plain(&dir.path().canonicalize().unwrap());
        let cargo = home.join("cargo tools");
        std::fs::create_dir_all(cargo.join("bin")).unwrap();
        std::fs::write(cargo.join("credentials.toml"), "").unwrap();
        link_dir(&cargo, &home.join(".cargo"));
        link_dir(&cargo, &home.join(".rustup"));
        let rust = RustToolchain::locate(None, None, Some(&home));
        let msvc = FakeMsvc::new(&home);
        let tools = BuildTools::locate(Some(msvc.found()), None);
        let env = shell_env(&tools, &rust, None).await.unwrap();
        assert!(!env.iter().any(|(name, _)| name == "RUSTUP_HOME"));
        assert!(env.contains(&("CARGO_HOME".to_owned(), cargo.clone().into_os_string())));
        let paths: Vec<_> = env.iter().filter(|(name, _)| name == "PATH").collect();
        assert_eq!(paths.len(), 1);
        assert_eq!(
            std::env::split_paths(&paths[0].1).collect::<Vec<_>>(),
            [
                cargo.join("bin"),
                msvc.bin,
                msvc.sdk_bin,
                msvc.elsewhere[0].clone()
            ]
        );
    }

    /// Issue #4895: `PATH` starts with PowerShell 7's folder, then a brought Node.js's, ahead
    /// of a linked Cargo's `bin`; the machine's own Node.js keeps its place, a folder the
    /// sandbox refuses isn't put first, and off Windows nothing changes. Only a `PATH` that
    /// starts with it makes the shell a PowerShell 7 the sandbox reads.
    #[tokio::test]
    async fn path_starts_with_powershell_7_then_a_brought_node_and_off_windows_stays_as_it_was() {
        use crate::llm::policy::tests::link_dir;
        use crate::llm::policy::tools::{NODE, tests::FakeMachine};

        let mut machine = FakeMachine::new();
        let pwsh = machine.install("Program Files/PowerShell/7", "pwsh.exe", "7.6.0");
        let node = machine.bring(&NODE);
        let cargo = machine.install("drive/cargo/bin", "cargo", "");
        let home = machine.install("home", "notes", "");
        link_dir(cargo.parent().unwrap(), &home.join(".cargo"));
        let linked = RustToolchain::locate(None, None, Some(&home));
        let other = machine.install("other", "notes", "");
        // The PATH it starts with, and whether its shell is then a PowerShell 7.
        let start = async |machine: &FakeMachine, windows: bool, rust: &RustToolchain| {
            let tools = BuildTools::locate(None, Some(&machine.search(windows)));
            let path = std::env::join_paths([&other, &pwsh]).unwrap();
            let env = shell_env(&tools, rust, Some(path)).await.unwrap();
            let seven = first_powershell(&env, &tools).is_some_and(|pwsh| pwsh.is_file());
            let path = env.into_iter().find(|(name, _)| name == "PATH");
            let path = path.map(|(_, path)| std::env::split_paths(&path).collect::<Vec<_>>());
            (path, seven)
        };
        let none = RustToolchain::default();
        let first = [pwsh.clone(), node.clone()];
        let with = |rest: &[&PathBuf]| {
            let rest = rest.iter().map(|folder| (*folder).clone());
            Some(first.iter().cloned().chain(rest).collect::<Vec<_>>())
        };
        assert_eq!(start(&machine, true, &none).await, (with(&[&other]), true));
        assert_eq!(
            start(&machine, true, &linked).await,
            (with(&[&cargo, &other]), true)
        );
        assert_eq!(start(&machine, false, &none).await, (None, false));

        // A folder that holds Cargo's home isn't granted.
        let holds = RustToolchain {
            cargo_home: Some(machine.install("Program Files/PowerShell/7/cargo", "notes", "")),
            rustup_home: None,
        };
        let refused = vec![node, other.clone(), pwsh.clone()];
        assert_eq!(start(&machine, true, &holds).await, (Some(refused), false));

        machine.node_on_path("nodejs", "v22.1.0");
        let own = vec![pwsh.clone(), other.clone()];
        assert_eq!(start(&machine, true, &none).await, (Some(own), true));
        std::fs::remove_file(pwsh.join("pwsh.exe")).unwrap();
        assert_eq!(start(&machine, true, &none).await, (None, false));
    }

    /// Issue #4894: an MCP server, or a check that the model runs, may need the packages of the
    /// machine's own Python, which the sandbox may not start. That one's `PYTHONHOME` would keep
    /// the shell's from starting.
    #[tokio::test]
    async fn mcp_servers_keep_the_machines_python_while_the_shell_gets_proofkins() {
        use crate::llm::policy::tools::{PYTHON, tests::FakeMachine};

        let machine = FakeMachine::new();
        let pwsh = machine.install("Program Files/PowerShell/7", "pwsh.exe", "7.6.0");
        let own = machine.install("Users/ann/Python312", "python.exe", "Python 3.12.1");
        let copy = machine.bring(&PYTHON);
        let tools = BuildTools::locate(None, Some(&machine.search(true)));
        let (rust, path) = (RustToolchain::default(), own.clone().into_os_string());
        let folders = |path: &OsStr| std::env::split_paths(path).collect::<Vec<_>>();
        let env = shell_env(&tools, &rust, Some(path.clone())).await.unwrap();
        let inherited = [("PATH", &path), (PYTHON_HOME, &path)];
        let inherited = inherited.map(|(name, value)| (OsString::from(name), value.clone()));
        let started = env_with_overrides(inherited.clone(), &env);
        let python3 = tools.python3.clone().unwrap().join("Scripts");
        let shells = [pwsh.clone(), python3, copy, own.clone()];
        let [(name, shells_path)] = &started[..] else {
            panic!("only PATH: {started:?}");
        };
        assert_eq!(name, "PATH");
        assert_eq!(folders(shells_path), shells);

        let home = Some(OsString::from("ann's"));
        let servers = servers_env(&tools, &rust, Some(path.clone()), home.clone()).await;
        let servers = servers.unwrap();
        let plain = McpServer::local("python", Vec::new());
        let mut sets = plain.clone();
        for name in ["Path", "PythonHome"] {
            sets.env.insert(name.to_owned(), "its own".to_owned());
        }
        let mcp = BTreeMap::from([("plain".to_owned(), plain), ("sets".to_owned(), sets)]);
        let with = with_env(&mcp, &servers);
        let theirs = &with["plain"].env;
        assert_eq!(folders(OsStr::new(&theirs["PATH"])), [pwsh, own]);
        assert_eq!(theirs[PYTHON_HOME], "ann's");
        assert_eq!(with["sets"], mcp["sets"]);

        // Without a Python for the shell, as off Windows, all have the CLI's.
        let none = BuildTools::default();
        let env = shell_env(&none, &rust, Some(path.clone())).await.unwrap();
        assert_eq!(env_with_overrides(inherited.clone(), &env), inherited);
        let servers = servers_env(&none, &rust, Some(path), home).await.unwrap();
        assert_eq!(with_env(&mcp, &servers), mcp);
    }

    /// Issue #4894: left out, the servers would run the shell's Python without a word.
    #[tokio::test]
    async fn a_path_or_pythonhome_mcp_servers_cant_be_given_is_an_error_that_names_it() {
        use crate::llm::policy::tools::{PYTHON, tests::FakeMachine};

        #[cfg(windows)]
        let odd: OsString = std::os::windows::ffi::OsStringExt::from_wide(&[0x43, 0xD800]);
        #[cfg(not(windows))]
        let odd: OsString = std::os::unix::ffi::OsStringExt::from_vec(vec![0x43, 0xFF]);
        let machine = FakeMachine::new();
        machine.bring(&PYTHON);
        let tools = BuildTools::locate(None, Some(&machine.search(true)));
        let (rust, fine) = (RustToolchain::default(), OsString::from("fine"));
        for (path, home, named) in [(&odd, &fine, "PATH"), (&fine, &odd, PYTHON_HOME)] {
            let (path, home) = (Some(path.clone()), Some(home.clone()));
            let error = servers_env(&tools, &rust, path, home).await.unwrap_err();
            let says = format!("{named} has characters that aren't valid Unicode");
            assert!(error.to_string().starts_with(&says), "{error:#}");
        }
    }

    #[tokio::test]
    async fn unlinked_rust_homes_leave_the_cli_environment_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let cargo = home.join(".cargo");
        std::fs::create_dir_all(cargo.join("bin")).unwrap();
        std::fs::create_dir(home.join(".rustup")).unwrap();
        let rust = RustToolchain::locate(None, None, Some(&home));
        let path = std::env::join_paths([home.join("other"), cargo.join("bin")]).unwrap();
        let env = shell_env(&BuildTools::default(), &rust, Some(path))
            .await
            .unwrap();
        assert!(env.is_empty(), "no overrides: {env:?}");
    }
}
