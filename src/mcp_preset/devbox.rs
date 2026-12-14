//! The Dev Box preset's package, [`DEVBOX_PACKAGE`], installed in Proofkin's own folder and
//! checked (#886). A version is installed once, with `npm install --prefix`, into a new folder
//! beside the one in use, which takes that one's place only once it passes its check: an
//! install killed midway never becomes the one in use. (A start killed during npx's install
//! once left @azure/msal-node-runtime with no dist/, and the server then failed with
//! ERR_MODULE_NOT_FOUND.) `proofkin mcp add --devbox` installs it, and before Proofkin uses the
//! server, for a task or in Chat, [`Install::ensure`] checks it again and installs it again from
//! scratch if it is missing or broken.
//!
//! The check, [`Install::check`], which `doctor` can run too: Node.js 18 or later is there; the
//! package's package.json says the version; its server's script is there; the server, run with
//! node as tasks run it, answers `initialize`; and its `tools/list` has the tools of the tested
//! version, [`DEVBOX_LISTED`], no fewer and no more, since the package is in alpha and its tool
//! names may change.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout, Command};

use super::{
    DEVBOX_LISTED, DEVBOX_PACKAGE, DEVBOX_SCRIPT, DEVBOX_VERSION, node_major, parse_exact_version,
};
use crate::mcp_client::{LIST_WAIT, PROTOCOL_VERSION};

/// The oldest Node.js major version the package runs on.
const NODE_MAJOR: u32 = 18;
/// How long `node --version` may take.
const NODE_WAIT: Duration = Duration::from_secs(30);
/// How long npm may take to install the package.
const INSTALL_WAIT: Duration = Duration::from_secs(600);
/// How long a process waits for another one checking or installing the same version.
const LOCK_WAIT: Duration = Duration::from_secs(900);
/// The longest line the server may answer with, in bytes.
const MAX_LINE: usize = 4 * 1024 * 1024;
/// The most pages of tools read.
const MAX_PAGES: usize = 10;
/// The most bytes kept of what the server writes to its standard error: the last ones.
const MAX_KEPT: usize = 64 * 1024;
/// How long the server's standard error may stay open once it was stopped: a process it
/// started may hold it.
const SAID_WAIT: Duration = Duration::from_secs(5);
/// The most characters told of what npm or the server said went wrong.
const MAX_TOLD: usize = 600;

/// What the check of an install found wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// Node.js 18 or later isn't there to run it: what to do.
    Node(String),
    /// It isn't installed.
    Missing,
    /// It is installed, but broken: how.
    Broken(String),
    /// Its server didn't answer in time, which a busy machine can cause too, so it isn't
    /// installed again: how far it got.
    Late(String),
    /// Its server lists other tools than [`DEVBOX_VERSION`]'s: those it lacks, and those it
    /// adds.
    Tools {
        missing: Vec<String>,
        new: Vec<String>,
    },
}

impl Problem {
    /// Whether installing it again from scratch can fix it: not when Node.js is missing, when
    /// its server was only slow, nor when the version lists other tools.
    pub fn reinstalls(&self) -> bool {
        matches!(self, Problem::Missing | Problem::Broken(_))
    }
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Problem::Node(why) => f.write_str(why),
            Problem::Missing => f.write_str("not installed"),
            Problem::Broken(why) => write!(f, "broken ({why})"),
            Problem::Late(why) => write!(f, "too slow to check ({why})"),
            Problem::Tools { missing, new } => {
                let mut changes = Vec::new();
                if !missing.is_empty() {
                    changes.push(format!("missing: {}", missing.join(", ")));
                }
                if !new.is_empty() {
                    changes.push(format!("new: {}", new.join(", ")));
                }
                write!(
                    f,
                    "its tools aren't those of {DEVBOX_VERSION}, the version Proofkin is tested \
                     with ({})",
                    changes.join("; ")
                )
            }
        }
    }
}

/// An install that passed its check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    /// What `node --version` said.
    pub node: String,
    /// The tools its server lists, as it lists them: those of [`DEVBOX_LISTED`].
    pub tools: Vec<String>,
}

/// What [`Install::ensure`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ensured {
    /// What it found wrong, and installed the version again from scratch for; none: the
    /// install was fine.
    pub fixed: Option<Problem>,
    pub checked: Checked,
}

impl Ensured {
    /// What it did with `install`, in a line.
    pub fn describe(&self, install: &Install) -> String {
        let checked = install.status(&Ok(self.checked.clone()));
        match &self.fixed {
            None => checked,
            Some(Problem::Missing) => format!("{checked}, just installed with npm"),
            Some(problem) => {
                format!("{checked}, just installed again from scratch with npm: it was {problem}")
            }
        }
    }
}

/// An install of a [`DEVBOX_PACKAGE`] version in a folder of its own:
/// `<Proofkin home>/mcp/devbox/<version>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Install {
    version: String,
    dir: PathBuf,
    /// How long its server may take to answer each request of the check.
    wait: Duration,
    /// The node that runs its server and its check: `node` on the PATH.
    node: PathBuf,
}

impl Install {
    /// The install of `version` in Proofkin's own folder, which the Dev Box preset runs
    /// ([`super::devbox_dir`]).
    pub fn of(version: &str) -> Result<Self> {
        let version = parse_exact_version(version)?;
        let dir = super::devbox_dir(&version)?;
        Ok(Self {
            version,
            dir,
            wait: LIST_WAIT,
            node: PathBuf::from("node"),
        })
    }

    /// The install of `version` in Proofkin home `home`.
    pub fn in_home(home: &Path, version: &str) -> Result<Self> {
        let version = parse_exact_version(version)?;
        Ok(Self {
            dir: super::devbox_root(home).join(&version),
            version,
            wait: LIST_WAIT,
            node: PathBuf::from("node"),
        })
    }

    /// The same install, run and checked with `node` instead.
    #[cfg(test)]
    pub(crate) fn with_node(self, node: impl Into<PathBuf>) -> Self {
        Self {
            node: node.into(),
            ..self
        }
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The node that runs its server.
    pub fn node(&self) -> &Path {
        &self.node
    }

    /// Its server's script, which node runs.
    pub fn script(&self) -> PathBuf {
        script_in(&self.dir)
    }

    /// The folder that holds the versions' installs.
    fn root(&self) -> &Path {
        self.dir
            .parent()
            .expect("an install's folder is in another")
    }

    /// The package and its version, for messages.
    fn what(&self) -> String {
        format!("{DEVBOX_PACKAGE} {}", self.version)
    }

    /// Checks the install (see the module's documentation), changing nothing: what it runs
    /// with, or what is wrong.
    pub async fn check(&self) -> Result<Checked, Problem> {
        let node = node_version(&self.node).await.map_err(Problem::Node)?;
        let tools = check_in(&self.node, &self.dir, &self.version, self.wait).await?;
        Ok(Checked { node, tools })
    }

    /// Makes sure the install is there and passes its check, before the server is added or
    /// used. When it is missing or broken, installs the version again from scratch with `npm`,
    /// into a new folder that takes the place of the one in use only once it passes the check
    /// too. Fails, with the one in use as it was, when Node.js 18 or later isn't there, when
    /// its server doesn't answer in time, when the version's tools aren't those of the tested
    /// one, or when the new install fails or fails its check. One process at a time checks or
    /// installs a version.
    pub async fn ensure(&self, npm: &Npm) -> Result<Ensured> {
        let root = self.root();
        std::fs::create_dir_all(root).with_context(|| format!("creating {}", root.display()))?;
        let _lock = lock(&root.join(format!(".lock-{}", self.version))).await?;
        let node = node_version(&self.node)
            .await
            .map_err(|why| anyhow!("{} can't run here: {why}", self.what()))?;
        let found = match check_in(&self.node, &self.dir, &self.version, self.wait).await {
            Ok(tools) => {
                return Ok(Ensured {
                    fixed: None,
                    checked: Checked { node, tools },
                });
            }
            Err(problem) if problem.reinstalls() => problem,
            Err(problem) => bail!("{} in {}: {problem}", self.what(), self.dir.display()),
        };
        self.remove_partials();
        let partial = self.partial();
        let installed = async {
            std::fs::create_dir_all(&partial)
                .with_context(|| format!("creating {}", partial.display()))?;
            npm.install(&partial, &self.version).await?;
            check_in(&self.node, &partial, &self.version, self.wait)
                .await
                .map_err(|problem| anyhow!("the new install failed its check: {problem}"))
        }
        .await;
        let tools = match installed {
            Ok(tools) => tools,
            Err(e) => {
                remove(&partial);
                return Err(e.context(format!(
                    "couldn't install {} in {}, so nothing there changed",
                    self.what(),
                    self.dir.display()
                )));
            }
        };
        self.replace_with(&partial)?;
        Ok(Ensured {
            fixed: Some(found),
            checked: Checked { node, tools },
        })
    }

    /// What [`Install::check`] found, in a line for listings.
    pub fn status(&self, found: &Result<Checked, Problem>) -> String {
        let dir = self.dir.display();
        match found {
            Ok(checked) => format!(
                "installed and checked in {dir} (node {}; it lists the tools of \
                 {DEVBOX_VERSION})",
                checked.node
            ),
            Err(problem @ Problem::Node(_)) => format!("not checked: {problem}"),
            Err(Problem::Missing) => format!(
                "not installed in {dir}: Proofkin installs it with npm before it uses the server"
            ),
            Err(problem @ Problem::Broken(_)) => format!(
                "installed in {dir}, but {problem}: Proofkin installs it again from scratch \
                 before it uses the server"
            ),
            Err(problem @ Problem::Late(_)) => format!(
                "installed in {dir}, but {problem}: Proofkin checks it again before it uses the \
                 server"
            ),
            Err(problem @ Problem::Tools { .. }) => format!(
                "installed in {dir}, but {problem}: tasks don't get the server while it fails \
                 its check"
            ),
        }
    }

    /// A new folder beside the install, for a new install of the version or the old one moved
    /// aside: `.partial-<version>-<id>`, which [`Install::remove_partials`] removes.
    fn partial(&self) -> PathBuf {
        self.root().join(format!(
            ".partial-{}-{}",
            self.version,
            uuid::Uuid::new_v4().simple()
        ))
    }

    /// Removes the folders that installs of the version left beside it, when they were
    /// stopped midway or couldn't remove them.
    fn remove_partials(&self) {
        let prefix = format!(".partial-{}-", self.version);
        let Ok(entries) = std::fs::read_dir(self.root()) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let left = name
                .to_str()
                .and_then(|name| name.strip_prefix(&prefix))
                .is_some_and(|id| id.len() == 32 && id.chars().all(|c| c.is_ascii_hexdigit()));
            if left {
                remove(&entry.path());
            }
        }
    }

    /// Puts the checked install in `partial` in this one's place. The one in use, if any, is
    /// moved aside first and then removed, so the folder in use always holds a whole install.
    fn replace_with(&self, partial: &Path) -> Result<()> {
        let old = self.dir.symlink_metadata().is_ok().then(|| self.partial());
        if let Some(old) = &old
            && let Err(e) = crate::factory::store::rename_dir(&self.dir, old)
        {
            remove(partial);
            return Err(e.context(format!(
                "moving the install in {} aside (does a task still run it?)",
                self.dir.display()
            )));
        }
        if let Err(e) = crate::factory::store::rename_dir(partial, &self.dir) {
            if let Some(old) = &old {
                let _ = crate::factory::store::rename_dir(old, &self.dir);
            }
            remove(partial);
            return Err(e.context(format!(
                "moving the new install into {}",
                self.dir.display()
            )));
        }
        if let Some(old) = &old {
            remove(old);
        }
        Ok(())
    }
}

/// The npm that installs the package: `PROOFKIN_NPM`, else npm on the PATH (on Windows a batch
/// file, found only by its extension). Tests run a fake.
#[derive(Debug, Clone)]
pub struct Npm {
    program: PathBuf,
    /// Arguments before npm's own: a fake npm's script, for node.
    prefix: Vec<OsString>,
}

impl Npm {
    pub fn system() -> Self {
        let program = crate::profile::env_setting_os("NPM")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(if cfg!(windows) { "npm.cmd" } else { "npm" }));
        Self::with_program(program, Vec::new())
    }

    /// `program`, given `prefix` before npm's arguments.
    pub fn with_program(program: impl Into<PathBuf>, prefix: Vec<OsString>) -> Self {
        Self {
            program: program.into(),
            prefix,
        }
    }

    /// Installs exactly [`DEVBOX_PACKAGE`] `version` in `dir` (`npm install --prefix`), without
    /// the credentials this process inherited: the install scripts of the package and its
    /// dependencies run.
    async fn install(&self, dir: &Path, version: &str) -> Result<()> {
        let spec = format!("{DEVBOX_PACKAGE}@{version}");
        let mut command = Command::new(&self.program);
        command
            .args(&self.prefix)
            .arg("install")
            .arg("--prefix")
            .arg(dir)
            .args([
                "--save-exact",
                "--no-audit",
                "--no-fund",
                "--loglevel=error",
            ])
            .arg(&spec)
            .stdin(Stdio::null())
            .kill_on_drop(true);
        if let Some(root) = dir.parent() {
            command.current_dir(root);
        }
        for var in crate::profile::INHERITED_CREDENTIAL_VARS {
            command.env_remove(var);
        }
        let out = match tokio::time::timeout(INSTALL_WAIT, command.output()).await {
            Ok(Ok(out)) => out,
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => bail!(
                "npm not found ({}): install Node.js {NODE_MAJOR} or later, which comes with npm",
                self.program.display()
            ),
            Ok(Err(e)) => bail!("npm didn't run ({}): {e}", self.program.display()),
            Err(_) => bail!(
                "npm install {spec} took over {} minutes",
                INSTALL_WAIT.as_secs() / 60
            ),
        };
        if !out.status.success() {
            let said = if out.stderr.is_empty() {
                &out.stdout
            } else {
                &out.stderr
            };
            bail!(
                "npm install {spec} failed ({}): {}",
                out.status,
                gist(&String::from_utf8_lossy(said))
            );
        }
        Ok(())
    }
}

/// What `node --version` says, if it is Node.js 18 or later; else what to do.
async fn node_version(node: &Path) -> Result<String, String> {
    let run = Command::new(node)
        .arg("--version")
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output();
    let said = match tokio::time::timeout(NODE_WAIT, run).await {
        Ok(Ok(out)) if out.status.success() => String::from_utf8_lossy(&out.stdout)
            .lines()
            .next()
            .map(str::to_owned),
        Ok(Ok(out)) => {
            return Err(format!(
                "node --version failed ({}): install Node.js {NODE_MAJOR} or later",
                out.status
            ));
        }
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => None,
        Ok(Err(e)) => {
            return Err(format!(
                "node didn't run ({e}): install Node.js {NODE_MAJOR} or later"
            ));
        }
        Err(_) => {
            return Err(format!(
                "node --version took over {} seconds",
                NODE_WAIT.as_secs()
            ));
        }
    };
    node_ready(said.as_deref())
}

/// Whether node, by what `node --version` says (none: not found), can run the Dev Box server:
/// Node.js 18 or later. Its version, or what to do.
pub fn node_ready(node: Option<&str>) -> Result<String, String> {
    let Some(node) = node.map(str::trim).filter(|node| !node.is_empty()) else {
        return Err(format!(
            "node not found: install Node.js {NODE_MAJOR} or later"
        ));
    };
    let node = printable(node);
    match node_major(&node) {
        Some(major) if major >= NODE_MAJOR => Ok(node),
        Some(_) => Err(format!(
            "node {node} is too old: install Node.js {NODE_MAJOR} or later"
        )),
        None => Err(format!(
            "node says its version is {node:?}: install Node.js {NODE_MAJOR} or later"
        )),
    }
}

/// The server's script in the install in `dir`.
fn script_in(dir: &Path) -> PathBuf {
    let mut script = dir.to_path_buf();
    script.extend(DEVBOX_SCRIPT);
    script
}

/// Checks the install of `version` in `dir`, but for Node.js, giving its server, which `node`
/// runs, `wait` to answer each request: the tools its server lists.
async fn check_in(
    node: &Path,
    dir: &Path,
    version: &str,
    wait: Duration,
) -> Result<Vec<String>, Problem> {
    let package = dir
        .join("node_modules")
        .join("@microsoft")
        .join("devbox-mcp");
    let manifest = match std::fs::read_to_string(package.join("package.json")) {
        Ok(text) => text,
        Err(_) if !dir.exists() => return Err(Problem::Missing),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(Problem::Broken(format!(
                "{DEVBOX_PACKAGE}'s package.json is missing"
            )));
        }
        Err(e) => {
            return Err(Problem::Broken(format!(
                "its package.json can't be read: {e}"
            )));
        }
    };
    let said: Value = serde_json::from_str(&manifest)
        .map_err(|e| Problem::Broken(format!("its package.json isn't JSON: {e}")))?;
    let name = said["name"].as_str().unwrap_or("no package");
    if name != DEVBOX_PACKAGE {
        return Err(Problem::Broken(format!(
            "its package.json names {}, not {DEVBOX_PACKAGE}",
            printable(name)
        )));
    }
    let found = said["version"].as_str().unwrap_or("none");
    if found != version {
        return Err(Problem::Broken(format!(
            "its package.json says version {}, not {version}",
            printable(found)
        )));
    }
    let script = script_in(dir);
    if !script.is_file() {
        return Err(Problem::Broken(format!(
            "{} is missing",
            DEVBOX_SCRIPT[3..].join("/")
        )));
    }
    let tools = probe(node, &script, wait).await?;
    compare(&tools)?;
    Ok(tools)
}

/// Whether a server's `tools` are those of [`DEVBOX_VERSION`], [`DEVBOX_LISTED`], in any order:
/// if not, those it lacks and those it adds.
fn compare(tools: &[String]) -> Result<(), Problem> {
    let listed: BTreeSet<&str> = tools.iter().map(String::as_str).collect();
    let missing: Vec<String> = DEVBOX_LISTED
        .iter()
        .filter(|tool| !listed.contains(*tool))
        .map(|tool| (*tool).to_owned())
        .collect();
    let new: Vec<String> = listed
        .iter()
        .filter(|tool| !DEVBOX_LISTED.contains(tool))
        .map(|tool| (*tool).to_owned())
        .collect();
    if missing.is_empty() && new.is_empty() {
        return Ok(());
    }
    Err(Problem::Tools { missing, new })
}

/// Runs the server at `script` with `node`, as tasks run it, until it answers `initialize` and
/// lists its tools, each within `wait`: their names, or why it didn't, with the gist of what it
/// wrote to its standard error (a module it couldn't load, say). It runs without the
/// credentials this process inherited, and ends before this returns.
async fn probe(node: &Path, script: &Path, wait: Duration) -> Result<Vec<String>, Problem> {
    let mut command = Command::new(node);
    command
        .arg(script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for var in crate::profile::INHERITED_CREDENTIAL_VARS {
        command.env_remove(var);
    }
    let mut child = command
        .spawn()
        .map_err(|e| Problem::Broken(format!("node didn't start the server: {e}")))?;
    let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err(Problem::Broken("couldn't talk to the server".to_owned()));
    };
    let said = tokio::spawn(kept(stderr));
    let mut session = Session {
        stdin,
        stdout: BufReader::new(stdout),
        next: 1,
        wait,
    };
    let listed = session.tools().await;
    drop(session);
    // Ended, so its files can be moved: Windows keeps those of a running program in place.
    let _ = child.kill().await;
    let said = tokio::time::timeout(SAID_WAIT, said)
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
    let said = gist(&said);
    let told = |why: String| {
        if said.is_empty() {
            why
        } else {
            format!("{why}; it said: {said}")
        }
    };
    listed.map_err(|unlisted| match unlisted {
        Unlisted::Failed(why) => Problem::Broken(told(why)),
        Unlisted::Late(why) => Problem::Late(told(why)),
    })
}

/// Why a server being checked didn't list its tools.
enum Unlisted {
    /// It failed: it stopped, or answered with an error or with no tools.
    Failed(String),
    /// It didn't answer in time.
    Late(String),
}

impl Unlisted {
    /// The same, said of what it was asked, `asked`.
    fn about(self, asked: &str) -> Self {
        match self {
            Unlisted::Failed(why) => Unlisted::Failed(format!("{asked}: {why}")),
            Unlisted::Late(why) => Unlisted::Late(format!("{asked}: {why}")),
        }
    }
}

/// A session with a server being checked: newline-delimited JSON-RPC over its stdio.
struct Session {
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next: u64,
    /// How long it may take to answer each request.
    wait: Duration,
}

impl Session {
    /// The names of the tools the server lists, once it answered `initialize`.
    async fn tools(&mut self) -> Result<Vec<String>, Unlisted> {
        let hello = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": { "name": "proofkin", "version": env!("CARGO_PKG_VERSION") },
        });
        let initialized = async {
            self.ask("initialize", hello).await?;
            self.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
                .await
        };
        initialized
            .await
            .map_err(|unlisted| unlisted.about("the server didn't answer initialize"))?;
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let params = match &cursor {
                Some(cursor) => json!({ "cursor": cursor }),
                None => json!({}),
            };
            let page = self
                .ask("tools/list", params)
                .await
                .map_err(|unlisted| unlisted.about("the server didn't answer tools/list"))?;
            let Some(listed) = page.get("tools").and_then(Value::as_array) else {
                return Err(Unlisted::Failed(
                    "the server's tools/list has no tools".to_owned(),
                ));
            };
            tools.extend(
                listed
                    .iter()
                    .filter_map(|tool| tool.get("name")?.as_str())
                    .map(printable),
            );
            cursor = page
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        Ok(tools)
    }

    /// Sends request `method` with `params`: its result, within the session's wait.
    async fn ask(&mut self, method: &str, params: Value) -> Result<Value, Unlisted> {
        let id = self.next;
        self.next += 1;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await?;
        let wait = self.wait;
        let reply = tokio::time::timeout(wait, self.reply(id))
            .await
            .map_err(|_| Unlisted::Late(format!("no answer within {wait:?}")))??;
        if let Some(error) = reply.get("error") {
            let said = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("an error");
            return Err(Unlisted::Failed(format!("it said: {}", gist(said))));
        }
        Ok(reply.get("result").cloned().unwrap_or(Value::Null))
    }

    async fn send(&mut self, message: &Value) -> Result<(), Unlisted> {
        let mut line = message.to_string().into_bytes();
        line.push(b'\n');
        let sent = async {
            self.stdin.write_all(&line).await?;
            self.stdin.flush().await
        };
        sent.await
            .map_err(|_| Unlisted::Failed("it stopped".to_owned()))
    }

    /// The server's answer with `id`. Lines that aren't JSON and its notifications are passed
    /// over, and a request of its own is told it isn't served (a ping is answered).
    async fn reply(&mut self, id: u64) -> Result<Value, Unlisted> {
        loop {
            let mut line = Vec::new();
            let read = (&mut self.stdout)
                .take(MAX_LINE as u64)
                .read_until(b'\n', &mut line)
                .await
                .map_err(|e| Unlisted::Failed(format!("reading its answer: {e}")))?;
            if read == 0 {
                return Err(Unlisted::Failed("it stopped".to_owned()));
            }
            if read == MAX_LINE && !line.ends_with(b"\n") {
                return Err(Unlisted::Failed(format!(
                    "it answered with a line over {MAX_LINE} bytes"
                )));
            }
            let Ok(reply) = serde_json::from_slice::<Value>(&line) else {
                continue;
            };
            if let Some(method) = reply.get("method") {
                if let Some(asked) = reply.get("id").filter(|asked| !asked.is_null()) {
                    let answer = if method == "ping" {
                        json!({ "jsonrpc": "2.0", "id": asked, "result": {} })
                    } else {
                        json!({ "jsonrpc": "2.0", "id": asked,
                                "error": { "code": -32601, "message": "not served" } })
                    };
                    self.send(&answer).await?;
                }
                continue;
            }
            if reply.get("id").and_then(Value::as_u64) == Some(id) {
                return Ok(reply);
            }
        }
    }
}

/// What `stream` writes until it closes: its last [`MAX_KEPT`] bytes, as text.
async fn kept(mut stream: impl AsyncRead + Unpin) -> String {
    let mut kept = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match stream.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                kept.extend_from_slice(&buf[..read]);
                if kept.len() > 2 * MAX_KEPT {
                    kept.drain(..kept.len() - MAX_KEPT);
                }
            }
        }
    }
    let start = kept.len().saturating_sub(MAX_KEPT);
    String::from_utf8_lossy(&kept[start..]).into_owned()
}

/// The gist of what npm or the server wrote: the first lines that say what went wrong (not a
/// stack trace's), else its last line; on one line, at most [`MAX_TOLD`] characters, with
/// anything that looks like a secret hidden.
fn gist(text: &str) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let errors: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|line| !line.starts_with("at ") && line.to_ascii_lowercase().contains("error"))
        .take(3)
        .collect();
    let told = match (errors.is_empty(), lines.last()) {
        (false, _) => errors.join("; "),
        (true, Some(last)) => (*last).to_owned(),
        (true, None) => String::new(),
    };
    let told: String = told
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_TOLD)
        .collect();
    crate::redact::redact(&told).0
}

/// A name or version the package gave, safe to print: no control characters, at most 100.
fn printable(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(100).collect()
}

/// Removes `path`, a folder or a file, if it can; an install's leftovers that it can't are
/// removed by the next install of the version.
fn remove(path: &Path) {
    let removed = if path.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
    if let Err(e) = removed
        && e.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!("could not remove {}: {e}", path.display());
    }
}

/// The lock one process at a time holds while it checks, installs or replaces an install of a
/// version, at `path`: held until dropped. The system lets go of it when its process ends, so
/// one killed midway doesn't keep it.
async fn lock(path: &Path) -> Result<std::fs::File> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    let deadline = Instant::now() + LOCK_WAIT;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            Err(std::fs::TryLockError::WouldBlock) => bail!(
                "another Proofkin process has been installing or checking {DEVBOX_PACKAGE} for \
                 over {} minutes ({} is locked)",
                LOCK_WAIT.as_secs() / 60,
                path.display()
            ),
            Err(std::fs::TryLockError::Error(e)) => {
                return Err(e).with_context(|| format!("locking {}", path.display()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The ten tools 0.0.3-alpha.4 lists, in its order.
    const TEN: [&str; 10] = [
        "devbox_resource",
        "project_resource",
        "pool_resource",
        "schedule_resource",
        "get_operation_status",
        "devbox_entra_id_check",
        "devbox_think",
        "search_doc",
        "devbox_action",
        "task_resource",
    ];

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| (*name).to_owned()).collect()
    }

    /// A fake npm (tests/fixtures/fake_npm.cjs) in a folder of its own, with the fake Dev Box
    /// server it installs (devbox_mcp.mjs, on fake_mcp.mjs), and a Proofkin home to install in.
    struct FakeNpm(tempfile::TempDir);

    impl FakeNpm {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests")
                .join("fixtures");
            let npm = dir.path().join("npm");
            std::fs::create_dir(&npm).unwrap();
            for file in ["fake_npm.cjs", "devbox_mcp.mjs", "fake_mcp.mjs"] {
                std::fs::copy(fixtures.join(file), npm.join(file)).unwrap();
            }
            Self(dir)
        }

        fn npm(&self) -> Npm {
            let script = self.0.path().join("npm").join("fake_npm.cjs");
            Npm::with_program("node", vec![script.into()])
        }

        /// The install of `version` in the home here.
        fn install(&self, version: &str) -> Install {
            Install::in_home(&self.0.path().join("home"), version).unwrap()
        }

        /// What the fake registry holds, by version, instead of what 0.0.3-alpha.4 holds.
        fn holds(&self, registry: Value) {
            let file = self.0.path().join("npm").join("registry.json");
            std::fs::write(file, registry.to_string()).unwrap();
        }

        /// How many times npm ran.
        fn runs(&self) -> usize {
            let calls = self.0.path().join("npm").join("calls.jsonl");
            std::fs::read_to_string(calls)
                .unwrap_or_default()
                .lines()
                .count()
        }
    }

    /// The names in the folder that holds `install`, but for the locks: the installs, and what
    /// installs left beside them.
    fn beside(install: &Install) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(install.root())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| !name.starts_with(".lock-"))
            .collect();
        names.sort();
        names
    }

    /// The package.json of the package in `install`, changed by `change`.
    fn change_manifest(install: &Install, change: impl FnOnce(&mut Value)) {
        let file = install
            .dir()
            .join("node_modules")
            .join("@microsoft")
            .join("devbox-mcp")
            .join("package.json");
        let mut manifest: Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        change(&mut manifest);
        std::fs::write(file, manifest.to_string()).unwrap();
    }

    #[tokio::test]
    async fn devbox_install_check_reinstalls_broken_install() {
        let fake = FakeNpm::new();
        let install = fake.install(DEVBOX_VERSION);
        assert_eq!(install.check().await.unwrap_err(), Problem::Missing);
        let ensured = install.ensure(&fake.npm()).await.unwrap();
        assert_eq!(ensured.fixed, Some(Problem::Missing));
        assert_eq!(fake.runs(), 1);

        // Broken each way its check finds, it is found so and installed again from scratch, not
        // over the broken one; then it passes the check.
        let dir = install.dir().to_path_buf();
        let package = dir
            .join("node_modules")
            .join("@microsoft")
            .join("devbox-mcp");
        let script = package.join("dist").join("devbox-mcp-server.mjs");
        let dependency = dir
            .join("node_modules")
            .join("@azure")
            .join("msal-node-runtime");
        let breaks: [(&dyn Fn(), &str); 5] = [
            // As a start killed during npx's install once left it.
            (
                &|| std::fs::remove_dir_all(dependency.join("dist")).unwrap(),
                "the server didn't answer initialize: it stopped; it said: Error \
                 [ERR_MODULE_NOT_FOUND]: Cannot find module",
            ),
            (
                &|| std::fs::remove_file(&script).unwrap(),
                "dist/devbox-mcp-server.mjs is missing",
            ),
            (
                &|| change_manifest(&install, |m| m["version"] = "0.0.2".into()),
                "its package.json says version 0.0.2, not 0.0.3-alpha.4",
            ),
            (
                &|| std::fs::write(&script, "process.exit(3);\n").unwrap(),
                "the server didn't answer initialize: it stopped",
            ),
            (
                &|| std::fs::remove_dir_all(&package).unwrap(),
                "@microsoft/devbox-mcp's package.json is missing",
            ),
        ];
        for (n, (break_it, says)) in breaks.iter().enumerate() {
            std::fs::write(dir.join("left.txt"), "only in the broken install").unwrap();
            break_it();
            let problem = install.check().await.unwrap_err();
            assert!(
                matches!(problem, Problem::Broken(_)) && problem.to_string().contains(says),
                "{says}: {problem}"
            );
            let ensured = install.ensure(&fake.npm()).await.unwrap();
            assert_eq!(ensured.fixed, Some(problem));
            assert!(!dir.join("left.txt").exists(), "{says}: not from scratch");
            assert_eq!(install.check().await.unwrap().tools, TEN);
            assert_eq!(fake.runs(), n + 2);
            assert_eq!(beside(&install), [DEVBOX_VERSION], "nothing left beside it");
        }

        // An install killed midway, or one that fails its check, never takes the place of the
        // one in use, which stays as it was, broken here; nothing is left beside it.
        std::fs::remove_file(&script).unwrap();
        let broken = install.check().await.unwrap_err();
        for (held, says) in [
            (
                json!({"killed": true}),
                "npm install @microsoft/devbox-mcp@0.0.3-alpha.4 failed",
            ),
            (
                json!({"broken": true}),
                "the new install failed its check: broken (the server didn't answer initialize: \
                 it stopped; it said: Error [ERR_MODULE_NOT_FOUND]",
            ),
        ] {
            fake.holds(json!({ DEVBOX_VERSION: held }));
            let err = format!("{:#}", install.ensure(&fake.npm()).await.unwrap_err());
            let what = format!(
                "couldn't install @microsoft/devbox-mcp 0.0.3-alpha.4 in {}, so nothing there \
                 changed: ",
                dir.display()
            );
            assert!(err.contains(&what) && err.contains(says), "{err}");
            assert_eq!(install.check().await.unwrap_err(), broken);
            assert_eq!(beside(&install), [DEVBOX_VERSION]);
        }
        let other = fake.install("0.0.4");
        fake.holds(json!({"0.0.4": {"killed": true}}));
        assert!(other.ensure(&fake.npm()).await.is_err());
        assert_eq!(beside(&install), [DEVBOX_VERSION], "no install of 0.0.4");

        // What an install stopped with its process left beside it goes with the next install.
        fake.holds(json!({}));
        let left = install
            .root()
            .join(format!(".partial-{DEVBOX_VERSION}-{}", "0".repeat(32)));
        std::fs::create_dir_all(left.join("node_modules")).unwrap();
        let ensured = install.ensure(&fake.npm()).await.unwrap();
        assert_eq!(ensured.fixed, Some(broken));
        assert_eq!(beside(&install), [DEVBOX_VERSION]);
        install.check().await.unwrap();

        // A server that only doesn't answer in time may be on a busy machine: it fails its
        // check, but isn't installed again over the one in use, which a task may be running.
        let mut busy = install.clone();
        busy.wait = Duration::from_millis(500);
        change_manifest(&install, |m| m["fakeHangs"] = true.into());
        let runs = fake.runs();
        let problem = busy.check().await.unwrap_err();
        let late = "the server didn't answer initialize: no answer within 500ms";
        assert_eq!(problem, Problem::Late(late.to_owned()));
        let err = busy.ensure(&fake.npm()).await.unwrap_err().to_string();
        assert!(
            err.ends_with(&format!(": too slow to check ({late})")),
            "{err}"
        );
        assert_eq!(fake.runs(), runs);
        let status = busy.status(&Err(problem));
        assert!(
            status.ends_with("Proofkin checks it again before it uses the server"),
            "{status}"
        );
    }

    #[tokio::test]
    async fn devbox_tools_list_matches_pinned_version() {
        let fake = FakeNpm::new();
        let install = fake.install(DEVBOX_VERSION);
        let ensured = install.ensure(&fake.npm()).await.unwrap();
        // Run as tasks run it, the server lists the ten tools of 0.0.3-alpha.4, and the preset
        // offers tasks all of them but task_resource.
        assert_eq!(ensured.checked.tools, TEN);
        let offered = super::super::McpPreset::devbox(None)
            .unwrap()
            .server(&[])
            .unwrap()
            .tools;
        let left_out: Vec<&String> = ensured
            .checked
            .tools
            .iter()
            .filter(|tool| !offered.contains(tool))
            .collect();
        assert_eq!(left_out, ["task_resource"]);
        assert!(
            offered
                .iter()
                .all(|tool| ensured.checked.tools.contains(tool))
        );
        let checked = install.check().await.unwrap();
        assert_eq!(checked.tools, TEN);
        let status = install.status(&Ok(checked.clone()));
        assert_eq!(
            status,
            format!(
                "installed and checked in {} (node {}; it lists the tools of 0.0.3-alpha.4)",
                install.dir().display(),
                checked.node
            )
        );
        assert_eq!(
            ensured.describe(&install),
            format!("{status}, just installed with npm")
        );

        // Listed in another order, they are still its tools.
        let mut reordered = TEN;
        reordered.reverse();
        fake.holds(json!({"0.0.4-beta.1": {"tools": reordered}}));
        let next = fake.install("0.0.4-beta.1");
        assert_eq!(
            next.ensure(&fake.npm()).await.unwrap().checked.tools,
            reordered
        );
    }

    #[tokio::test]
    async fn devbox_tools_list_reports_missing_and_new_tools() {
        let fake = FakeNpm::new();
        let mut renamed: Vec<&str> = TEN
            .into_iter()
            .filter(|tool| !matches!(*tool, "devbox_think" | "search_doc"))
            .collect();
        renamed.push("devbox_create");
        let mut more = TEN.to_vec();
        more.push("devbox_delete_all");
        fake.holds(json!({
            "0.0.4-alpha.1": {"tools": renamed},
            "0.0.4-alpha.2": {"tools": more},
            "0.0.4-alpha.3": {"tools": TEN[..9]},
        }));

        // A version whose tools changed isn't installed, and the check says which tools are
        // missing and which are new.
        let tested = "its tools aren't those of 0.0.3-alpha.4, the version Proofkin is tested with";
        for (version, problem, says) in [
            (
                "0.0.4-alpha.1",
                Problem::Tools {
                    missing: names(&["devbox_think", "search_doc"]),
                    new: names(&["devbox_create"]),
                },
                "(missing: devbox_think, search_doc; new: devbox_create)",
            ),
            (
                "0.0.4-alpha.2",
                Problem::Tools {
                    missing: Vec::new(),
                    new: names(&["devbox_delete_all"]),
                },
                "(new: devbox_delete_all)",
            ),
            (
                "0.0.4-alpha.3",
                Problem::Tools {
                    missing: names(&["task_resource"]),
                    new: Vec::new(),
                },
                "(missing: task_resource)",
            ),
        ] {
            assert_eq!(problem.to_string(), format!("{tested} {says}"));
            let install = fake.install(version);
            let err = format!("{:#}", install.ensure(&fake.npm()).await.unwrap_err());
            assert!(
                err.contains(&format!("the new install failed its check: {problem}")),
                "{err}"
            );
            assert!(!install.dir().exists(), "{version} isn't put in place");
        }

        // An install in use whose server lists other tools is reported, and not installed again:
        // that version lists them.
        let install = fake.install(DEVBOX_VERSION);
        install.ensure(&fake.npm()).await.unwrap();
        let runs = fake.runs();
        change_manifest(&install, |m| m["fakeTools"] = json!(renamed));
        let problem = install.check().await.unwrap_err();
        assert_eq!(
            problem,
            Problem::Tools {
                missing: names(&["devbox_think", "search_doc"]),
                new: names(&["devbox_create"]),
            }
        );
        assert!(!problem.reinstalls());
        let err = install.ensure(&fake.npm()).await.unwrap_err().to_string();
        assert_eq!(
            err,
            format!(
                "@microsoft/devbox-mcp 0.0.3-alpha.4 in {}: {problem}",
                install.dir().display()
            )
        );
        assert_eq!(fake.runs(), runs);
        assert_eq!(
            install.status(&Err(problem.clone())),
            format!(
                "installed in {}, but {problem}: tasks don't get the server while it fails its \
                 check",
                install.dir().display()
            )
        );
    }

    #[test]
    fn devbox_server_needs_node_18_or_later() {
        assert_eq!(node_ready(Some("v18.0.0\n")), Ok("v18.0.0".to_owned()));
        assert_eq!(node_ready(Some("v24.19.0")), Ok("v24.19.0".to_owned()));
        for (node, says) in [
            (None, "node not found: install Node.js 18 or later"),
            (Some(""), "node not found: install Node.js 18 or later"),
            (
                Some("v16.20.0"),
                "node v16.20.0 is too old: install Node.js 18 or later",
            ),
            (
                Some("nonsense"),
                "node says its version is \"nonsense\": install Node.js 18 or later",
            ),
        ] {
            assert_eq!(node_ready(node), Err(says.to_owned()), "{node:?}");
        }
        // Without it, an install isn't checked, nor installed: it says why.
        let install = Install::in_home(Path::new("home"), DEVBOX_VERSION).unwrap();
        let why = node_ready(None).unwrap_err();
        assert_eq!(
            install.status(&Err(Problem::Node(why))),
            "not checked: node not found: install Node.js 18 or later"
        );
        assert!(!Problem::Node(String::new()).reinstalls());
    }
}
