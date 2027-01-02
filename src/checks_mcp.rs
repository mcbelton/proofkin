//! The step's checks as a tool for its model: a small MCP server over stdio,
//! `proofkin task-checks`, which a worker starts for a task that asks for checks (see
//! [`crate::agent`]). Its one tool, [`TOOL`], runs one of the checks its folder defines in the
//! task's workspace and says how it went, so the model learns of a mistake while it works
//! instead of from a failed attempt. Where the task has full access, it also runs check
//! `changed` on the workspace as it is, and tests the model names ([`Offers`], issue #1768). It
//! runs them outside the model's sandbox, as the runtime runs the checks after the model, so
//! tests that need what the sandbox blocks (loopback above all, and on Windows Git's sh.exe,
//! which a clone, fetch or push over a local path starts) run too. A test named as
//! `TARGET::NAME` runs only once its target's own list of tests has it, and one test may run
//! again and again in one call, to show how often it fails (issue #1940). One browser spec of
//! check `e2e` runs alone by its file's name (issue #5195). Only the server's
//! own record of a passing check on the identical tree can stand in for a step's check,
//! never the model's report or a list of tests it picked.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, Lines,
};
use tokio::time::{Instant, MissedTickBehavior};

use crate::changed_tests::{
    Builds, MayLoad, Outcome, Start, Target, TestTargets, may_load, target_of,
};
use crate::check_slots::{CheckSlots, QUICK_SECS_ENV, SLOTS_ENV};
use crate::e2e::Spec;
use crate::evidence::{CheckOptions, CheckProgress, CheckResult};
use crate::mcp::McpServer;
use crate::pulls::claims::CLAIMS_GATE;
use crate::spec::{CHANGED, DEPS};

/// The server's name in the task's MCP servers.
pub const SERVER: &str = "proofkin-checks";
/// Its one tool.
pub const TOOL: &str = "run_check";
/// The most times a task's model may call the tool: each call is one run.
pub const MAX_RUNS: u32 = 10;
/// The most tests one call may name.
pub const MAX_TESTS: usize = 20;
/// The most times one call may run a test in a row (`repeat`).
pub const MAX_REPEAT: u64 = 100;
/// What a call's arguments may have.
const ARGUMENTS: [&str; 4] = ["name", "tests", "repeat", "spec"];
/// The longest a test's name or path may be.
const MAX_NAME: usize = 256;
/// What the runs of the tests a model names go by, in the answer and the check slots' history.
const TESTS: &str = "tests";
/// Characters kept of each failed run's output in the answer to a call that names tests.
const RUN_KEPT: usize = 3_000;
/// Characters kept of all of them.
const RUNS_KEPT: usize = 8_000;
/// The longest one run may take, the same limit as the runtime's.
pub const RUN_TIMEOUT: Duration = crate::evidence::CHECK_TIMEOUT;
/// Transport backstop, not the check deadline. The provider takes a fixed wall-clock
/// timeout, so leave the 30-minute limit to the server once it actually starts the check.
/// Stay within the largest millisecond delay supported by the SDKs' JavaScript timers.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(i32::MAX as u64 / 1000);
/// Keep clients that request progress informed even when a check is only queued.
const PROGRESS_INTERVAL: Duration = Duration::from_secs(10);
/// The MCP versions it speaks, newest first.
const VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

/// The MCP server a worker gives a task's model: `program` (this program) serving
/// `checks` (name, command) in the task's workspace `dir`, and what `offers` says besides. In a
/// step checked with `deps`, `deps` is what the workspace's Cargo manifests were
/// ([`manifests`]) when `deps` last ran in the task, or when it started: a check after one
/// changed runs `deps` first.
pub fn server(
    program: &Path,
    dir: &Path,
    checks: &[(String, String)],
    deps: Option<&str>,
    offers: &Offers,
) -> Result<McpServer> {
    let mut args = vec![
        "task-checks".to_owned(),
        AGENT_VERSION_ARG.to_owned(),
        VERSION.to_owned(),
        "--dir".to_owned(),
        dir.display().to_string(),
    ];
    for def in check_defs(checks) {
        args.push("--check".to_owned());
        args.push(def);
    }
    if let Some(manifests) = deps {
        args.push(DEPS_ARG.to_owned());
        args.push(manifests.to_owned());
    }
    args.extend(offers.args());
    // The provider may start the server in a different directory or with a different
    // environment. Give it the same queue and limits as the worker's own checks.
    let slots = CheckSlots::for_user()?;
    let mut env = BTreeMap::from([
        (
            "PROOFKIN_HOME".to_owned(),
            slots
                .home
                .to_str()
                .context("Proofkin home is not valid UTF-8")?
                .to_owned(),
        ),
        (SLOTS_ENV.to_owned(), slots.limit.to_string()),
        (QUICK_SECS_ENV.to_owned(), slots.quick_secs.to_string()),
    ]);
    if let Ok(floors) = std::env::var(crate::resources::FLOORS_ENV) {
        env.insert(crate::resources::FLOORS_ENV.to_owned(), floors);
    }
    // Its checks count for the profile whose work folder holds them (#2268), though the
    // provider doesn't pass the variable on (see INHERITED_CREDENTIAL_VARS).
    let work_dir = crate::profile::WORK_DIR_VAR;
    if let Some(dir) = std::env::var(work_dir).ok().filter(|dir| !dir.is_empty()) {
        env.insert(work_dir.to_owned(), dir);
    }
    let limits = crate::resources::check_limits();
    if !limits.is_empty() {
        env.insert(
            crate::resources::LIMITS_ENV.to_owned(),
            serde_json::to_string(&limits)?,
        );
    }
    Ok(McpServer {
        env,
        tools: vec![TOOL.to_owned()],
        timeout_secs: Some(CALL_TIMEOUT.as_secs()),
        ..McpServer::local(program.display().to_string(), args)
    })
}

/// The `--check` arguments [`server`] gives for `checks` (name, command).
fn check_defs(checks: &[(String, String)]) -> Vec<String> {
    checks
        .iter()
        .map(|(name, command)| format!("{name}={command}"))
        .collect()
}

/// The checks of `checks` (name, command) the server [`server`] starts leaves out, as it can't
/// serve them, each as "checks tool left out check …: why" for the task's progress and result
/// (#3052). The server serves the others.
pub fn left_out(checks: &[(String, String)]) -> Vec<String> {
    crate::shares::servable_checks(&check_defs(checks))
        .1
        .into_iter()
        .map(|note| format!("checks tool left out {note}"))
        .collect()
}

/// Why a task's model gets no checks tool though it has work the tool would run (#2781), as
/// its progress says it: `why` is "no task-checks program", "the round lacks full access",
/// "the task has no check the tool runs" or "the provider is Codex".
pub fn not_offered(why: &str) -> String {
    format!("checks tool not offered: {why}")
}

/// How long [`probe`] waits for the server to answer as it starts.
const START_TIMEOUT: Duration = Duration::from_secs(30);

/// The most characters of the server's first line on stderr that [`probe`] keeps.
const STDERR_KEPT: usize = 200;

/// Starts `server` ([`server`]) as the model's provider will, and asks it for its tools
/// (#2781): why the model can't have the checks tool when it fails, as "checks tool
/// unavailable: task-checks exited 2 at start: error: …", with its first line on stderr,
/// for the task's progress and result. A server of another Proofkin version that refuses an
/// argument this one gives it fails so. None when it serves [`TOOL`]; the server it started
/// stops either way.
pub async fn probe(server: &McpServer) -> Option<String> {
    probe_within(server, START_TIMEOUT)
        .await
        .err()
        .map(|why| format!("checks tool unavailable: {why}"))
}

async fn probe_within(server: &McpServer, limit: Duration) -> Result<(), String> {
    use tokio::io::AsyncReadExt;

    let program = server
        .command
        .as_deref()
        .ok_or_else(|| "task-checks has no command".to_owned())?;
    let mut child = tokio::process::Command::new(program)
        .args(&server.args)
        .envs(&server.env)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| format!("task-checks couldn't start: {error}"))?;
    let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err("task-checks couldn't start: no pipes to it".to_owned());
    };
    // Read as it comes, so a server that writes much to stderr doesn't block on it.
    let said = tokio::spawn(async move {
        let mut text = Vec::new();
        let _ = stderr.take(16 * 1024).read_to_end(&mut text).await;
        text
    });
    let answered = tokio::time::timeout(limit, ask_tools(stdin, stdout)).await;
    let first_line = |text: Vec<u8>| {
        let text = String::from_utf8_lossy(&text);
        let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
        let line: String = crate::redact::redact(line)
            .0
            .chars()
            .take(STDERR_KEPT)
            .collect();
        Some(line)
    };
    match answered {
        Ok(Ok(Ok(tools))) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            said.abort();
            let served = tools["tools"]
                .as_array()
                .is_some_and(|tools| tools.iter().any(|tool| tool["name"] == TOOL));
            if served {
                Ok(())
            } else {
                Err(format!("task-checks serves no `{TOOL}` tool"))
            }
        }
        Ok(Ok(Err(refused))) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            said.abort();
            Err(format!("task-checks refused to start: {refused}"))
        }
        // It closed its input or output: it exited, or is exiting.
        Ok(Err(_)) => {
            let exited = match tokio::time::timeout(Duration::from_secs(5), child.wait()).await {
                Ok(Ok(status)) => match status.code() {
                    Some(code) => format!("exited {code}"),
                    None => "was stopped".to_owned(),
                },
                _ => {
                    let _ = child.start_kill();
                    let _ = child.wait().await;
                    "closed its output".to_owned()
                }
            };
            let line = tokio::time::timeout(Duration::from_secs(5), said)
                .await
                .ok()
                .and_then(Result::ok)
                .and_then(first_line);
            Err(match line {
                Some(line) => format!("task-checks {exited} at start: {line}"),
                None => format!("task-checks {exited} at start"),
            })
        }
        Err(_) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            said.abort();
            Err(format!(
                "task-checks didn't answer within {} s of starting",
                limit.as_secs()
            ))
        }
    }
}

/// Initializes the server over `stdin` and `stdout` and lists its tools: the list's result,
/// or the error message it answered with. An I/O error when it closes either.
async fn ask_tools(
    mut stdin: impl AsyncWrite + Unpin,
    stdout: impl AsyncRead + Unpin,
) -> std::io::Result<std::result::Result<Value, String>> {
    let mut lines = BufReader::new(stdout).lines();
    let messages = [
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": VERSIONS[0], "capabilities": {},
            "clientInfo": { "name": "proofkin", "version": env!("CARGO_PKG_VERSION") },
        } }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
    ];
    let mut reply = Value::Null;
    for message in messages {
        if message["id"] == 2 {
            let note = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
            stdin.write_all(format!("{note}\n").as_bytes()).await?;
        }
        stdin.write_all(format!("{message}\n").as_bytes()).await?;
        stdin.flush().await?;
        reply = loop {
            let Some(line) = lines.next_line().await? else {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            };
            if let Ok(reply) = serde_json::from_str::<Value>(&line)
                && reply["id"] == message["id"]
            {
                break reply;
            }
        };
        if let Some(error) = reply.get("error") {
            let said = error["message"].as_str().unwrap_or("an error");
            return Ok(Err(crate::redact::redact(said).0));
        }
    }
    Ok(Ok(reply["result"].clone()))
}

/// The argument of [`server`] that says what the manifests were when `deps` last ran.
const DEPS_ARG: &str = "--deps";

/// This program's version, which [`server`] passes as [`AGENT_VERSION_ARG`].
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The argument of [`server`] that names the version of the agent starting the server: one of
/// another version refuses to serve it ([`version_refusal`], #2781).
const AGENT_VERSION_ARG: &str = "--agent-version";

/// The longest [`own_program`] waits for a binary to say its version.
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);

/// Why `proofkin task-checks` of this version doesn't serve an agent that says it runs
/// `agent` (`--agent-version`), or none when they are the same release (#2781). A shared
/// install's binary can be newer than an agent still running the release before it, and that
/// agent's prompt and arguments are its own release's.
pub fn version_refusal(agent: Option<&str>) -> Option<String> {
    refusal(VERSION, agent)
}

/// [`version_refusal`] of a `proofkin task-checks` of version `ours`.
fn refusal(ours: &str, agent: Option<&str>) -> Option<String> {
    let Some(agent) = agent else {
        return Some(format!(
            "task-checks v{ours} refuses an agent that doesn't say its version: restart the \
             agent after the upgrade"
        ));
    };
    let agent = agent.strip_prefix('v').unwrap_or(agent);
    if agent == ours {
        return None;
    }
    let older = matches!(
        (
            ours.parse::<crate::upgrade::Version>(),
            agent.parse::<crate::upgrade::Version>(),
        ),
        (Ok(ours), Ok(agent)) if ours < agent
    );
    let advice = if older {
        "its install holds an older release; restart the agent or install its release again"
    } else {
        "restart the agent after the upgrade"
    };
    Some(format!(
        "task-checks v{ours} refuses agent v{agent}: {advice}"
    ))
}

/// The program an agent starts `proofkin task-checks` from, for one `configured` to (#2781):
/// a binary of this agent's own version. Where an upgrade by another agent of the same install
/// has replaced `configured` with another release, that is the binary this agent runs from
/// when it can still be started: on Linux through `/proc`, on Windows under the name the
/// upgrade moved it to. Otherwise `configured`, which [`server`] tells this agent's version,
/// so it refuses with [`version_refusal`] rather than serving this agent silently.
pub async fn own_program(configured: &Path) -> PathBuf {
    own_of(&candidates(configured), runs_this_version)
        .await
        .unwrap_or_else(|| configured.to_path_buf())
}

/// The first of `candidates` that `ours` says runs this program's version.
async fn own_of(candidates: &[PathBuf], ours: impl AsyncFn(&Path) -> bool) -> Option<PathBuf> {
    for candidate in candidates {
        if ours(candidate).await {
            return Some(candidate.clone());
        }
    }
    None
}

/// Where a binary of this agent's version may be, for [`own_program`]: `configured` first.
fn candidates(configured: &Path) -> Vec<PathBuf> {
    #[allow(unused_mut)]
    let mut found = vec![configured.to_path_buf()];
    // A binary replaced while it runs stays reachable through its process, as long as it runs;
    // Linux shows its old path with " (deleted)" after it.
    #[cfg(target_os = "linux")]
    if let Ok(exe) = std::env::current_exe()
        && exe
            .to_str()
            .map(|path| path.strip_suffix(" (deleted)").unwrap_or(path))
            .is_some_and(|path| Path::new(path) == configured)
    {
        found.push(PathBuf::from(format!("/proc/{}/exe", std::process::id())));
    }
    // An upgrade on Windows moves the binary it replaces aside (`proofkin.exe.old-SECONDS`),
    // which stays while a process runs from it: newest first.
    #[cfg(windows)]
    if let (Some(dir), Some(name)) = (configured.parent(), configured.file_name()) {
        let mut prefix = name.to_os_string();
        prefix.push(".old-");
        let mut old: Vec<(u64, PathBuf)> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name();
                let seconds = name
                    .to_str()?
                    .strip_prefix(prefix.to_str()?)?
                    .parse()
                    .ok()?;
                Some((seconds, entry.path()))
            })
            .collect();
        old.sort_by(|a, b| b.cmp(a));
        found.extend(old.into_iter().map(|(_, path)| path));
    }
    found
}

/// Whether the binary at `path` says it is this program's version (`--version`). What it said
/// is kept until the file changes, so a round doesn't start it each time.
async fn runs_this_version(path: &Path) -> bool {
    type Seen = std::sync::Mutex<BTreeMap<PathBuf, ((u64, Option<std::time::SystemTime>), bool)>>;
    static SEEN: std::sync::OnceLock<Seen> = std::sync::OnceLock::new();
    let Ok(meta) = tokio::fs::metadata(path).await else {
        return false;
    };
    let stamp = (meta.len(), meta.modified().ok());
    let seen = SEEN.get_or_init(Default::default);
    if let Some((at, ours)) = seen.lock().unwrap_or_else(|e| e.into_inner()).get(path)
        && *at == stamp
    {
        return *ours;
    }
    let ours = tokio::time::timeout(PROBE_TIMEOUT, crate::upgrade::try_binary(path))
        .await
        .is_ok_and(|shown| shown.is_ok_and(|shown| shown == format!("proofkin {VERSION}")));
    seen.lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(path.to_path_buf(), (stamp, ours));
    ours
}

/// What the Cargo manifests in `dir` are, for [`server`] and [`deps_passed`]: a digest of
/// them, or a value no digest is if it can't be made, so the model's next check runs `deps`
/// first.
pub async fn manifests(dir: &Path) -> String {
    crate::cargo_deps::manifests_digest(dir)
        .await
        .unwrap_or_else(|_| "unknown".to_owned())
}

/// Tells the server [`server`] made for the workspace `dir` that `deps` passed there: the
/// next time the model runs it, its checks run `deps` first only after a manifest changes from
/// what it is now. A server for a step without `deps` stays as it is.
pub async fn deps_passed(server: &mut McpServer, dir: &Path) {
    if let Some(at) = server.args.iter().rposition(|arg| arg == DEPS_ARG)
        && let Some(arg) = server.args.get_mut(at + 1)
    {
        *arg = manifests(dir).await;
    }
}

/// The argument of [`server`] that names the commit check `changed` compares with.
const CHANGED_FROM_ARG: &str = "--changed-from";

/// The argument of [`server`] that names the commit the task started from, for its checks.
const STEP_BASE_ARG: &str = "--step-base";

/// Tells the server [`server`] made that the task's work now starts from `commit` (its
/// worktree moved onto the repository's newer commit): its checks, `changed` too, compare with
/// it, as the runtime's do. A server that wasn't given such a commit stays as it is.
pub fn moved_to(server: &mut McpServer, commit: &str) {
    for name in [CHANGED_FROM_ARG, STEP_BASE_ARG] {
        if let Some(at) = server.args.iter().rposition(|arg| arg == name)
            && let Some(arg) = server.args.get_mut(at + 1)
        {
            commit.clone_into(arg);
        }
    }
}

/// The argument of `proofkin task-checks` that names the file its task's runs are counted in.
const RUNS_FILE_ARG: &str = "--runs-file";

/// Where the runs a task's model makes through the tool are counted, so that the budget of
/// [`MAX_RUNS`] the tool states is the task's (issue #1768): each model run of the task (each
/// attempt, or another model it falls back to) starts the server again, and that server counts
/// the runs the ones before it made. A file in a folder of Proofkin's home, which the model's
/// sandbox can't write; dropping this, as the task ends, removes it.
pub struct TaskRuns(PathBuf);

impl TaskRuns {
    /// A count of no runs yet, for a task starting.
    pub fn new() -> Result<Self> {
        let home = std::path::absolute(crate::profile::data_root()?)
            .context("resolving Proofkin home for the task's checks")?;
        Self::in_folder(&home.join("task-checks"))
    }

    /// A count of no runs yet, in folder `dir`.
    fn in_folder(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        Ok(Self(dir.join(format!("{}.runs", uuid::Uuid::new_v4()))))
    }

    /// Has the server [`server`] made for the task count its runs here.
    pub fn count_in(&self, server: &mut McpServer) -> Result<()> {
        let path = self
            .0
            .to_str()
            .context("Proofkin home is not valid UTF-8")?;
        server
            .args
            .extend([RUNS_FILE_ARG.to_owned(), path.to_owned()]);
        Ok(())
    }

    /// Only a model step with a post-model verifier needs records. Keep them alongside
    /// its private run budget, never in the checkout or in the model's reply.
    pub(crate) fn record_checks(&self) {
        if reuse_enabled() {
            let log = RunLog {
                keys: std::env::vars_os().map(|(k, _)| env_key(&k)).collect(),
                checks: Vec::new(),
                pending: None,
            };
            if let Err(error) = log.save(&self.0) {
                eprintln!("could not enable checks tool records: {error:#}");
            }
        }
    }

    pub(crate) async fn reuse(&self, dir: &Path, check: ToolCheck<'_>) -> Option<CheckResult> {
        if !reuse_enabled() || !check.eligible() {
            return None;
        }
        let log = RunLog::load(&self.0)?;
        if log.pending.as_deref() == Some(check.name()) {
            return None;
        }
        let run = log
            .checks
            .into_iter()
            .rev()
            .find(|r| r.result.name == check.name())?;
        if !run.complete
            || !run.result.passed
            || run.result.exit_code != Some(0)
            || run.result.fails_without_change
            || run.result.timed_out_to_ci
            || run.result.command != crate::redact::redact(check.command()).0
            || run.before.is_none()
            || run.before != run.after
            || run.before != check.snapshot(&self.0, dir).await
        {
            return None;
        }
        Some(
            run.result
                .reused(chrono::DateTime::from_timestamp(run.at, 0)?),
        )
    }
}

impl Drop for TaskRuns {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        let _ = std::fs::remove_file(self.0.with_extension("checks.json"));
        let _ = std::fs::remove_file(phase_file(&self.0));
    }
}

/// The file beside a task's `runs` that says what the call being served does now.
fn phase_file(runs: &Path) -> PathBuf {
    runs.with_extension("phase")
}

/// Where `server`, which counts its task's runs ([`TaskRuns::count_in`]), says what its call
/// does now ([`phase`]).
pub(crate) fn phases_of(server: &McpServer) -> Option<PathBuf> {
    let at = server.args.iter().rposition(|arg| arg == RUNS_FILE_ARG)?;
    server
        .args
        .get(at + 1)
        .map(|runs| phase_file(Path::new(runs)))
}

/// What a call of the tool does now: it waits for a check slot, which its timeout leaves out,
/// or runs. Each time that changes, its `number` goes up, and goes on in the server's next call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CallPhase {
    pub(crate) number: u64,
    pub(crate) waiting: bool,
}

/// The phase in `file`, or none while no call says one.
pub(crate) fn phase(file: &Path) -> Option<CallPhase> {
    let text = std::fs::read_to_string(file).ok()?;
    let (number, state) = text.split_once(' ')?;
    Some(CallPhase {
        number: number.parse().ok()?,
        waiting: match state {
            "wait" => true,
            "run" => false,
            _ => return None,
        },
    })
}

/// Keeps a call's phase in its file, which goes when the call ends or is dropped.
struct Phases {
    file: Option<PathBuf>,
    /// The number of the last phase of all the server's calls: those queued behind this one
    /// read the same file, so none may repeat.
    last: Arc<AtomicU64>,
    waiting: bool,
}

impl Phases {
    fn new(runs: Option<&Path>, last: Arc<AtomicU64>) -> Self {
        Self {
            file: runs.map(phase_file),
            last,
            waiting: false,
        }
    }

    fn note(&mut self, state: &CheckProgress) {
        let waiting = match state {
            CheckProgress::Waiting(_) | CheckProgress::Held(_) => true,
            CheckProgress::Starting => false,
            CheckProgress::CargoLock(_) => return,
        };
        // A wait is reported again and again; each start is a run of its own.
        if waiting && self.waiting {
            return;
        }
        self.waiting = waiting;
        let number = self.last.fetch_add(1, Ordering::Relaxed) + 1;
        let Some(file) = &self.file else { return };
        let state = if waiting { "wait" } else { "run" };
        if let Err(error) = std::fs::write(file, format!("{number} {state}")) {
            eprintln!("could not note the check's phase: {error}");
        }
    }
}

impl Drop for Phases {
    fn drop(&mut self) {
        if let Some(file) = &self.file {
            let _ = std::fs::remove_file(file);
        }
    }
}

fn reuse_enabled() -> bool {
    crate::profile::env_setting("REUSE_TOOL_CHECKS").as_deref() != Some("0")
}

fn env_key(key: &std::ffi::OsStr) -> std::ffi::OsString {
    if cfg!(windows) {
        key.to_ascii_uppercase()
    } else {
        key.to_owned()
    }
}

#[derive(Serialize, Deserialize)]
struct RunLog {
    // Only names, never the worker's environment values.
    keys: BTreeSet<std::ffi::OsString>,
    checks: Vec<ToolRun>,
    pending: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct ToolRun {
    at: i64,
    complete: bool,
    before: Option<String>,
    after: Option<String>,
    result: CheckResult,
}

impl RunLog {
    fn load(path: &Path) -> Option<Self> {
        let bytes = match std::fs::read(path.with_extension("checks.json")) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
            Err(e) => {
                eprintln!("could not read checks tool records: {e}");
                return None;
            }
        };
        serde_json::from_slice(&bytes)
            .map_err(|e| eprintln!("invalid checks tool records: {e}"))
            .ok()
    }

    fn save(&self, path: &Path) -> Result<()> {
        crate::store::write_atomic_private(
            &path.with_extension("checks.json"),
            &serde_json::to_vec(self)?,
        )
    }
}

/// Only these two calls run the same check as the step verifier. In particular, a
/// named-test build, a claims gate and a perf run without its baseline aren't candidates.
pub(crate) enum ToolCheck<'a> {
    /// Its name and command, and the commit the step started from, if known.
    Command(&'a str, &'a str, Option<&'a str>),
    /// From where, and whether it leaves a selection too large for this worker to the pull
    /// request's CI.
    Changed(&'a Start<'a>, bool),
}

impl ToolCheck<'_> {
    fn name(&self) -> &str {
        match self {
            Self::Command(name, ..) => name,
            Self::Changed(..) => CHANGED,
        }
    }

    fn command(&self) -> &str {
        match self {
            Self::Command(_, command, _) => command,
            Self::Changed(..) => "built-in changed",
        }
    }

    fn eligible(&self) -> bool {
        match self {
            Self::Command(name, command, _) => {
                !crate::spec::is_built_in(name)
                    && !name.eq_ignore_ascii_case(crate::pulls::CLAIMS_CHECK)
                    && !matches!(*name, CLAIMS_GATE | crate::perf::CHECK)
                    && !command.to_ascii_lowercase().contains("evidence.py")
            }
            Self::Changed(..) => true,
        }
    }

    async fn snapshot(&self, task: &Path, dir: &Path) -> Option<String> {
        self.fingerprint(task, dir)
            .await
            .map_err(|e| eprintln!("cannot reuse check {}: {e:#}", self.name()))
            .ok()
    }

    async fn fingerprint(&self, task: &Path, dir: &Path) -> Result<String> {
        let mut hash = Sha256::new();
        field(&mut hash, VERSION.as_bytes());
        field(&mut hash, task.as_os_str().as_encoded_bytes());
        field(&mut hash, dir.as_os_str().as_encoded_bytes());
        field(&mut hash, self.name().as_bytes());
        let command = match self {
            Self::Command(_, command, start) => {
                for (key, value) in crate::e2e::step_environment(command, *start) {
                    field(&mut hash, key.as_bytes());
                    field(&mut hash, value.as_bytes());
                }
                *command
            }
            Self::Changed(start, ci) => {
                field(&mut hash, start.commit.as_bytes());
                for path in [start.prefix, start.repo, start.root] {
                    field(&mut hash, path.as_os_str().as_encoded_bytes());
                }
                // Not the times it estimates from: each run records its own.
                hash.update([u8::from(*ci)]);
                "cargo test"
            }
        };
        field(&mut hash, command.as_bytes());
        check_inputs(&mut hash, dir, command).await?;
        // A share may be one package of a workspace. Its checks can also build the
        // other packages, which a plain `ls-files` from the share would omit.
        let head =
            crate::changed_tests::git(dir, &["rev-parse", "--show-toplevel", "--verify", "HEAD"])
                .await?;
        let mut lines = head.lines();
        let (Some(root), Some(_), None) = (lines.next(), lines.next(), lines.next()) else {
            anyhow::bail!("Git did not report the checkout and commit");
        };
        let root = PathBuf::from(root);
        ensure!(root.is_absolute(), "invalid checkout path");
        field(&mut hash, head.as_bytes());
        let files = crate::changed_tests::git(
            &root,
            &[
                "ls-files",
                "-tz",
                "--stage",
                "--cached",
                "--others",
                "--exclude-standard",
            ],
        )
        .await?;
        tokio::task::spawn_blocking(move || hash_files(hash, &root, &files)).await?
    }
}

fn field(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

/// Fingerprint the environment the child actually inherits, including PATH, flags
/// and overrides. A rustup proxy can select a different toolchain at the same path.
async fn check_inputs(hash: &mut Sha256, dir: &Path, command: &str) -> Result<()> {
    use tokio::process::Command;

    let mut env: BTreeMap<_, _> = std::env::vars_os().map(|(k, v)| (env_key(&k), v)).collect();
    crate::evidence::removed_from_checks(|key| {
        env.remove(&env_key(key));
    });
    hash.update((env.len() as u64).to_le_bytes());
    for (key, value) in env {
        field(hash, key.as_encoded_bytes());
        field(hash, value.as_encoded_bytes());
    }
    let path = std::env::var_os("PATH").context("no search path")?;
    let program = command.split_whitespace().next().context("empty command")?;
    if let Some(file) = crate::check_tools::find_program(&path, program) {
        let file = file.canonicalize()?;
        field(hash, file.as_os_str().as_encoded_bytes());
        let meta = file.metadata()?;
        hash.update(meta.len().to_le_bytes());
        hash.update(
            meta.modified()?
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
                .to_le_bytes(),
        );
    } else {
        ensure!(program == "echo", "cannot identify the check program");
    }
    if matches!(program, "cargo" | "rustc") {
        let override_name = command
            .split_whitespace()
            .nth(1)
            .filter(|s| s.starts_with('+'));
        let mut tools: Vec<(&str, &[&str])> = vec![("cargo", &["-Vv"]), ("rustc", &["-Vv"])];
        if command.contains("clippy") {
            tools.push(("clippy-driver", &["--version"]));
        }
        if command.contains("fmt") {
            tools.push(("rustfmt", &["--version"]));
        }
        if command.contains("nextest") {
            // Installed apart from the toolchain. Cargo finds the one the check runs.
            tools.push(("cargo", &["nextest", "--version"]));
        }
        for (tool, args) in tools {
            let mut cmd = Command::new(tool);
            crate::evidence::check_environment(&mut cmd);
            cmd.current_dir(dir)
                .args(override_name)
                .args(args)
                .stdin(std::process::Stdio::null())
                .kill_on_drop(true);
            let version = tokio::time::timeout(PROBE_TIMEOUT, cmd.output()).await??;
            ensure!(
                version.status.success() && !version.stdout.is_empty(),
                "no version from {tool} {}",
                args.join(" ")
            );
            field(hash, &version.stdout);
        }
    }
    Ok(())
}

/// The count and these records share a lifetime but not a file: a crash while a
/// check is running must neither refund its call nor resurrect an earlier pass.
async fn recorded<T>(
    path: Option<&Path>,
    dir: &Path,
    check: ToolCheck<'_>,
    run: impl Future<Output = (CheckResult, T)>,
    complete: impl FnOnce(&T) -> bool,
) -> (CheckResult, T) {
    let Some((path, mut log)) = path
        .filter(|_| reuse_enabled() && check.eligible())
        .and_then(|path| Some((path, RunLog::load(path)?)))
    else {
        return run.await;
    };
    // A previous server could have been stopped in the middle of a check.
    if let Some(interrupted) = log.pending.replace(check.name().to_owned()) {
        log.checks.retain(|r| r.result.name != interrupted);
    }
    if let Err(error) = log.save(path) {
        eprintln!("could not invalidate a checks tool record: {error:#}");
        let _ = std::fs::remove_file(path.with_extension("checks.json"));
        return run.await;
    }
    let extras = std::env::vars_os()
        .map(|(k, _)| k)
        // changed's own Git reads also inherit GIT_*: a difference must prevent reuse.
        .filter(|k| {
            !log.keys.contains(&env_key(k)) && !env_key(k).to_string_lossy().starts_with("GIT_")
        })
        .collect();
    crate::evidence::TOOL_EXTRAS
        .scope(extras, async {
            let before = check.snapshot(path, dir).await;
            let (result, other) = run.await;
            let at = chrono::Utc::now().timestamp();
            let after = check.snapshot(path, dir).await;
            log.pending = None;
            log.checks.push(ToolRun {
                at,
                complete: complete(&other),
                before,
                after,
                result: result.clone(),
            });
            if let Err(error) = log.save(path) {
                eprintln!("could not save checks tool record: {error:#}");
            }
            (result, other)
        })
        .await
}

/// Use Git only to enumerate paths, not to hash the index, apply clean filters or
/// decide from file dates which contents to trust. Unrepresentable or special files
/// (including submodules and links) mean we must run the check again.
fn hash_files(mut hash: Sha256, dir: &Path, files: &str) -> Result<String> {
    use std::io::Read;

    ensure!(
        !files.contains(char::REPLACEMENT_CHARACTER),
        "non-UTF-8 Git paths"
    );
    let mut buffer = vec![0; 64 * 1024];
    for entry in files.split_terminator('\0') {
        field(&mut hash, entry.as_bytes());
        let path = match entry.strip_prefix("? ") {
            Some(path) => path,
            None => entry.split_once('\t').context("invalid Git entry")?.1,
        };
        ensure!(
            !entry.starts_with("H 160000 ") && !entry.starts_with("H 120000 "),
            "submodule or symbolic link: {path}"
        );
        let path = dir.join(path);
        let meta = match path.symlink_metadata() {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && entry.starts_with("H ") => {
                hash.update([0]);
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        ensure!(meta.is_file(), "not a regular file: {}", path.display());
        hash.update([1, u8::from(meta.permissions().readonly())]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            hash.update(meta.permissions().mode().to_le_bytes());
        }
        let mut file = std::fs::File::open(&path)?;
        let mut contents = Sha256::new();
        loop {
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            contents.update(&buffer[..n]);
        }
        hash.update(contents.finalize());
    }
    Ok(data_encoding::HEXLOWER.encode(&hash.finalize()))
}

/// How many runs the task's file at `path` counts ([`TaskRuns`]): none before the first.
fn runs_in(path: &Path) -> u32 {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(0)
}

/// What the tool offers besides the step's checks (issue #1768), as a worker tells
/// `proofkin task-checks`: check `changed`, and tests the model names. Each runs outside the
/// model's sandbox with the folder owner's rights, so a worker offers them only to a task with
/// full access in its folder ([`Offers::full_access`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, clap::Args)]
pub struct Offers {
    /// Offer check changed, comparing the workspace with this commit, the one the task
    /// started from.
    #[arg(long, value_name = "COMMIT", requires_all = ["changed_repo", "changed_root"])]
    pub changed_from: Option<String>,
    /// With --changed-from: the folder's path in its checkout, when it isn't its root.
    #[arg(long, value_name = "PATH", requires = "changed_from")]
    pub changed_prefix: Option<PathBuf>,
    /// With --changed-from: the folder's repository.
    #[arg(long, value_name = "PATH", requires = "changed_from")]
    pub changed_repo: Option<PathBuf>,
    /// With --changed-from: the folder the checkouts for its checks go in.
    #[arg(long, value_name = "PATH", requires = "changed_from")]
    pub changed_root: Option<PathBuf>,
    /// With --changed-from: the task's work goes to a pull request whose CI runs the folder's
    /// tests, so check changed leaves a selection too large for this worker to it, as the
    /// runtime's does (#2790).
    #[arg(long, requires = "changed_from")]
    pub changed_ci: bool,
    /// Offer tests the model names.
    #[arg(long)]
    pub named_tests: bool,
    /// With --named-tests: the folder's test command, which Rust tests run with.
    #[arg(long, value_name = "COMMAND", requires = "named_tests")]
    pub test_command: Option<String>,
    /// Offer check `claims gate` (a CI fix of the claims, #2246): the claims gate on the claims
    /// files, against the tests CI ran that this file lists, without running any test.
    #[arg(long, value_name = "FILE")]
    pub claims_tests: Option<PathBuf>,
    /// The commit the task started from, which the check of its change's browser tests
    /// compares with, as the runtime's does.
    #[arg(long, value_name = "COMMIT")]
    pub step_base: Option<String>,
}

impl Offers {
    /// What a task with full access in a folder is offered: check `changed` where it knows the
    /// commit it started from, `start` (with the folder's path in its checkout), as the
    /// runtime runs it in the folder's repository `repo`, its checkouts for checks in `root`;
    /// and tests its model names, Rust ones with the folder's test command of `checks`
    /// ([`test_command`]).
    pub fn full_access(
        start: Option<(&str, &Path)>,
        repo: &Path,
        root: &Path,
        checks: &BTreeMap<String, String>,
    ) -> Self {
        let mut offers = Self {
            named_tests: true,
            test_command: test_command(checks).map(str::to_owned),
            ..Self::default()
        };
        if let Some((commit, prefix)) = start {
            offers.changed_from = Some(commit.to_owned());
            offers.changed_prefix =
                Some(prefix.to_path_buf()).filter(|prefix| !prefix.as_os_str().is_empty());
            offers.changed_repo = Some(repo.to_path_buf());
            offers.changed_root = Some(root.to_path_buf());
        }
        offers
    }

    /// Has its check changed leave a selection too large for this worker to the pull request's
    /// CI, as the runtime's does where the task's work goes to a pull request whose CI runs the
    /// folder's tests (#2790), by the test times this worker recorded
    /// ([`crate::changed_tests::choose`]). Only where it offers check changed.
    pub fn leave_to_ci(&mut self) {
        self.changed_ci = self.changed_from.is_some();
    }

    /// Where check `changed` compares the workspace from, if it is offered.
    fn start(&self) -> Option<Start<'_>> {
        Some(Start {
            commit: self.changed_from.as_deref()?,
            prefix: self.changed_prefix.as_deref().unwrap_or(Path::new("")),
            repo: self.changed_repo.as_deref()?,
            root: self.changed_root.as_deref()?,
            passed: None,
        })
    }

    /// Whether the tool runs tests named as `TARGET::NAME`, which needs a folder test command
    /// that runs `cargo test` ([`TestCommand::by_target`]).
    fn by_target(&self) -> bool {
        self.named_tests
            && self
                .test_command
                .as_deref()
                .and_then(TestCommand::parse)
                .is_some_and(|command| command.by_target())
    }

    /// The arguments of `proofkin task-checks` that say what it offers.
    fn args(&self) -> Vec<String> {
        let mut args = Vec::new();
        if let Some(commit) = &self.changed_from {
            args.extend([CHANGED_FROM_ARG.to_owned(), commit.clone()]);
        }
        for (arg, path) in [
            ("--changed-prefix", &self.changed_prefix),
            ("--changed-repo", &self.changed_repo),
            ("--changed-root", &self.changed_root),
        ] {
            if let Some(path) = path {
                args.extend([arg.to_owned(), path.display().to_string()]);
            }
        }
        if self.named_tests {
            args.push("--named-tests".to_owned());
        }
        if self.changed_ci {
            args.push("--changed-ci".to_owned());
        }
        if let Some(command) = &self.test_command {
            args.extend(["--test-command".to_owned(), command.clone()]);
        }
        if let Some(path) = &self.claims_tests {
            args.extend(["--claims-tests".to_owned(), path.display().to_string()]);
        }
        if let Some(commit) = &self.step_base {
            args.extend([STEP_BASE_ARG.to_owned(), commit.clone()]);
        }
        args
    }
}

/// What the claims gate a CI fix of the claims offers its model is judged against (#2246): the
/// tests CI ran, and what it leaves to CI, in a file of Proofkin's home, which the model's
/// sandbox can't write (`--claims-tests`). Dropping this, as the round ends, removes it.
pub(crate) struct ClaimsTests(PathBuf);

impl ClaimsTests {
    /// The file of `against`, for a round starting.
    pub(crate) fn new(against: &crate::pulls::claims::Against) -> Result<Self> {
        let home = std::path::absolute(crate::profile::data_root()?)
            .context("resolving Proofkin home for the task's checks")?;
        let dir = home.join("task-checks");
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let path = dir.join(format!("{}.claims.json", uuid::Uuid::new_v4()));
        std::fs::write(&path, serde_json::to_vec(against)?)
            .with_context(|| format!("writing {}", path.display()))?;
        Ok(Self(path))
    }

    /// Has the tool offer the claims gate, judged against this file.
    pub(crate) fn offer(&self, offers: &mut Offers) {
        offers.claims_tests = Some(self.0.clone());
    }

    /// What the file at `path` holds.
    fn read(path: &Path) -> Result<crate::pulls::claims::Against> {
        let text = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        serde_json::from_slice(&text).with_context(|| format!("reading {}", path.display()))
    }
}

impl Drop for ClaimsTests {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Whether `command` runs a folder's whole Rust test suite: `cargo test` or `cargo nextest run`
/// with options only (see [`TestCommand::parse`]).
pub(crate) fn runs_whole_suite(command: &str) -> bool {
    TestCommand::parse(command).is_some()
}

/// The folder's test command the tool runs the Rust tests a model names with: of its
/// `checks`, `test`, else the first by name, whose command runs `cargo test` or
/// `cargo nextest run` with options only, so that the tool's exact filter is the only one
/// ([`TestCommand::parse`]). None if it has none.
pub fn test_command(checks: &BTreeMap<String, String>) -> Option<&str> {
    checks
        .get("test")
        .into_iter()
        .chain(checks.values())
        .map(String::as_str)
        .find(|command| TestCommand::parse(command).is_some())
}

/// Whether a call naming `item` in the workspace `dir` would run it, with what `offers` offers:
/// the tool's own check of a test's name or path ([`named_test`]) accepts it, and a Rust
/// test's name only where the folder has a test command to run it with. What a prompt names
/// for the model to run, from CI's log say, passes this first.
pub fn runs_named(dir: &Path, offers: &Offers, item: &str) -> bool {
    offers.named_tests
        && match named_test(dir, item, &mut TestTargets::default()) {
            Ok(Named::Rust(_)) => offers
                .test_command
                .as_deref()
                .and_then(TestCommand::parse)
                .is_some(),
            Ok(_) => true,
            Err(_) => false,
        }
}

/// What a task's instructions say of the tool when it runs tests the model names (`offers`),
/// which it offers only where the model's shell runs in the sandbox (full access): that the
/// sandbox blocks loopback and other network access, and on Windows Git's sh.exe, and that the
/// tests that need them run through the tool, within its budget, by `TARGET::NAME` where the
/// folder's test command is cargo test, and again and again to check a flaky one (#1940). None
/// when it runs no tests.
pub fn sandbox_guidance(offers: &Offers) -> Option<String> {
    if !offers.named_tests {
        return None;
    }
    let changed = if offers.start().is_some() {
        format!(
            "check `{CHANGED}` (the tests your change adds or edits, on your work as it is now) \
             or "
        )
    } else {
        String::new()
    };
    let by_target = if offers.by_target() {
        " Name a test in an integration test target as TARGET::NAME (a test in \
         tests/TARGET.rs), or a unit test as lib::MODULE::NAME; the tool runs only a name its \
         target lists."
    } else {
        ""
    };
    Some(format!(
        "Your shell runs in a sandbox that blocks loopback and other network access, so tests \
         that need them fail there. Run those through the `{TOOL}` tool instead, outside the \
         sandbox: {changed}tests you name (at most {MAX_TESTS} a call). Each call is one of its \
         {MAX_RUNS} runs in this task. After your last edit, name all tests across targets in \
         one `{TOOL}` call, not one call per target. On Windows the sandbox also stops Git's \
         sh.exe, which a git clone, fetch or push over a local path starts, so tests that do \
         those fail in your shell too: run them through the tool.{by_target} To check a flaky \
         test, give it alone \
         with repeat N, and the tool runs it up to {MAX_REPEAT} times in a row in one call."
    ))
}

/// A folder's test command the tool can filter exactly (see [`test_command`]).
#[derive(Debug, Clone, PartialEq, Eq)]
struct TestCommand {
    words: Vec<String>,
    nextest: bool,
}

impl TestCommand {
    /// `command` as words, if it runs `cargo test` or `cargo nextest run` with options only:
    /// each starts with `-` (a value goes with its option, as `--features=x`), and none is `--`
    /// or has a character a shell would read, so it means what its words do. A filter or test
    /// harness arguments of its own would make the tool's filter no longer exact. Its words
    /// leave out `-q` (`--quiet`), with which the test harness prints a dot for each test
    /// instead of the line that says how it went.
    fn parse(command: &str) -> Option<Self> {
        let words: Vec<&str> = command.split_whitespace().collect();
        let (nextest, options) = match words.as_slice() {
            ["cargo", "test", options @ ..] => (false, options),
            ["cargo", "nextest", "run", options @ ..] => (true, options),
            _ => return None,
        };
        let plain = |word: &&str| {
            word.starts_with('-')
                && *word != "--"
                && word
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_=.,:/+@".contains(c))
        };
        options.iter().all(plain).then(|| Self {
            words: words
                .iter()
                .filter(|word| !matches!(**word, "-q" | "--quiet"))
                .map(|word| (*word).to_owned())
                .collect(),
            nextest,
        })
    }

    /// The command with `more` options, and `--no-fail-fast` so every test runs even after one
    /// fails, unless it has that already.
    fn with(&self, more: &[&str]) -> Vec<String> {
        let mut argv = self.words.clone();
        if !argv.iter().any(|word| word == "--no-fail-fast") {
            argv.push("--no-fail-fast".to_owned());
        }
        argv.extend(more.iter().map(|word| (*word).to_owned()));
        argv
    }

    /// The command that runs the tests `names`, each by its exact name.
    fn exact<'a>(&self, names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
        let mut argv = self.with(&["--", "--exact"]);
        argv.extend(names.into_iter().map(str::to_owned));
        argv
    }

    /// The command that runs integration test target `target` whole.
    fn target(&self, target: &str) -> Vec<String> {
        self.with(&["--test", target])
    }

    /// The command that runs each of the integration test targets `targets` whole.
    fn targets(&self, targets: &[String]) -> Vec<String> {
        let options: Vec<&str> = (targets.iter())
            .flat_map(|target| ["--test", target])
            .collect();
        self.with(&options)
    }

    /// Whether it runs tests named as `TARGET::NAME`: it lists a target's tests with the test
    /// harness's `--list`, which cargo nextest's runs don't take.
    fn by_target(&self) -> bool {
        !self.nextest
    }

    /// The command that runs the tests `names` of `target`, each by its exact name as the test
    /// harness prints it.
    fn in_target<'a>(
        &self,
        target: &Target,
        names: impl IntoIterator<Item = &'a str>,
    ) -> Vec<String> {
        let mut argv = self.with(&[]);
        argv.extend(target.arguments());
        argv.extend(["--".to_owned(), "--exact".to_owned()]);
        argv.extend(names.into_iter().map(str::to_owned));
        argv
    }

    /// The command that lists the tests of `target`, one `NAME: test` line each, running none.
    fn list(&self, target: &Target) -> Vec<String> {
        let mut argv = self.words.clone();
        argv.extend(target.arguments());
        argv.extend(["--".to_owned(), "--list".to_owned()]);
        argv
    }

    /// How each test a run of this command named in its `output` went.
    fn outcomes(&self, output: &str) -> BTreeMap<String, Outcome> {
        if self.nextest {
            nextest_outcomes(output)
        } else {
            crate::changed_tests::outcomes(output)
        }
    }
}

/// The tests nextest's `output` names with how each went, from its status lines
/// (`PASS [   0.004s] crate tests::name`): one that passed (or passed on a retry, or leaked
/// a process) passed, one that failed, crashed or timed out failed, and a skipped one was
/// ignored.
fn nextest_outcomes(output: &str) -> BTreeMap<String, Outcome> {
    let mut found = BTreeMap::new();
    for line in output.lines() {
        let Some((status, rest)) = line.trim().split_once(char::is_whitespace) else {
            continue;
        };
        let outcome = match status {
            "PASS" | "FLAKY" | "LEAK" => Outcome::Passed,
            "SKIP" => Outcome::Ignored,
            "FAIL" | "TIMEOUT" | "ABORT" | "LEAK-FAIL" => Outcome::Failed,
            _ if status.starts_with("SIG") && status.chars().all(|c| c.is_ascii_uppercase()) => {
                Outcome::Failed
            }
            _ => continue,
        };
        if rest.contains('[')
            && let Some(name) = rest.split_whitespace().last()
        {
            found.insert(name.to_owned(), outcome);
        }
    }
    found
}

/// A test a model names for the tool to run (see [`named_test`]).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Named {
    /// A Rust test, by its full name as the test harness prints it.
    Rust(String),
    /// An integration test file under tests/, which runs as its whole target, of this name.
    Target { path: String, target: String },
    /// An integration test file under tests/ that each of these targets may load, as only a
    /// `cfg` that can't be told decides it: it runs as the one whose list has its tests.
    MayLoad { path: String, targets: Vec<MayLoad> },
    /// A Node.js test file under tests/.
    Node(String),
    /// A Rust test named `TARGET::NAME`, as the claims name it ([`in_target`]): it runs only
    /// once its target's list of tests has it.
    InTarget {
        /// The test as the model named it.
        name: String,
        target: Target,
        /// Its name in its target, which its target's list may have with a `tests` module.
        test: String,
    },
}

impl Named {
    /// The test as the model named it.
    fn text(&self) -> &str {
        match self {
            Self::Rust(name) | Self::InTarget { name, .. } => name,
            Self::Target { path, .. } | Self::MayLoad { path, .. } | Self::Node(path) => path,
        }
    }

    /// Whether a run that passed and printed `output` ran a test of this file, where no list
    /// could tell before it: cargo nextest's runs give none.
    fn ran_in(&self, rust: Option<&TestCommand>, output: &str) -> bool {
        match (self, rust) {
            (Self::MayLoad { targets, .. }, Some(rust)) if !rust.by_target() => {
                let ran = rust.outcomes(output).into_keys().collect();
                (targets.iter()).any(|at| at.tests.is_empty() || at.has_file(&ran).is_some())
            }
            _ => true,
        }
    }
}

/// What a test a model named runs as, once its targets' lists told.
#[derive(Debug, Clone)]
enum Found {
    /// The test of this name in this target.
    Test(Target, String),
    /// These integration test targets, whole.
    Targets(Vec<String>),
}

/// Where Rust test `name` (a test's full name, see [`is_test_name`]) is, when it is named as the
/// claims name it, `TARGET::NAME`: `lib::` for the library's unit tests, `bin::` for the
/// binaries', and the name of an integration test target in the workspace `dir`
/// (tests/TARGET.rs, or tests/TARGET/main.rs) for its tests. Its target, and its name there.
/// None for a name of another form, which the test harness's exact filter takes as it is.
fn in_target(dir: &Path, name: &str) -> Option<(Target, String)> {
    let (first, rest) = name.split_once("::")?;
    let target = match first {
        "lib" => Target::Lib,
        "bin" => Target::Bins,
        // `first` has only letters, digits, `_` and `-`: no path goes out of tests/.
        _ if dir.join("tests").join(format!("{first}.rs")).is_file()
            || dir.join("tests").join(first).join("main.rs").is_file() =>
        {
            Target::Test(first.to_owned())
        }
        _ => return None,
    };
    Some((target, rest.to_owned()))
}

/// `target` in an answer.
fn target_words(target: &Target) -> String {
    match target {
        Target::Lib => "the library (lib)".to_owned(),
        Target::Bins => "the binaries (bin)".to_owned(),
        Target::Test(name) => format!("test target {name}"),
    }
}

/// The name in `listed` (the names a target's test harness lists) of the test `asked` names:
/// the same name, else the one name that is the same once each name leaves out its `tests`
/// modules, as the claims name unit tests (`shares::keeps_ci_checks` for
/// `shares::tests::keeps_ci_checks`). None if none or more than one is.
fn find_listed<'a>(listed: &'a BTreeSet<String>, asked: &str) -> Option<&'a str> {
    if let Some(name) = listed.get(asked) {
        return Some(name);
    }
    let plain = |name: &str| -> Vec<String> {
        name.split("::")
            .filter(|part| *part != "tests")
            .map(str::to_owned)
            .collect()
    };
    let asked = plain(asked);
    let mut found = listed.iter().filter(|name| plain(name) == asked);
    match (found.next(), found.next()) {
        (Some(name), None) => Some(name),
        _ => None,
    }
}

/// The tests a target's test harness lists in its `output` (`NAME: test` lines).
fn listed_names(output: &str) -> BTreeSet<String> {
    output
        .lines()
        .filter_map(|line| line.trim_end().strip_suffix(": test"))
        .filter(|name| is_test_name(name))
        .map(str::to_owned)
        .collect()
}

/// How a model names a test, for its answer when it names one otherwise.
const NAMING: &str = "Name a Rust test by its full name (letters, digits, `_`, `::` and `-`), \
                      or a test file by its path under tests/, with /, ending in .test.cjs, \
                      .test.mjs or .rs.";
/// Why the tool runs no Rust test a model names, where it doesn't.
const NO_TEST_COMMAND: &str = "the folder has no cargo test or cargo nextest run check with \
                               options only, which it could filter exactly";

/// What `item` names for the tool to run in the workspace `dir`, or why the tool refuses it,
/// before anything runs: a Rust test by its full name (letters, digits, `_`, `::` and `-`), or
/// a test file by its path under tests/ (with `/`): a Node.js test file (`.test.cjs`,
/// `.test.mjs`), or a file of an integration test target (`.rs`), which runs as its whole
/// target.
fn named_test(dir: &Path, item: &str, targets: &mut TestTargets) -> Result<Named, String> {
    if item.is_empty() {
        return Err("is empty".to_owned());
    }
    if item.chars().count() > MAX_NAME {
        return Err(format!("is longer than {MAX_NAME} characters"));
    }
    if is_test_name(item) {
        return Ok(Named::Rust(item.to_owned()));
    }
    if item.chars().any(char::is_whitespace) {
        return Err("has a space".to_owned());
    }
    if item.starts_with('-') {
        return Err("starts with -, as an option does".to_owned());
    }
    if item.contains('\\') {
        return Err("has a backslash: name a file by its path with /".to_owned());
    }
    let drive = item.as_bytes().get(1) == Some(&b':') && item.as_bytes()[0].is_ascii_alphabetic();
    if item.starts_with('/') || drive {
        return Err("is an absolute path".to_owned());
    }
    if let Some(c) = item
        .chars()
        .find(|c| !c.is_ascii_alphanumeric() && !"_-.:/".contains(*c))
    {
        return Err(format!(
            "has {c:?}, which neither a test's name nor a test file's path may have"
        ));
    }
    // Its `:` isn't one of a test name's `::`, and a path has none.
    if item.contains(':') {
        return Err("is neither a test's full name nor a test file's path".to_owned());
    }
    let parts: Vec<&str> = item.split('/').collect();
    if parts.contains(&"..") {
        return Err("has a `..` segment".to_owned());
    }
    if parts.len() < 2 || parts[0] != "tests" || parts.iter().any(|p| p.is_empty() || *p == ".") {
        return Err("isn't a path under tests/".to_owned());
    }
    // A target's name goes to Cargo alone, after --test.
    if parts.iter().any(|p| p.starts_with('-')) {
        return Err("has a part starting with -, as an option does".to_owned());
    }
    let named = if item.ends_with(".test.cjs") || item.ends_with(".test.mjs") {
        Named::Node(item.to_owned())
    } else if item.ends_with(".rs") {
        // A file beside a target's main.rs runs that target, even if nothing seems to load it.
        let beside_main = || match parts.as_slice() {
            ["tests", name, _, ..] if dir.join("tests").join(name).join("main.rs").is_file() => {
                Some((*name).to_owned())
            }
            _ => None,
        };
        let path = item.to_owned();
        let maybe = may_load(dir, item, targets);
        if maybe.is_empty() {
            let loaded = match target_of(dir, item, targets) {
                Some((Target::Test(target), ..)) => Some(target),
                _ => None,
            };
            let Some(target) = loaded.or_else(beside_main) else {
                let why = "is in no test target: a target's file is tests/NAME.rs, one in \
                           tests/NAME/ beside its main.rs, or one either loads by mod or include!";
                return Err(why.to_owned());
            };
            Named::Target { path, target }
        } else {
            Named::MayLoad {
                path,
                targets: maybe,
            }
        }
    } else {
        return Err("isn't a .test.cjs, .test.mjs or .rs file".to_owned());
    };
    // The file itself, in the workspace's tests/ folder, not through a link out of it.
    let path = dir.join(item);
    let is_file = std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file());
    let inside = match (path.canonicalize(), dir.canonicalize()) {
        (Ok(real), Ok(dir)) => real.starts_with(dir.join("tests")),
        _ => false,
    };
    if !is_file || !inside {
        return Err("isn't a file under tests/ in your workspace".to_owned());
    }
    Ok(named)
}

/// Whether `name` is a test's full name: parts joined by `::`, each of letters, digits, `_`
/// and `-`, none empty or starting with `-`, which a test harness would take for an option.
fn is_test_name(name: &str) -> bool {
    name.split("::").all(|part| {
        !part.is_empty()
            && !part.starts_with('-')
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    })
}

/// `item` as an answer shows it: quoted, its first 100 characters.
fn shown(item: &str) -> String {
    const SHOWN: usize = 100;
    match item.char_indices().nth(SHOWN) {
        Some((end, _)) => format!("{:?}…", &item[..end]),
        None => format!("{item:?}"),
    }
}

/// What a call asks the tool to run.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Asked {
    /// One of the step's checks, by name.
    Check(String),
    /// One browser spec, with check `e2e`.
    Spec(Spec),
    /// Check `changed`.
    Changed,
    /// Check `claims gate`, of a CI fix of the claims.
    ClaimsGate,
    /// The tests it names.
    Tests(Vec<Named>),
    /// One test it names, run `times` times in a row.
    Loop { test: Named, times: u64 },
}

impl Asked {
    /// What a call runs, as its answer names it.
    fn what(&self) -> String {
        match self {
            Self::Check(name) => format!("check {name}"),
            Self::Spec(spec) => format!("check {}", on_spec(spec)),
            Self::Changed => format!("check {CHANGED}"),
            Self::ClaimsGate => format!("check {CLAIMS_GATE}"),
            Self::Tests(_) => "the tests".to_owned(),
            Self::Loop { test, .. } => format!("the loop of `{}`", test.text()),
        }
    }
}

/// The server: the checks (name → command), where they run, what else it runs, and how many
/// runs were made.
pub struct Checks {
    dir: PathBuf,
    checks: BTreeMap<String, String>,
    /// In a step checked with `deps`: what the manifests were when it last ran.
    deps: Option<String>,
    /// What it runs besides the checks.
    offers: Offers,
    /// More environment variables for check `changed` and the tests a model names: none, but
    /// in tests, which give Cargo a target folder of their own.
    env: Vec<(String, String)>,
    runs: u32,
    /// Where the task's runs are counted with those of its earlier model runs ([`TaskRuns`]).
    runs_file: Option<PathBuf>,
    /// The number of its calls' last phase ([`Phases`]).
    last_phase: Arc<AtomicU64>,
    slots: Result<CheckSlots>,
    /// The longest a call's runs may take: [`RUN_TIMEOUT`], or less ([`Checks::with_run_timeout`]).
    timeout: Duration,
    /// The checks it was given but can't serve, each with why ([`Checks::leaving_out`]).
    left_out: Vec<String>,
}

impl Checks {
    pub fn new(dir: PathBuf, checks: BTreeMap<String, String>) -> Self {
        Self {
            dir,
            checks,
            deps: None,
            offers: Offers::default(),
            env: Vec::new(),
            runs: 0,
            runs_file: None,
            last_phase: Arc::default(),
            slots: CheckSlots::for_user(),
            timeout: RUN_TIMEOUT,
            left_out: Vec::new(),
        }
    }

    /// These checks, its description naming `left_out`, the checks it was given but can't
    /// serve, each with why ([`crate::shares::servable_checks`], #3052).
    pub fn leaving_out(mut self, left_out: Vec<String>) -> Self {
        self.left_out = left_out;
        self
    }

    /// These checks, each call's runs taking at most `limit`: never more than [`RUN_TIMEOUT`],
    /// the runtime's limit, so it can only shorten a call (`proofkin task-checks
    /// --run-timeout`).
    pub fn with_run_timeout(mut self, limit: Duration) -> Self {
        self.timeout = limit.min(RUN_TIMEOUT);
        self
    }

    /// These checks in a step checked with `deps` too, which last ran (or the task started)
    /// when the workspace's manifests were `manifests` ([`manifests`]): a check after one
    /// changes runs `deps` first, as the runtime does after the model.
    pub fn with_deps(mut self, manifests: String) -> Self {
        self.deps = Some(manifests);
        self
    }

    /// These checks, and what `offers` says it runs besides.
    pub fn with_offers(mut self, offers: Offers) -> Self {
        self.offers = offers;
        self
    }

    /// These checks, their runs counted in the task's file `path` ([`TaskRuns`]) with the runs
    /// of the task's earlier model runs.
    pub fn counting_in(mut self, path: PathBuf) -> Self {
        // A server that was killed in a call left its phase there.
        let _ = std::fs::remove_file(phase_file(&path));
        self.runs_file = Some(path);
        self
    }

    /// The reply to JSON-RPC message `message`, if it takes one (notifications don't).
    pub async fn handle(&mut self, message: &Value) -> Option<Value> {
        self.handle_with(message, &mut Builds::default()).await
    }

    async fn handle_with(&mut self, message: &Value, builds: &mut Builds) -> Option<Value> {
        let id = message.get("id")?.clone();
        let method = message["method"].as_str().unwrap_or_default();
        let result = match method {
            "initialize" => {
                let asked = message["params"]["protocolVersion"]
                    .as_str()
                    .unwrap_or_default();
                let version = VERSIONS
                    .iter()
                    .find(|v| **v == asked)
                    .unwrap_or(&VERSIONS[0]);
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": { "name": SERVER, "version": env!("CARGO_PKG_VERSION") },
                })
            }
            "ping" => json!({}),
            "tools/list" => self.tools(),
            "tools/call" => self.call(&message["params"], builds).await,
            _ => {
                return Some(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32601, "message": format!("Method not found: {method}") },
                }));
            }
        };
        Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
    }

    /// The checks it runs by name: the step's, `changed` where it is offered, and `claims gate`
    /// where it is.
    fn names(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self.checks.keys().map(String::as_str).collect();
        if self.offers.start().is_some() && !self.checks.contains_key(CHANGED) {
            names.push(CHANGED);
        }
        if self.offers.claims_tests.is_some() && !self.checks.contains_key(CLAIMS_GATE) {
            names.push(CLAIMS_GATE);
        }
        names.sort_unstable();
        names
    }

    /// Whether it runs one browser spec by name: in a step checked with an `e2e` check that can,
    /// and, as a test the model names, only for a task with full access.
    fn runs_spec(&self) -> bool {
        self.offers.named_tests && crate::e2e::takes_spec(&self.checks)
    }

    fn tools(&self) -> Value {
        let names = self.names();
        let deps = if self.deps.is_some() {
            " This step is checked with deps too: after you change a Cargo.toml, a run first runs deps (cargo metadata), which updates Cargo.lock, and says what changed in it; if deps fails, the check doesn't run."
        } else {
            ""
        };
        let mut description = if self.checks.is_empty() {
            "Runs checks and tests in your workspace, as the runtime runs the checks after you finish, and says whether they passed, with the end of their output.".to_owned()
        } else {
            format!(
                "Runs one of the checks this step is checked with ({}) in your workspace, as the runtime will after you finish, and says whether it passed, with the end of its output.",
                self.checks.keys().cloned().collect::<Vec<_>>().join(", ")
            )
        };
        if self.offers.start().is_some() {
            description += " Check changed runs the Rust tests your change adds or edits, and the unit tests of the source files it changes, on your workspace as it is now, as the runtime runs it after you. If it can't run some of them by name, it names each and says it ran a subset.";
            if self.offers.changed_ci {
                description += " Where it selects too many for this worker, it runs none and passes saying they are left to the pull request's CI, as the runtime's check does.";
            }
        }
        if self.offers.claims_tests.is_some() {
            description += &format!(
                " Check {CLAIMS_GATE} runs the claims gate on the claims files of your workspace as it is now, against the tests CI ran, without running any test, as the runtime runs it after you."
            );
        }
        if self.runs_spec() {
            description += &format!(
                " With name {0} and spec, a file's name in e2e/tests (page-scroll.spec.mjs), it runs that browser spec alone, outside your sandbox, and says whether tests failed or the setup did, each failed assertion, and where in your workspace the screenshots and traces are. It doesn't count as check {0}, which runs every spec of your change.",
                crate::e2e::CHECK
            );
        }
        let rust = self
            .offers
            .test_command
            .as_deref()
            .and_then(TestCommand::parse)
            .is_some();
        if self.offers.named_tests {
            let node =
                "Node.js test files under tests/ (.test.cjs, .test.mjs), each with node --test";
            let what = if rust {
                format!(
                    "Rust tests by their full names as the test harness prints them (shares::tests::keeps_ci_checks; a test in tests/NAME.rs by its name in that file), all in one run of the folder's test command (cargo test or cargo nextest run) with an exact filter; tests/NAME.rs files, each as its whole test target (a module or included file under tests/ runs the first target that has it); and {node}"
                )
            } else {
                node.to_owned()
            };
            description += &format!(
                " Instead of a check's name, give tests (at most {MAX_TESTS}) to run: {what}. It says how each test went. It runs outside your sandbox, which blocks loopback and other network access, and on Windows Git's sh.exe, which a git clone, fetch or push over a local path starts: run the tests that need them here."
            );
            description +=
                " After your last edit, name all tests in one call, not one call per target.";
            description += " For a plan review, check once: name the claims' tests and tests of files you changed. Skip tests earlier steps passed on files you didn't change; the runtime checks the final tree and CI runs the suite.";
            if rust {
                description += " Cargo builds the targets together. A call that arrives during this task's build waits for it and reuses matching targets.";
            }
            if self.offers.by_target() {
                description += " Name a Rust test in a target as TARGET::NAME, as the claims do: pull_reviews::NAME for a test in tests/pull_reviews.rs, lib::MODULE::NAME for a unit test (with or without its tests module), bin::NAME for a binary's. The tool lists that target's tests first, refuses a name it doesn't list, and runs the others in one run of the target each.";
            }
            description += &format!(
                " To check a flaky test, give it alone with repeat N (at most {MAX_REPEAT}): it runs N times in a row, stopping at the call's time limit, and the tool says how many runs it made, how many passed and failed, the slowest, and what the first failure printed."
            );
            if !rust {
                description += &format!(" It runs no Rust tests by name here: {NO_TEST_COMMAND}.");
            }
        }
        description += &format!(
            " It reports build and run time separately. Each call is one run: at most {MAX_RUNS} in this task, each up to {} per timed phase. The worker may reuse a passing check on the identical final tree, never named tests or claims.{deps} {}",
            crate::pulls::duration_words(self.timeout),
            crate::evidence::DOCS_ONLY_GUIDANCE,
        );
        if !self.left_out.is_empty() {
            description += &format!(" It can't run, and left out: {}.", self.left_out.join("; "));
        }
        let mut properties = serde_json::Map::new();
        if !names.is_empty() {
            properties.insert(
                "name".to_owned(),
                json!({ "type": "string", "enum": names, "description": "The check to run" }),
            );
        }
        if self.runs_spec() {
            properties.insert(
                "spec".to_owned(),
                json!({
                    "type": "string",
                    "pattern": r"^[A-Za-z0-9][A-Za-z0-9._-]*\.spec\.mjs$",
                    "maxLength": crate::e2e::MAX_SPEC_NAME,
                    "description": format!("With name {}: the one browser spec to run, by its file's name in e2e/tests", crate::e2e::CHECK),
                }),
            );
        }
        let mut schema = json!({ "type": "object", "additionalProperties": false });
        if self.offers.named_tests {
            properties.insert(
                "tests".to_owned(),
                json!({
                    "type": "array",
                    "items": { "type": "string", "maxLength": MAX_NAME },
                    "minItems": 1,
                    "maxItems": MAX_TESTS,
                    "description": "Instead of name: the tests to run, each a Rust test's full name (module::tests::name, or TARGET::NAME) or a test file under tests/ (tests/NAME.rs, tests/NAME.test.cjs, tests/NAME.test.mjs)",
                }),
            );
            properties.insert(
                "repeat".to_owned(),
                json!({
                    "type": "integer",
                    "minimum": 1,
                    "maximum": MAX_REPEAT,
                    "description": "With one test in tests: how many times to run it in a row",
                }),
            );
            if names.is_empty() {
                schema["required"] = json!(["tests"]);
            }
        } else {
            schema["required"] = json!(["name"]);
        }
        schema["properties"] = Value::Object(properties);
        json!({ "tools": [{
            "name": TOOL,
            "title": "Run one of the step's checks",
            "description": description,
            "inputSchema": schema,
            "annotations": { "readOnlyHint": false, "openWorldHint": false },
        }] })
    }

    /// What a call's `arguments` ask it to run, or why it refuses them, before anything runs.
    fn asked(&self, arguments: &Value) -> Result<Asked, String> {
        // Nothing a call gives besides what the tool takes reaches a command.
        if let Some(other) = arguments
            .as_object()
            .and_then(|given| given.keys().find(|key| !ARGUMENTS.contains(&key.as_str())))
        {
            return Err(format!(
                "refused, nothing ran: the tool takes no argument {}; give a check's name{}",
                shown(other),
                if self.offers.named_tests {
                    ", or tests to run (and repeat, with one test)"
                } else {
                    ""
                }
            ));
        }
        let (name, tests, repeat) = (
            &arguments["name"],
            &arguments["tests"],
            &arguments["repeat"],
        );
        if arguments.get("spec").is_some() {
            return self.spec_asked(arguments);
        }
        if !tests.is_null() {
            if !name.is_null() {
                return Err("refused, nothing ran: give a check's name or tests, not both".into());
            }
            if !self.offers.named_tests {
                return Err(format!(
                    "this tool runs only these checks: {}",
                    self.names().join(", ")
                ));
            }
            let named = self.tests_asked(tests)?;
            if repeat.is_null() {
                return Ok(Asked::Tests(named));
            }
            let Some(times) = repeat.as_u64().filter(|n| (1..=MAX_REPEAT).contains(n)) else {
                return Err(format!(
                    "refused, nothing ran: repeat is how many times to run the test in a row, a \
                     whole number from 1 to {MAX_REPEAT}"
                ));
            };
            let [test] = <[Named; 1]>::try_from(named).map_err(|named| {
                format!(
                    "refused, nothing ran: repeat runs one test again and again, and this call \
                     names {}",
                    named.len()
                )
            })?;
            return Ok(Asked::Loop { test, times });
        }
        if !repeat.is_null() {
            return Err(
                "refused, nothing ran: repeat goes with tests, naming the one test to run".into(),
            );
        }
        if name.is_null() && self.offers.named_tests {
            return Err("refused, nothing ran: give a check's name, or tests to run".into());
        }
        let name = name.as_str().unwrap_or_default();
        if self.checks.contains_key(name) {
            Ok(Asked::Check(name.to_owned()))
        } else if name == CHANGED && self.offers.start().is_some() {
            Ok(Asked::Changed)
        } else if name == CLAIMS_GATE && self.offers.claims_tests.is_some() {
            Ok(Asked::ClaimsGate)
        } else {
            Err(self.no_check(name))
        }
    }

    /// What it says of a check `name` it doesn't run.
    fn no_check(&self, name: &str) -> String {
        let mut why = format!(
            "there is no check {name:?}; this step's checks are: {}",
            self.names().join(", ")
        );
        if !self.left_out.is_empty() {
            why += &format!("; it left out {}", self.left_out.join("; "));
        }
        why
    }

    /// The browser spec a call's `arguments` name, with check `e2e` and nothing else, or why it
    /// runs none, before anything runs.
    fn spec_asked(&self, arguments: &Value) -> Result<Asked, String> {
        let check = crate::e2e::CHECK;
        let refused = |why: String| Err(format!("refused, nothing ran: {why}"));
        let alone = arguments["tests"].is_null() && arguments["repeat"].is_null();
        if !alone || arguments["name"] != check {
            return refused(format!(
                "spec goes with name {check:?} alone, without tests or repeat"
            ));
        }
        if !self.checks.contains_key(check) {
            return Err(self.no_check(check));
        }
        if !self.offers.named_tests {
            return refused(format!(
                "only a task with full access names a spec; run check {check} without spec"
            ));
        }
        if !self.runs_spec() {
            return refused(format!(
                "this folder's check {check} can't run one spec alone; run it without spec"
            ));
        }
        let Some(name) = arguments["spec"].as_str() else {
            return refused("spec is one file's name, as text".to_owned());
        };
        match Spec::find(&self.dir, name) {
            Ok(spec) => Ok(Asked::Spec(spec)),
            Err(why) => refused(format!("{} {why}", shown(name))),
        }
    }

    /// The tests `tests` names, each once: one to [`MAX_TESTS`] of them, each a Rust test's
    /// full name or a test file under tests/ (see [`named_test`]), a Rust one only where the
    /// folder has a test command for it. Why not otherwise, before anything runs.
    fn tests_asked(&self, tests: &Value) -> Result<Vec<Named>, String> {
        let refused = |why: String| format!("refused, nothing ran: {why}");
        let Some(items) = tests.as_array() else {
            return Err(refused("tests must be a list of tests".to_owned()));
        };
        if items.is_empty() {
            return Err(refused("name at least one test".to_owned()));
        }
        if items.len() > MAX_TESTS {
            return Err(refused(format!(
                "a call may name at most {MAX_TESTS} tests, and this one names {}",
                items.len()
            )));
        }
        let rust = self
            .offers
            .test_command
            .as_deref()
            .and_then(TestCommand::parse);
        let by_target = rust.as_ref().is_some_and(TestCommand::by_target);
        let mut named = Vec::new();
        let mut targets = TestTargets::default();
        for item in items {
            let Some(item) = item.as_str() else {
                return Err(refused(format!(
                    "each test must be a name or a path, as text. {NAMING}"
                )));
            };
            let mut test = named_test(&self.dir, item, &mut targets)
                .map_err(|why| refused(format!("{} {why}. {NAMING}", shown(item))))?;
            if rust.is_none() && !matches!(test, Named::Node(_)) {
                return Err(refused(format!(
                    "{} is a Rust test, and the tool runs none here: {NO_TEST_COMMAND}.",
                    shown(item)
                )));
            }
            if let Named::Rust(name) = &test
                && by_target
                && let Some((target, in_it)) = in_target(&self.dir, name)
            {
                test = Named::InTarget {
                    name: name.clone(),
                    target,
                    test: in_it,
                };
            }
            if !named.contains(&test) {
                named.push(test);
            }
        }
        Ok(named)
    }

    async fn call(&mut self, params: &Value, builds: &mut Builds) -> Value {
        let said = |text: String, error: bool| json!({ "content": [{ "type": "text", "text": text }], "isError": error });
        if params["name"].as_str() != Some(TOOL) {
            return said(format!("there is no tool {}", params["name"]), true);
        }
        let asked = match self.asked(&params["arguments"]) {
            Ok(asked) => asked,
            Err(why) => return said(why, true),
        };
        // The task's earlier model runs (its attempts) count too: the budget is the task's.
        if let Some(path) = &self.runs_file {
            self.runs = self.runs.max(runs_in(path));
        }
        if self.runs >= MAX_RUNS {
            return said(
                format!(
                    "you ran checks {MAX_RUNS} times already, the most a task may: finish your work, and the runtime runs them after you"
                ),
                true,
            );
        }
        let rust = self
            .offers
            .test_command
            .as_deref()
            .and_then(TestCommand::parse);
        // In a step checked with deps, Cargo.lock is updated first after a manifest changed, as
        // the runtime does after the model: the folder's checks may use it as it is (--locked).
        let deps = match &self.deps {
            Some(last) => match crate::cargo_deps::manifests_digest(&self.dir).await {
                Ok(now) if now == *last => None,
                Ok(now) => Some(("a Cargo.toml changed".to_owned(), Some(now))),
                Err(error) => Some((
                    format!("it couldn't tell whether a Cargo.toml changed ({error:#})"),
                    None,
                )),
            },
            None => None,
        };
        // A call is one run, deps and all, counted as it starts, so a call cancelled later
        // still counts, for the task's next model runs too.
        let timeout = self.timeout;
        let mut started = false;
        let runs_file = self.runs_file.as_deref();
        let mut phases = Phases::new(runs_file, self.last_phase.clone());
        let mut count = |state: CheckProgress| {
            phases.note(&state);
            if matches!(state, CheckProgress::Starting) && !std::mem::replace(&mut started, true) {
                self.runs += 1;
                if let Some(path) = runs_file
                    && let Err(error) = std::fs::write(path, self.runs.to_string())
                {
                    eprintln!("could not count the run in {}: {error}", path.display());
                }
            }
        };
        let mut first = String::new();
        if let Some((why, now)) = deps {
            let (r, waited) = crate::evidence::refresh_cargo_lock_in(
                self.slots.as_ref(),
                &self.dir,
                None,
                timeout,
                &mut count,
            )
            .await;
            let mut timing = Builds::default();
            timing.record_run(&r.output, r.millis, waited);
            let how = how_it_went(DEPS, &r, &timing);
            if !r.passed {
                return said(
                    format!(
                        "{how}; it ran first, as {why}, and {} didn't run; {} of {MAX_RUNS} runs left\n\n{}",
                        asked.what(),
                        MAX_RUNS - self.runs,
                        output_of(&r)
                    ),
                    true,
                );
            }
            if now.is_some() {
                self.deps = now;
            }
            first = format!("{}\n{how}; it ran first, as {why}\n\n", output_of(&r));
        }
        let began = std::time::Instant::now();
        let (r, waited) = match &asked {
            // The tests a model names: how each went, then what the runs that failed printed.
            Asked::Tests(named) => {
                let ran = run_named(
                    self.slots.as_ref(),
                    &self.dir,
                    &self.env,
                    rust.as_ref(),
                    named,
                    timeout,
                    builds,
                    &mut count,
                )
                .await;
                return said(
                    format!(
                        "{first}{}; {} of {MAX_RUNS} runs left\n{}",
                        ran.head(builds),
                        MAX_RUNS - self.runs,
                        ran.body()
                    ),
                    !ran.passed,
                );
            }
            // One test again and again: how many runs passed and failed, and the first failure.
            Asked::Loop { test, times } => {
                let ran = run_loop(
                    self.slots.as_ref(),
                    &self.dir,
                    &self.env,
                    rust.as_ref(),
                    test,
                    *times,
                    timeout,
                    builds,
                    &mut count,
                )
                .await;
                return said(
                    format!(
                        "{first}{}; {} of {MAX_RUNS} runs left\n{}",
                        ran.head(builds),
                        MAX_RUNS - self.runs,
                        ran.body()
                    ),
                    !ran.passed(),
                );
            }
            // Never recorded as check e2e's run: it may leave out specs of the change.
            Asked::Spec(spec) => {
                let ran = crate::e2e::run_spec(
                    self.slots.as_ref(),
                    spec,
                    &self.checks[crate::e2e::CHECK],
                    &self.dir,
                    timeout,
                    self.offers.step_base.as_deref(),
                    &mut count,
                )
                .await;
                builds.record_check(&self.dir, began, &ran.result, ran.waited);
                return said(
                    format!(
                        "{first}{}; {} of {MAX_RUNS} runs left\n\n{}",
                        how_it_went(&on_spec(spec), &ran.result, builds),
                        MAX_RUNS - self.runs,
                        ran.answer()
                    ),
                    !ran.result.passed,
                );
            }
            // As the runtime runs it after the model, from the commit the task started from, and
            // leaving to CI what it does: a pass on fewer tests than it selected says so (#2790).
            Asked::Changed => {
                let ci = self.offers.changed_ci;
                let run = crate::changed_tests::run_reporting(
                    self.slots.as_ref(),
                    &self.dir,
                    self.offers.start(),
                    ci,
                    timeout,
                    &self.env,
                    builds,
                    &mut count,
                );
                let start = self.offers.start().expect("changed was offered");
                let (r, skipped) = recorded(
                    runs_file.filter(|_| self.env.is_empty() && timeout == RUN_TIMEOUT),
                    &self.dir,
                    ToolCheck::Changed(&start, ci),
                    run,
                    |skipped| skipped.all_passed,
                )
                .await;
                if let Some((subset, not_run)) = subset_of(&skipped) {
                    return said(
                        format!(
                            "{first}{}, but ran a subset: {subset}; {} of {MAX_RUNS} runs left\n\n{}\n\n{not_run}",
                            how_it_went(&r.name, &r, builds),
                            MAX_RUNS - self.runs,
                            output_of(&r)
                        ),
                        !r.passed,
                    );
                }
                (r, None)
            }
            // As the runtime runs it after the model: no test runs, so it takes no check slot.
            Asked::ClaimsGate => {
                count(CheckProgress::Starting);
                let path = self.offers.claims_tests.as_deref().unwrap_or(Path::new(""));
                let r = match ClaimsTests::read(path) {
                    Ok(against) => {
                        let start = self.offers.changed_from.as_deref();
                        crate::pulls::claims::check(&self.dir, &against, start).await
                    }
                    Err(error) => CheckResult {
                        name: CLAIMS_GATE.to_owned(),
                        command: format!("built-in {CLAIMS_GATE}"),
                        exit_code: Some(1),
                        passed: false,
                        fails_without_change: false,
                        timed_out_to_ci: false,
                        toolchain: None,
                        millis: 0,
                        output: format!("couldn't read the tests CI ran: {error:#}"),
                        cost: None,
                    },
                };
                (r, None)
            }
            // A perf check's metrics and what missed come back in its output (none of it kept).
            Asked::Check(name) if name == crate::perf::CHECK => {
                let (r, _) = crate::perf::run(
                    self.slots.as_ref(),
                    name,
                    &self.checks[name],
                    &self.dir,
                    timeout,
                    None,
                    None,
                    &mut count,
                )
                .await;
                (r, None)
            }
            Asked::Check(name) => {
                let command = &self.checks[name];
                let start = self.offers.step_base.as_deref();
                let options = crate::evidence::CheckOptions {
                    env: crate::e2e::step_environment(command, start),
                    ..Default::default()
                };
                let run = crate::evidence::run_check_options(
                    self.slots.as_ref(),
                    name,
                    command,
                    &self.dir,
                    timeout,
                    &options,
                    &mut count,
                );
                recorded(
                    runs_file.filter(|_| timeout == RUN_TIMEOUT),
                    &self.dir,
                    ToolCheck::Command(name, command, start),
                    run,
                    |_| true,
                )
                .await
            }
        };
        if !matches!(asked, Asked::Changed) {
            builds.record_check(&self.dir, began, &r, waited);
        }
        said(
            format!(
                "{first}{}; {} of {MAX_RUNS} runs left\n\n{}",
                how_it_went(&r.name, &r, builds),
                MAX_RUNS - self.runs,
                output_of(&r)
            ),
            !r.passed,
        )
    }
}

/// What a run of `spec` alone goes by.
fn on_spec(spec: &Spec) -> String {
    format!("{} on {}", crate::e2e::CHECK, spec.name())
}

/// The time a call spent building and running, with waits outside those times.
fn times(builds: &Builds) -> String {
    let mut text = format!(
        "built in {}; ran in {}",
        crate::check_history::span(builds.build_ms),
        crate::check_history::span(builds.run_ms)
    );
    if let Some((wait, _)) = &builds.waited {
        text += &format!("; waited {:.1} s for this task's build", wait.as_secs_f64());
        if builds.reused {
            text += " and reused its result";
        }
    }
    if let Some(wait) = builds.slot_wait {
        text += &format!(
            "; waited {:.1} s for a check slot on this machine",
            wait.as_secs_f64()
        );
    }
    text
}

/// How the tests a call named went: what it says of each, in the order they were named, and
/// what the runs that failed printed.
#[derive(Default)]
struct NamedRun {
    said: Vec<(String, String)>,
    passed: bool,
    /// A test it names as `TARGET::NAME` isn't in its target's list, so none ran.
    refused: bool,
    runs: usize,
    failed_runs: Vec<String>,
}

impl NamedRun {
    /// Whether every test passed, in how many runs and how long, and how long they waited for
    /// check slots.
    fn head(&self, builds: &Builds) -> String {
        let runs = match self.runs {
            1 => "1 run".to_owned(),
            n => format!("{n} runs"),
        };
        let how = if self.passed {
            "passed"
        } else if self.refused {
            "refused, none ran"
        } else {
            "failed"
        };
        format!("{TESTS} {how} ({runs}, {})", times(builds))
    }

    /// How each test went, then the end of what each failed run printed.
    fn body(&self) -> String {
        let mut text: String = self
            .said
            .iter()
            .map(|(test, how)| format!("- `{test}`: {how}\n"))
            .collect();
        if !self.failed_runs.is_empty() {
            text += "\n";
            text += &crate::evidence::tail(&self.failed_runs.join("\n\n"), RUNS_KEPT);
        }
        text
    }
}

/// Runs `argv` in the workspace `dir` with the environment variables `env`, in a slot of
/// `slots`, until `deadline` (for a second at least), its progress going to `progress`: how it
/// went, all it printed in order, and how long it waited for a check slot. No shell reads its
/// words: each is an argument.
async fn run_argv(
    slots: Result<&CheckSlots, &anyhow::Error>,
    dir: &Path,
    env: &[(String, String)],
    argv: &[String],
    deadline: std::time::Instant,
    progress: &mut impl FnMut(CheckProgress),
) -> (CheckResult, String, Option<Duration>) {
    let command = argv.join(" ");
    // All of its output as it came, in order: the end alone, which a check keeps, may
    // have lost how a test went to what Cargo printed after it.
    let (live, mut chunks) = tokio::sync::mpsc::unbounded_channel();
    let options = CheckOptions {
        env: env.to_vec(),
        live: Some(live),
        program: Some(argv.to_vec()),
        ..CheckOptions::default()
    };
    let left = deadline.saturating_duration_since(std::time::Instant::now());
    let (result, waited) = crate::evidence::run_check_options(
        slots,
        TESTS,
        &command,
        dir,
        left.max(Duration::from_secs(1)),
        &options,
        &mut *progress,
    )
    .await;
    let mut output = String::new();
    while let Ok(chunk) = chunks.try_recv() {
        output += &chunk;
    }
    if output.is_empty() {
        output.clone_from(&result.output);
    }
    (result, output, waited)
}

/// The tests of `target` its test harness lists, with the folder's test command `rust`, in
/// `dir` with `env`, until `deadline`, the listing counted in `ran`; or why it couldn't list
/// them, what it printed then going in `ran` too.
#[allow(clippy::too_many_arguments)]
async fn list_tests(
    slots: Result<&CheckSlots, &anyhow::Error>,
    dir: &Path,
    env: &[(String, String)],
    rust: &TestCommand,
    target: &Target,
    deadline: std::time::Instant,
    progress: &mut impl FnMut(CheckProgress),
    ran: &mut NamedRun,
    builds: &mut Builds,
) -> Result<BTreeSet<String>, String> {
    let argv = rust.list(target);
    let (result, output, waited) = run_argv(slots, dir, env, &argv, deadline, progress).await;
    ran.runs += 1;
    builds.record_run(&output, result.millis, waited);
    if result.passed {
        return Ok(listed_names(&output));
    }
    ran.failed_runs
        .push(format!("$ {}\n{}", argv.join(" "), why_it_failed(&output)));
    Err(match result.exit_code {
        Some(_) => format!("listing the tests of {} failed", target_words(target)),
        None => format!(
            "listing the tests of {} didn't finish: {}",
            target_words(target),
            crate::runs::one_line(&result.output)
        ),
    })
}

/// The integration test targets to run for a file that each of `maybe` may load
/// ([`Named::MayLoad`]), by the tests their harnesses list, in `lists` or listed now: the first
/// that has a test only this file can give it, or else each that has one of a name this file
/// shares with another. All of them where no list can tell: the file has no test function of its
/// own, or the folder's test command lists none. Or why none runs, and whether that refuses it.
#[allow(clippy::too_many_arguments)]
async fn holding(
    slots: Result<&CheckSlots, &anyhow::Error>,
    dir: &Path,
    env: &[(String, String)],
    rust: &TestCommand,
    maybe: &[MayLoad],
    lists: &mut BTreeMap<Target, Result<BTreeSet<String>, String>>,
    deadline: std::time::Instant,
    progress: &mut impl FnMut(CheckProgress),
    ran: &mut NamedRun,
    builds: &mut Builds,
) -> Result<Vec<String>, (String, bool)> {
    let all = || maybe.iter().map(|at| at.target.clone());
    if !rust.by_target() || maybe.iter().all(|at| at.tests.is_empty()) {
        return Ok(all().collect());
    }
    let (mut shared, mut failed) = (Vec::new(), None);
    for at in maybe {
        let target = Target::Test(at.target.clone());
        if !lists.contains_key(&target) {
            let listed = list_tests(
                slots, dir, env, rust, &target, deadline, progress, ran, builds,
            )
            .await;
            lists.insert(target.clone(), listed);
        }
        match &lists[&target] {
            Ok(list) => match at.has_file(list) {
                Some(true) => return Ok(vec![at.target.clone()]),
                Some(false) => shared.push(at.target.clone()),
                None => {}
            },
            Err(error) => {
                failed.get_or_insert_with(|| format!("didn't run: {error}"));
            }
        }
    }
    if let Some(error) = failed {
        return Err((error, false));
    }
    if shared.is_empty() {
        let why = format!(
            "refused: no test target that may load it lists its tests ({})",
            all().collect::<Vec<_>>().join(", ")
        );
        return Err((why, true));
    }
    Ok(shared)
}

/// What each test of `named` whose targets' lists tell runs as, by its place in `named` (None for
/// the others): for a file that only some targets may load, those [`holding`] gives, and for one
/// named as `TARGET::NAME` ([`Named::InTarget`]) the target and the name its harness lists: each
/// target's tests are listed first ([`list_tests`]), the listings counted in `ran`, and a name
/// runs only if its target lists it ([`find_listed`]). A name a test target doesn't list may be
/// a unit test's full name as the test harness prints it (`ui::tests::name` beside a
/// tests/ui.rs), which runs if the library lists it, before the test target's name that is the
/// same once its `tests` modules are left out. Otherwise none of `named` runs, and this says
/// why, for each test: its listing failed, or it is refused, as its target doesn't list it.
#[allow(clippy::too_many_arguments)]
async fn resolve_in_targets(
    slots: Result<&CheckSlots, &anyhow::Error>,
    dir: &Path,
    env: &[(String, String)],
    rust: Option<&TestCommand>,
    named: &[Named],
    deadline: std::time::Instant,
    progress: &mut impl FnMut(CheckProgress),
    ran: &mut NamedRun,
    builds: &mut Builds,
) -> Result<Vec<Option<Found>>, Vec<String>> {
    // Listing the first target with Cargo would otherwise build it alone. An unqualified
    // name needs the default set, not just the other tests' explicitly named targets.
    if let Some(rust) = rust
        && named.iter().any(|test| !matches!(test, Named::Node(_)))
    {
        let mut targets = BTreeSet::new();
        let mut listed_alone = false;
        for test in named {
            match test {
                Named::Rust(_) => {
                    targets.clear();
                    listed_alone = false;
                    break;
                }
                // One that doesn't build may not be the one that has the file.
                Named::MayLoad { .. } => listed_alone = true,
                Named::InTarget { target, .. } => {
                    targets.insert(target.clone());
                }
                Named::Target { target, .. } => {
                    targets.insert(Target::Test(target.clone()));
                }
                Named::Node(_) => {}
            }
        }
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        // No target here would build them all.
        let result = if targets.is_empty() && listed_alone {
            None
        } else {
            let targets: Vec<_> = targets.into_iter().collect();
            let words = &rust.words;
            let built = builds.build(slots, TESTS, dir, env, words, &targets, left, progress);
            Some(built.await)
        };
        if let Some(result) = result.filter(|result| !result.passed) {
            ran.failed_runs.push(format!(
                "$ {}\n{}",
                result.command,
                why_it_failed(&result.output)
            ));
            let why = result
                .stop_reason()
                .unwrap_or_else(|| "build failed".to_owned());
            return Err(vec![format!("didn't run: {why}"); named.len()]);
        }
    }
    let mut lists: BTreeMap<Target, Result<BTreeSet<String>, String>> = BTreeMap::new();
    let mut found = vec![None; named.len()];
    let mut why: Vec<Option<String>> = vec![None; named.len()];
    for (i, test) in named.iter().enumerate() {
        // Once one can't run, none does: no more targets are listed.
        if why.iter().any(Option::is_some) {
            break;
        }
        if !matches!(test, Named::InTarget { .. } | Named::MayLoad { .. }) {
            continue;
        }
        let Some(rust) = rust else {
            why[i] = Some(format!("didn't run: {NO_TEST_COMMAND}"));
            continue;
        };
        if let Named::MayLoad { targets, .. } = test {
            match holding(
                slots, dir, env, rust, targets, &mut lists, deadline, progress, ran, builds,
            )
            .await
            {
                Ok(targets) => found[i] = Some(Found::Targets(targets)),
                Err((error, refused)) => {
                    why[i] = Some(error);
                    ran.refused |= refused;
                }
            }
            continue;
        }
        let Named::InTarget { name, target, test } = test else {
            continue;
        };
        // Where to look, for which name, and whether it may leave out `tests` modules
        // ([`find_listed`]). A unit test's full name the library lists goes before a test
        // target's name that matches only without them: `ui::tests::name` is the library's.
        let in_test_target = matches!(target, Target::Test(_));
        let mut tried = vec![(target.clone(), test.as_str(), !in_test_target)];
        if in_test_target {
            if dir.join("src").join("lib.rs").is_file() {
                tried.push((Target::Lib, name.as_str(), false));
            }
            tried.push((target.clone(), test.as_str(), true));
        }
        let mut result = None;
        for (in_target, asked, loose) in &tried {
            if !lists.contains_key(in_target) {
                let listed = list_tests(
                    slots, dir, env, rust, in_target, deadline, progress, ran, builds,
                )
                .await;
                lists.insert(in_target.clone(), listed);
            }
            match &lists[in_target] {
                Ok(list) => {
                    let listed = if *loose {
                        find_listed(list, asked)
                    } else {
                        list.get(*asked).map(String::as_str)
                    };
                    if let Some(listed) = listed {
                        result = Some(Ok(Found::Test(in_target.clone(), listed.to_owned())));
                        break;
                    }
                }
                Err(error) if in_target == target => {
                    result = Some(Err(format!("didn't run: {error}")));
                    break;
                }
                Err(_) => {}
            }
        }
        match result {
            Some(Ok(at)) => found[i] = Some(at),
            Some(Err(error)) => why[i] = Some(error),
            None => {
                let count = lists
                    .get(target)
                    .and_then(|list| list.as_ref().ok())
                    .map_or(0, BTreeSet::len);
                why[i] = Some(format!(
                    "refused: {} lists no test of this name (it lists {count})",
                    target_words(target)
                ));
                ran.refused = true;
            }
        }
    }
    if why.iter().all(Option::is_none) {
        return Ok(found);
    }
    Err(why
        .into_iter()
        .map(|why| {
            why.unwrap_or_else(|| {
                "didn't run: the call names a test that can't run, so none did".to_owned()
            })
        })
        .collect())
}

/// Runs the tests `named` in the workspace `dir`, with the environment variables `env`, each
/// run in a slot of `slots` and all of them in at most `timeout`, their progress going to
/// `progress`: the Rust tests by name in one run of the folder's test command `rust`, each
/// by its exact name, those named as `TARGET::NAME` once their targets list them, in one run of
/// each target, each integration test file as its target with that command (the one that turns
/// out to have it, where a `cfg` decides that), and each Node.js test file with `node --test`. No shell reads a name: each is an argument.
#[allow(clippy::too_many_arguments)]
async fn run_named(
    slots: Result<&CheckSlots, &anyhow::Error>,
    dir: &Path,
    env: &[(String, String)],
    rust: Option<&TestCommand>,
    named: &[Named],
    timeout: Duration,
    builds: &mut Builds,
    progress: &mut impl FnMut(CheckProgress),
) -> NamedRun {
    let deadline = std::time::Instant::now() + timeout;
    let mut ran = NamedRun::default();
    let resolved = match resolve_in_targets(
        slots, dir, env, rust, named, deadline, progress, &mut ran, builds,
    )
    .await
    {
        Ok(resolved) => resolved,
        Err(said) => {
            ran.said = named
                .iter()
                .map(|test| test.text().to_owned())
                .zip(said)
                .collect();
            return ran;
        }
    };
    // Each run: what it runs, and the tests it runs, by their place in `named`, each with the
    // name its output says how it went by (none: the run's own result says).
    type Tests = Vec<(usize, Option<String>)>;
    let mut runs: Vec<(Vec<String>, Tests)> = Vec::new();
    let by_name: Vec<usize> = (0..named.len())
        .filter(|&i| matches!(named[i], Named::Rust(_)))
        .collect();
    if let Some(rust) = rust
        && !by_name.is_empty()
    {
        let argv = rust.exact(by_name.iter().map(|&i| named[i].text()));
        let tests = by_name
            .iter()
            .map(|&i| (i, Some(named[i].text().to_owned())))
            .collect();
        runs.push((argv, tests));
    }
    let mut in_targets: BTreeMap<&Target, Vec<(usize, &str)>> = BTreeMap::new();
    for (i, at) in resolved.iter().enumerate() {
        if let Some(Found::Test(target, name)) = at {
            in_targets.entry(target).or_default().push((i, name));
        }
    }
    if let Some(rust) = rust {
        for (target, tests) in &in_targets {
            let argv = rust.in_target(target, tests.iter().map(|(_, name)| *name));
            let tests = tests
                .iter()
                .map(|(i, name)| (*i, Some((*name).to_owned())))
                .collect();
            runs.push((argv, tests));
        }
    }
    for (i, test) in named.iter().enumerate() {
        let argv = match (test, &resolved[i], rust) {
            (Named::Target { target, .. }, _, Some(rust)) => Some(rust.target(target)),
            (_, Some(Found::Targets(targets)), Some(rust)) => Some(rust.targets(targets)),
            _ => None,
        };
        match (test, argv) {
            (_, Some(argv)) => {
                if let Some((_, tests)) = runs.iter_mut().find(|(args, _)| *args == argv) {
                    tests.push((i, None));
                } else {
                    runs.push((argv, vec![(i, None)]));
                }
            }
            (Named::Node(path), _) => {
                let argv = ["node", "--test", path].map(str::to_owned).to_vec();
                runs.push((argv, vec![(i, None)]));
            }
            _ => {}
        }
    }
    let mut said = vec![String::from("didn't run"); named.len()];
    let mut stopped: Option<String> = None;
    for (argv, tests) in &runs {
        if let Some(why) = &stopped {
            for (i, _) in tests {
                said[*i] = format!("didn't run: {why}");
            }
            continue;
        }
        let (result, output, waited) = run_argv(slots, dir, env, argv, deadline, progress).await;
        ran.runs += 1;
        builds.record_run(&output, result.millis, waited);
        let outcomes = match rust {
            Some(rust) if tests.iter().any(|(_, key)| key.is_some()) => rust.outcomes(&output),
            _ => BTreeMap::new(),
        };
        for (i, key) in tests {
            said[*i] = match (
                result.exit_code,
                key.as_deref().map(|key| outcomes.get(key)),
            ) {
                (None, _) => format!("no result: {}", crate::runs::one_line(&result.output)),
                (_, None) if result.passed && !named[*i].ran_in(rust, &output) => {
                    "not found: no test target that may load it ran its tests".to_owned()
                }
                (_, None) => if result.passed { "passed" } else { "failed" }.to_owned(),
                (_, Some(Some(Outcome::Passed))) => "passed".to_owned(),
                (_, Some(Some(Outcome::Failed))) => "failed".to_owned(),
                (_, Some(Some(Outcome::Ignored))) => "ignored, so not run".to_owned(),
                (_, Some(None)) if result.passed || !outcomes.is_empty() => {
                    "not found: no test has this name".to_owned()
                }
                (_, Some(None)) => "didn't run: its run failed before it ran tests".to_owned(),
            };
        }
        if !result.passed {
            ran.failed_runs
                .push(format!("$ {}\n{}", argv.join(" "), why_it_failed(&output)));
        }
        stopped = result.stop_reason();
    }
    ran.passed = said.iter().all(|how| how == "passed");
    ran.said = named
        .iter()
        .map(|test| test.text().to_owned())
        .zip(said)
        .collect();
    ran
}

/// How a call that runs one test again and again went ([`run_loop`]).
struct LoopRun {
    /// The test as the model named it.
    test: String,
    /// How many runs the call asked for.
    asked: u64,
    /// The runs that ran the test, and of them those that passed and those that failed.
    made: u64,
    passes: u64,
    failures: u64,
    /// The slowest run that ran the test: how long it took, in milliseconds, and which it was.
    slowest: Option<(u64, u64)>,
    /// Why it stopped before it made the runs asked for.
    stopped: Option<String>,
    /// Which run failed first, and what it printed.
    first_failure: Option<(u64, String)>,
    /// All its runs, the listing of the test's target with them, and what a failed listing
    /// printed.
    ran: NamedRun,
}

impl LoopRun {
    /// Whether it made every run asked for, and each passed.
    fn passed(&self) -> bool {
        self.made == self.asked && self.failures == 0
    }

    /// Whether the loop passed, failed or stopped, its counts, its slowest run, and how long it
    /// took and waited for check slots.
    fn head(&self, builds: &Builds) -> String {
        let how = if self.passed() {
            "passed"
        } else if self.failures > 0 {
            "failed"
        } else {
            "stopped"
        };
        let slowest = self.slowest.map_or_else(String::new, |(millis, run)| {
            format!(", the slowest {:.1} s (run {run})", millis as f64 / 1000.0)
        });
        format!(
            "loop of `{}` {how}: {} of {} runs, {} passed, {} failed{slowest} ({})",
            self.test,
            self.made,
            self.asked,
            self.passes,
            self.failures,
            times(builds)
        )
    }

    /// Why it stopped early, and what its first failure printed, or a failed listing.
    fn body(&self) -> String {
        let mut text = String::new();
        if let Some(why) = &self.stopped {
            text += &format!("- stopped after {} runs: {why}\n", self.made);
        }
        if let Some((run, output)) = &self.first_failure {
            text += &format!("\nThe first failure, run {run}:\n{output}");
        } else if !self.ran.failed_runs.is_empty() {
            text += "\n";
            text += &crate::evidence::tail(&self.ran.failed_runs.join("\n\n"), RUNS_KEPT);
        }
        text
    }
}

/// Runs the test `test` up to `times` times in a row in the workspace `dir`, as [`run_named`]
/// runs it, with the environment variables `env`, each run in a slot of `slots` and all of them
/// in at most `timeout`, their progress going to `progress`. A test named as `TARGET::NAME`
/// runs only once its target lists it. It stops early when the time is up, a run doesn't
/// finish, the test doesn't run (no test has its name, or it is ignored), or the machine can't
/// go on (its disk is full).
#[allow(clippy::too_many_arguments)]
async fn run_loop(
    slots: Result<&CheckSlots, &anyhow::Error>,
    dir: &Path,
    env: &[(String, String)],
    rust: Option<&TestCommand>,
    test: &Named,
    times: u64,
    timeout: Duration,
    builds: &mut Builds,
    progress: &mut impl FnMut(CheckProgress),
) -> LoopRun {
    let deadline = std::time::Instant::now() + timeout;
    let mut run = LoopRun {
        test: test.text().to_owned(),
        asked: times,
        made: 0,
        passes: 0,
        failures: 0,
        slowest: None,
        stopped: None,
        first_failure: None,
        ran: NamedRun::default(),
    };
    let named = std::slice::from_ref(test);
    let resolved = match resolve_in_targets(
        slots,
        dir,
        env,
        rust,
        named,
        deadline,
        progress,
        &mut run.ran,
        builds,
    )
    .await
    {
        Ok(mut resolved) => resolved.pop().flatten(),
        Err(mut said) => {
            run.stopped = said.pop();
            return run;
        }
    };
    // What each run runs, and the name its output says how the test went by (none: the run's
    // own result says).
    let (argv, key) = match (test, rust, resolved) {
        (_, Some(rust), Some(Found::Test(target, name))) => {
            (rust.in_target(&target, [name.as_str()]), Some(name))
        }
        (_, Some(rust), Some(Found::Targets(targets))) => (rust.targets(&targets), None),
        (Named::Rust(name), Some(rust), _) => (rust.exact([name.as_str()]), Some(name.clone())),
        (Named::Target { target, .. }, Some(rust), _) => (rust.target(target), None),
        (Named::Node(path), _, _) => (["node", "--test", path].map(str::to_owned).to_vec(), None),
        _ => {
            run.stopped = Some(format!("didn't run: {NO_TEST_COMMAND}"));
            return run;
        }
    };
    let limit = crate::pulls::duration_words(timeout);
    for k in 1..=times {
        if std::time::Instant::now() >= deadline {
            run.stopped = Some(format!("the call's time limit of {limit} ran out"));
            break;
        }
        let (result, output, waited) = run_argv(slots, dir, env, &argv, deadline, progress).await;
        builds.record_run(&output, result.millis, waited);
        if result.exit_code.is_none() {
            run.stopped = Some(if result.output.trim().starts_with("timed out after ") {
                format!(
                    "the call's time limit of {limit} ran out during run {k}, which isn't counted"
                )
            } else {
                format!(
                    "run {k} didn't finish: {}",
                    crate::runs::one_line(&result.output)
                )
            });
            break;
        }
        // None: the run failed before it ran the test.
        let outcome = match (&key, rust) {
            (Some(key), Some(rust)) => {
                let outcomes = rust.outcomes(&output);
                match outcomes.get(key) {
                    Some(outcome) => Some(*outcome),
                    None if result.passed || !outcomes.is_empty() => {
                        run.stopped = Some(format!("run {k} found no test of this name"));
                        break;
                    }
                    None => None,
                }
            }
            _ if !result.passed => Some(Outcome::Failed),
            _ if !test.ran_in(rust, &output) => {
                run.stopped = Some(format!("run {k} ran no test of this file"));
                break;
            }
            _ => Some(Outcome::Passed),
        };
        match outcome {
            Some(Outcome::Passed) => run.passes += 1,
            Some(Outcome::Ignored) => {
                run.stopped = Some("the test is ignored, so it doesn't run".to_owned());
                break;
            }
            Some(Outcome::Failed) | None => {
                run.failures += 1;
                if run.first_failure.is_none() {
                    let shown = format!("$ {}\n{}", argv.join(" "), why_it_failed(&output));
                    run.first_failure = Some((k, shown));
                }
            }
        }
        run.made += 1;
        if run.slowest.is_none_or(|(millis, _)| result.millis > millis) {
            run.slowest = Some((result.millis, k));
        }
        if outcome.is_none() {
            run.stopped = Some(format!("run {k} failed before it ran the test"));
            break;
        }
        if let Some(why) = result.stop_reason() {
            run.stopped = Some(why);
            break;
        }
    }
    run
}

/// What the answer shows of a failed test run's `output` (all of it, in order): the failures
/// the test harness lists, from its `failures:` to its `test result:` line, when it lists any
/// (the output of the test binaries that ran nothing would push them out of its end), else its
/// end; secrets redacted.
fn why_it_failed(output: &str) -> String {
    let mut failures = Vec::new();
    let mut listing = false;
    for line in output.lines() {
        listing |= line.trim_end() == "failures:";
        if listing {
            failures.push(line);
            listing = !line.starts_with("test result: ");
        }
    }
    let shown = if failures.is_empty() {
        output.to_owned()
    } else {
        failures.join("\n")
    };
    let shown = crate::redact::redact(&shown).0;
    match shown.trim_end() {
        "" => "(no output)".to_owned(),
        shown => crate::evidence::tail(shown, RUN_KEPT),
    }
}

/// How a run of check `name` went: whether it passed, its exit code and time, and how long
/// it waited for a check slot on this machine if it did.
fn how_it_went(name: &str, r: &CheckResult, builds: &Builds) -> String {
    let how = match r.exit_code {
        Some(code) => format!("exit code {code}"),
        None => "it timed out or couldn't start".to_owned(),
    };
    format!(
        "check {name} {} ({how}, {})",
        if r.passed { "passed" } else { "failed" },
        times(builds)
    )
}

/// The end of what a run of a check printed, secrets redacted.
fn output_of(r: &CheckResult) -> String {
    let output = crate::redact::redact(&r.output).0;
    match output.trim_end() {
        "" => "(no output)".to_owned(),
        output => output.to_owned(),
    }
}

/// What a run of check changed that didn't run all it selected (`skipped`) ran, and each test
/// and file it didn't run, every one named; none if it ran them all.
fn subset_of(skipped: &crate::changed_tests::Skipped) -> Option<(String, String)> {
    if skipped.is_empty() {
        return None;
    }
    let plural =
        |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let mut subset = Vec::new();
    let mut not_run =
        vec!["It ran a subset, so it passed or failed on the tests it ran alone.".to_owned()];
    if !skipped.tests.is_empty() {
        subset.push(format!(
            "{} of the {} it selected, as it couldn't run {} by name",
            skipped.selected - skipped.tests.len(),
            plural(skipped.selected, "test", "tests"),
            skipped.tests.len()
        ));
        not_run.push(format!(
            "Not run, as it couldn't find them by name in their targets: {}.",
            crate::worktree::conflicts_named(&skipped.tests)
        ));
    }
    if !skipped.files.is_empty() {
        subset.push(format!(
            "none of the tests in {} with tests no Cargo target is known to hold",
            plural(skipped.files.len(), "file", "files")
        ));
        not_run.push(format!(
            "Not run, as no Cargo target is known to hold them: the tests in {}.",
            crate::worktree::conflicts_named(&skipped.files)
        ));
    }
    Some((subset.join(", and "), not_run.join("\n")))
}

/// Serves `checks` over stdin and stdout, a JSON-RPC message per line, until stdin closes
/// (`proofkin task-checks`), and what `offers` says besides. In a step checked with `deps`,
/// `deps` is what the workspace's manifests were when it last ran ([`Checks::with_deps`]).
/// With `runs_file`, its runs count with those of the task's earlier model runs
/// ([`TaskRuns`]). With `run_timeout`, a call's runs take at most that, if it is shorter than
/// [`RUN_TIMEOUT`] ([`Checks::with_run_timeout`]). Its tool names `left_out`, the checks it was
/// given but can't serve ([`Checks::leaving_out`]).
pub async fn serve(
    dir: PathBuf,
    checks: BTreeMap<String, String>,
    left_out: Vec<String>,
    deps: Option<String>,
    offers: Offers,
    runs_file: Option<PathBuf>,
    run_timeout: Option<Duration>,
) -> Result<()> {
    let mut server = Checks::new(dir, checks)
        .with_offers(offers)
        .leaving_out(left_out);
    if let Some(manifests) = deps {
        server = server.with_deps(manifests);
    }
    if let Some(path) = runs_file {
        server = server.counting_in(path);
    }
    if let Some(limit) = run_timeout {
        server = server.with_run_timeout(limit);
    }
    serve_on(tokio::io::stdin(), tokio::io::stdout(), server).await
}

/// Serves one message at a time, reading ahead for cancellation or EOF during a check.
pub async fn serve_on(
    reader: impl AsyncRead + Unpin,
    mut writer: impl AsyncWrite + Unpin,
    mut server: Checks,
) -> Result<()> {
    let mut lines = BufReader::new(reader).lines();
    let mut waiting = VecDeque::new();
    // This server serves one task in one workspace. Only share a build with requests
    // read during it, never with a later call (which may follow another edit).
    let mut completed: Vec<crate::changed_tests::Build> = Vec::new();
    loop {
        let (message, arrived) = match waiting.pop_front() {
            Some(message) => message,
            None => {
                completed.clear();
                let Some(message) = read_message(&mut lines).await? else {
                    return Ok(());
                };
                (message, std::time::Instant::now())
            }
        };
        let mut builds = Builds::default();
        if let Some(build) = completed
            .iter()
            .find(|b| b.began <= arrived && arrived <= b.ended)
        {
            builds.waited = Some((build.ended - arrived, build.clone()));
        }
        let reply = match message {
            Ok(message) => {
                let token = &message["params"]["_meta"]["progressToken"];
                let report = message["method"] == "tools/call"
                    && message["params"]["name"] == TOOL
                    && (token.is_string() || token.is_number());
                let mut tick =
                    tokio::time::interval_at(Instant::now() + PROGRESS_INTERVAL, PROGRESS_INTERVAL);
                tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
                let mut progress = 0u64;
                let handling = server.handle_with(&message, &mut builds);
                tokio::pin!(handling);
                loop {
                    tokio::select! {
                        biased;
                        reply = &mut handling => break reply,
                        next = read_message(&mut lines) => {
                            let Some(next) = next? else { return Ok(()) };
                            if let Some(id) = next.as_ref().ok().and_then(cancelled_request) {
                                waiting.retain(|(message, _)| {
                                    message.as_ref().ok().and_then(|message| message.get("id"))
                                        != Some(id)
                                });
                                if message.get("id") == Some(id) {
                                    // Dropping the call stops its process tree without replying.
                                    break None;
                                }
                            } else {
                                waiting.push_back((next, std::time::Instant::now()));
                            }
                        }
                        _ = tick.tick(), if report => {
                            // Clients that renew their deadline on progress can keep waiting
                            // for a slot. The command's own timer still starts at admission.
                            progress += 1;
                            let note = json!({
                                "jsonrpc": "2.0",
                                "method": "notifications/progress",
                                "params": { "progressToken": token, "progress": progress },
                            });
                            let mut line = serde_json::to_vec(&note)?;
                            line.push(0x0a);
                            // A client that stops reading must not keep the check's slot.
                            tokio::time::timeout(PROGRESS_INTERVAL, async {
                                writer.write_all(&line).await?;
                                writer.flush().await
                            })
                            .await
                            .context("MCP client did not read check progress")??;
                        }
                    }
                }
            }
            Err(e) => Some(json!({
                "jsonrpc": "2.0",
                "id": null,
                "error": { "code": -32700, "message": format!("Parse error: {e}") },
            })),
        };
        completed.append(&mut builds.completed);
        if let Some(reply) = reply {
            writer.write_all(format!("{reply}\n").as_bytes()).await?;
            writer.flush().await?;
        }
    }
}

async fn read_message(
    lines: &mut Lines<impl AsyncBufRead + Unpin>,
) -> std::io::Result<Option<serde_json::Result<Value>>> {
    while let Some(line) = lines.next_line().await? {
        if !line.trim().is_empty() {
            return Ok(Some(serde_json::from_str(&line)));
        }
    }
    Ok(None)
}

fn cancelled_request(message: &Value) -> Option<&Value> {
    if message.get("id").is_none() && message["method"] == "notifications/cancelled" {
        message["params"].get("requestId")
    } else {
        None
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use tokio::io::DuplexStream;

    fn checks(dir: &Path) -> Checks {
        let (pass, fail) = if cfg!(windows) {
            ("echo all good", "echo broken & exit /b 3")
        } else {
            ("echo all good", "echo broken; exit 3")
        };
        Checks::new(
            dir.to_path_buf(),
            [
                ("test".to_owned(), pass.to_owned()),
                ("lint".to_owned(), fail.to_owned()),
            ]
            .into(),
        )
    }

    fn check_request(id: impl serde::Serialize, name: &str) -> Value {
        json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": { "name": TOOL, "arguments": { "name": name } } })
    }

    pub(crate) async fn call(server: &mut Checks, name: &str) -> Value {
        let message = check_request(3, name);
        server.handle(&message).await.unwrap()["result"].clone()
    }

    #[tokio::test]
    async fn the_model_runs_the_steps_checks_while_it_works_a_few_times() {
        let dir = tempfile::tempdir().unwrap();
        let mut server = checks(dir.path());
        let home = tempfile::tempdir().unwrap();
        let runs = TaskRuns::in_folder(home.path()).unwrap();
        std::fs::write(dir.path().join("tracked"), "work").unwrap();
        committed(dir.path());
        runs.record_checks();
        server = server.counting_in(runs.0.clone());
        let init = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": { "protocolVersion": "2025-03-26" } });
        let reply = server.handle(&init).await.unwrap();
        assert_eq!(reply["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(reply["result"]["serverInfo"]["name"], SERVER);
        // Notifications get no reply; unknown methods an error.
        let note = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
        assert!(server.handle(&note).await.is_none());
        let odd = json!({ "jsonrpc": "2.0", "id": 9, "method": "resources/list" });
        assert_eq!(server.handle(&odd).await.unwrap()["error"]["code"], -32601);

        let list = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" });
        let tools = server.handle(&list).await.unwrap()["result"]["tools"].clone();
        assert_eq!(tools[0]["name"], TOOL);
        assert_eq!(
            tools[0]["inputSchema"]["properties"]["name"]["enum"],
            json!(["lint", "test"])
        );

        let passed = call(&mut server, "test").await;
        let text = passed["content"][0]["text"].as_str().unwrap();
        assert_eq!(passed["isError"], false);
        assert!(
            text.starts_with("check test passed (exit code 0, ")
                && text.contains("; 9 of 10 runs left\n\nall good"),
            "{text}"
        );
        let failed = call(&mut server, "lint").await;
        let text = failed["content"][0]["text"].as_str().unwrap();
        assert_eq!(failed["isError"], true);
        assert!(
            text.starts_with("check lint failed (exit code 3, ") && text.contains("broken"),
            "{text}"
        );
        let verify = |name| ToolCheck::Command(name, &server.checks[name], None);
        let result = runs.reuse(dir.path(), verify("test")).await.unwrap();
        assert!(result.output.trim_end().ends_with("all good"));
        let different_env = crate::evidence::TOOL_EXTRAS
            .scope(vec!["PATH".into()], runs.reuse(dir.path(), verify("test")))
            .await;
        assert!(different_env.is_none());
        assert!(runs.reuse(dir.path(), verify("lint")).await.is_none());
        assert!(
            runs.reuse(
                dir.path(),
                ToolCheck::Command("test", "echo different", None)
            )
            .await
            .is_none()
        );
        let other = TaskRuns::in_folder(home.path()).unwrap();
        assert!(other.reuse(dir.path(), verify("test")).await.is_none());
        // Even a successful claims command is never evidence from the tool.
        server.checks.insert("claims".into(), "echo pass".into());
        assert_eq!(call(&mut server, "claims").await["isError"], false);
        assert!(
            runs.reuse(dir.path(), ToolCheck::Command("claims", "echo pass", None))
                .await
                .is_none()
        );
        server.checks.remove("claims");
        let unknown = call(&mut server, "deploy").await;
        assert_eq!(
            unknown["content"][0]["text"],
            "there is no check \"deploy\"; this step's checks are: lint, test"
        );
        // Runs are counted: an unknown check isn't one.
        for _ in 3..MAX_RUNS {
            call(&mut server, "test").await;
        }
        let spent = call(&mut server, "test").await;
        assert_eq!(spent["isError"], true);
        assert!(
            spent["content"][0]["text"]
                .as_str()
                .unwrap()
                .starts_with("you ran checks 10 times already"),
            "{spent}"
        );
    }

    fn cancel(id: impl serde::Serialize) -> Value {
        json!({ "jsonrpc": "2.0", "method": "notifications/cancelled",
            "params": { "requestId": id } })
    }

    async fn send(input: &mut DuplexStream, message: Value) {
        input
            .write_all(format!("{message}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn expect_passed(replies: &mut Lines<BufReader<DuplexStream>>, id: u32, runs_left: u32) {
        let line = replies.next_line().await.unwrap().expect("reply");
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["id"], id, "{reply}");
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            text.contains(&format!(
                "; {runs_left} of {MAX_RUNS} runs left\n\nall good"
            )),
            "{text}"
        );
    }

    /// How long the slow check waits, in seconds, once it has started.
    const SLOW_CHECK_SECS: u64 = 300;
    /// How long a slow-check run's exchange may take, from the slow call to the end of the
    /// server's output. It stays well below [`SLOW_CHECK_SECS`], so a server that waited for the
    /// slow check fails it, and leaves a busy machine time to start the checks' shells (#389).
    const SLOW_TEST_LIMIT: Duration = Duration::from_secs(30);
    /// How long the run's runtime may take to end after that, and then the slow check's
    /// processes to be gone.
    const SLOW_TEST_END_LIMIT: Duration = Duration::from_secs(10);

    /// What a slow-check run's client does once the slow check runs, before it closes the
    /// server's input and expects its output to end.
    #[derive(Clone, Copy, Debug)]
    enum Scenario {
        /// It cancels the slow call, then calls another check.
        CancelRunning,
        /// It calls another check twice, then cancels the first of those, still waiting, and
        /// the slow call.
        CancelWaiting,
        /// Nothing: it closes the input while the slow check runs.
        CloseInput,
    }

    impl Scenario {
        async fn play(
            self,
            input: &mut DuplexStream,
            replies: &mut Lines<BufReader<DuplexStream>>,
        ) {
            match self {
                Self::CancelRunning => {
                    send(input, cancel(1)).await;
                    send(input, check_request(2, "test")).await;
                    expect_passed(replies, 2, MAX_RUNS - 2).await;
                }
                Self::CancelWaiting => {
                    send(input, check_request("waiting", "test")).await;
                    send(input, check_request(3, "test")).await;
                    send(input, cancel("waiting")).await;
                    send(input, cancel(1)).await;
                    expect_passed(replies, 3, MAX_RUNS - 2).await;
                }
                Self::CloseInput => {}
            }
        }
    }

    /// How far a slow-check run got, to say what was still running if it runs out of time.
    #[derive(Default)]
    struct Progress {
        client: std::sync::Mutex<&'static str>,
        server_ended: std::sync::atomic::AtomicBool,
        output_closed: std::sync::atomic::AtomicBool,
    }

    impl Progress {
        fn client_is(&self, doing: &'static str) {
            *self.client.lock().unwrap() = doing;
        }

        /// What still ran after `limit`: the client, the server task, its output, and the
        /// slow check's processes in `dir`.
        fn stuck(&self, scenario: Scenario, limit: Duration, dir: &Path) -> String {
            use std::sync::atomic::Ordering::SeqCst;
            let running = crate::evidence::processes_in(dir);
            format!(
                "{scenario:?} still ran after {} s: the client was {}; the server task {}; its \
                 output {}; the slow check's processes running: {}",
                limit.as_secs(),
                self.client.lock().unwrap(),
                if self.server_ended.load(SeqCst) {
                    "had ended"
                } else {
                    "had not ended"
                },
                if self.output_closed.load(SeqCst) {
                    "had closed"
                } else {
                    "was still open"
                },
                if running.is_empty() {
                    "none".to_owned()
                } else {
                    running.join(", ")
                },
            )
        }
    }

    /// A slow-check run's exchange: a server whose slow check leaves a process running that
    /// holds its output open after its parent exited, out of reach of a stop by parent links
    /// (`taskkill /T`), as ping once was (#2348); and a client that calls the slow check, waits
    /// for it to run, plays `scenario`, then closes the server's input and expects its output
    /// to end.
    async fn exchange(scenario: Scenario, dir: &Path, progress: &Progress) {
        use std::sync::atomic::Ordering::SeqCst;
        let started = dir.join("started.txt");
        let mut server = checks(dir);
        // Slots of its own: the slow check never waits behind other tests' checks.
        server.slots = Ok(CheckSlots {
            home: dir.join("home"),
            limit: std::num::NonZeroUsize::MIN,
            quick_secs: 0,
            gauge: None,
        });
        // On Windows PowerShell waits, not ping, which fails at once in a sandbox without a
        // network.
        let slow = if cfg!(windows) {
            let sleep =
                format!("powershell -NoProfile -Command Start-Sleep {SLOW_CHECK_SECS} >nul");
            format!("cmd /d /c start /b {sleep} & echo started>started.txt & {sleep}")
        } else {
            let sleep = format!("sleep {SLOW_CHECK_SECS}");
            format!("({sleep} &); echo started >started.txt; {sleep}")
        };
        server.checks.insert("slow".into(), slow);
        let (mut input, reader) = tokio::io::duplex(4096);
        let (writer, output) = tokio::io::duplex(4096);
        let serve = async {
            serve_on(reader, writer, server).await.unwrap();
            progress.server_ended.store(true, SeqCst);
        };
        let client = async {
            progress.client_is("waiting for the slow check to start");
            send(&mut input, check_request(1, "slow")).await;
            while !started.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            progress.client_is("playing its part");
            let mut replies = BufReader::new(output).lines();
            scenario.play(&mut input, &mut replies).await;
            progress.client_is("waiting for the end of the server's output");
            drop(input);
            assert!(replies.next_line().await.unwrap().is_none());
            progress.output_closed.store(true, SeqCst);
        };
        tokio::join!(serve, client);
    }

    /// What a slow-check run's thread says: how its exchange ended, then that its runtime did.
    enum Ended {
        Exchange(std::thread::Result<Result<(), String>>),
        Runtime,
    }

    /// Runs `scenario` ([`exchange`]) in a runtime of its own on a thread of its own, as
    /// `#[tokio::test]` would, and waits for it all to end: the exchange [`SLOW_TEST_LIMIT`] at
    /// most, then the runtime and the slow check's processes [`SLOW_TEST_END_LIMIT`] each. An
    /// ending runtime waits for its blocking tasks, as a read of a pipe that a process left
    /// running holds open (#2348). If any of it runs out of time, it fails saying what was still
    /// running. How long it all took.
    fn with_slow_check(scenario: Scenario) -> Duration {
        use std::sync::mpsc::RecvTimeoutError;
        let began = std::time::Instant::now();
        let dir = tempfile::tempdir().unwrap();
        let progress = std::sync::Arc::new(Progress::default());
        let (ended, end) = std::sync::mpsc::channel();
        std::thread::spawn({
            let (dir, progress) = (dir.path().to_path_buf(), progress.clone());
            move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                let exchanged = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    runtime.block_on(async {
                        let exchange = exchange(scenario, &dir, &progress);
                        tokio::pin!(exchange);
                        // What still runs is said before the exchange is dropped.
                        tokio::time::timeout(SLOW_TEST_LIMIT, &mut exchange)
                            .await
                            .map_err(|_| progress.stuck(scenario, SLOW_TEST_LIMIT, &dir))
                    })
                }));
                let _ = ended.send(Ended::Exchange(exchanged));
                progress.client_is("done, and its runtime was ending");
                drop(runtime);
                let _ = ended.send(Ended::Runtime);
            }
        });
        let stuck = |limit, why| format!("{} ({why})", progress.stuck(scenario, limit, dir.path()));
        // The runtime's own timer gives up first, unless something blocks the thread it runs on.
        let limit = SLOW_TEST_LIMIT + SLOW_TEST_END_LIMIT;
        match end.recv_timeout(limit) {
            Ok(Ended::Exchange(Ok(Ok(())))) => {}
            Ok(Ended::Exchange(Ok(Err(said)))) => panic!("{said}"),
            Ok(Ended::Exchange(Err(panic))) => std::panic::resume_unwind(panic),
            Err(RecvTimeoutError::Timeout) => {
                panic!("{}", stuck(limit, "something blocked its runtime's thread"))
            }
            Ok(Ended::Runtime) | Err(RecvTimeoutError::Disconnected) => {
                panic!("{scenario:?}: its thread ended before it said how the exchange went")
            }
        }
        if !matches!(end.recv_timeout(SLOW_TEST_END_LIMIT), Ok(Ended::Runtime)) {
            panic!(
                "{}",
                stuck(
                    SLOW_TEST_END_LIMIT,
                    "its runtime didn't end: it waits for its blocking tasks"
                )
            );
        }
        let gone = std::time::Instant::now() + SLOW_TEST_END_LIMIT;
        loop {
            let running = crate::evidence::processes_in(dir.path());
            if running.is_empty() {
                return began.elapsed();
            }
            assert!(
                std::time::Instant::now() < gone,
                "{scenario:?}: the slow check's processes still ran {} s after the run ended: {}",
                SLOW_TEST_END_LIMIT.as_secs(),
                running.join(", ")
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    #[test]
    fn cancelling_a_running_call_stops_it_without_a_reply_and_counts_the_run() {
        with_slow_check(Scenario::CancelRunning);
    }

    #[test]
    fn cancelling_a_waiting_call_drops_it_without_counting_a_run() {
        with_slow_check(Scenario::CancelWaiting);
    }

    #[test]
    fn closing_the_input_stops_the_running_check_and_ends_the_server() {
        with_slow_check(Scenario::CloseInput);
    }

    /// #2348: each slow-check scenario 50 times in a row, each run in a runtime of its own as
    /// a test's, ends on time, the slow check's processes too. Each scenario stops at its first
    /// failure. It prints how many runs of each passed, the slowest of each and the time of all
    /// 150 (24 s on a Windows worker): run it by name to see them, with `cargo test --lib --
    /// checks_mcp::tests::the_slow_check_scenarios_end_on_time_50_times_each --exact
    /// --nocapture`.
    #[test]
    fn the_slow_check_scenarios_end_on_time_50_times_each() {
        const RUNS: usize = 50;
        let began = std::time::Instant::now();
        let mut said = Vec::new();
        let mut failed = Vec::new();
        for scenario in [
            Scenario::CancelRunning,
            Scenario::CancelWaiting,
            Scenario::CloseInput,
        ] {
            let (mut passed, mut slowest) = (0, Duration::ZERO);
            while passed < RUNS {
                match std::panic::catch_unwind(|| with_slow_check(scenario)) {
                    Ok(took) => (passed, slowest) = (passed + 1, slowest.max(took)),
                    Err(panic) => {
                        let why = panic
                            .downcast_ref::<String>()
                            .map(String::as_str)
                            .or_else(|| panic.downcast_ref::<&str>().copied())
                            .unwrap_or("it panicked");
                        failed.push(format!("{scenario:?}, run {}: {why}", passed + 1));
                        break;
                    }
                }
            }
            said.push(format!(
                "{scenario:?}: {passed}/{RUNS} passed, the slowest in {:.2} s",
                slowest.as_secs_f64()
            ));
        }
        said.push(format!("all in {:.1} s", began.elapsed().as_secs_f64()));
        let said = said.join("\n");
        println!("{said}");
        assert!(failed.is_empty(), "{said}\n{}", failed.join("\n"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_queued_model_check_sends_progress_past_the_run_time_limit() {
        let dir = tempfile::tempdir().unwrap();
        let slots = CheckSlots {
            home: dir.path().to_path_buf(),
            limit: std::num::NonZeroUsize::MIN,
            quick_secs: 0,
            gauge: None,
        };
        let slot = slots.acquire(|_| panic!("the slot is free")).await.unwrap();
        let mut server = checks(dir.path());
        server.slots = Ok(slots);
        let (mut input, reader) = tokio::io::duplex(4096);
        let (writer, output) = tokio::io::duplex(4096);
        let client = async move {
            let mut request = check_request(1, "test");
            request["params"]["_meta"] = json!({ "progressToken": "waiting" });
            send(&mut input, request).await;
            let mut replies = BufReader::new(output).lines();
            let mut reply = async || -> Value {
                let line = replies
                    .next_line()
                    .await
                    .unwrap()
                    .expect("a JSON-RPC message");
                serde_json::from_str(&line).unwrap()
            };
            for progress in 1..=2 {
                let note = reply().await;
                assert_eq!(note["method"], "notifications/progress", "{note}");
                assert_eq!(
                    note["params"],
                    json!({ "progressToken": "waiting", "progress": progress })
                );
                if progress == 1 {
                    // This queue wait already exceeds the old client deadline as well.
                    tokio::time::advance(RUN_TIMEOUT * 2).await;
                }
            }
            drop(slot);
            tokio::time::resume();
            loop {
                let result = reply().await;
                if result["method"] != "notifications/progress" {
                    assert_eq!(result["id"], 1, "{result}");
                    assert_eq!(result["result"]["isError"], false, "{result}");
                    assert!(
                        result["result"]["content"][0]["text"]
                            .as_str()
                            .unwrap()
                            .contains("; waited ")
                    );
                    break;
                }
            }
        };
        let (result, ()) = tokio::time::timeout(RUN_TIMEOUT * 2 + SLOW_TEST_LIMIT, async {
            tokio::join!(serve_on(reader, writer, server), client)
        })
        .await
        .expect("the waiting call starts once the slot is free");
        result.unwrap();
    }

    #[test]
    fn a_worker_starts_it_with_the_steps_checks_in_the_tasks_workspace() {
        let server = server(
            Path::new("/opt/proofkin"),
            Path::new("/work/tree"),
            &[("test".into(), "cargo test".into())],
            None,
            &Offers::default(),
        )
        .unwrap();
        assert_eq!(server.command.as_deref(), Some("/opt/proofkin"));
        assert_eq!(
            server.args,
            [
                "task-checks",
                "--agent-version",
                VERSION,
                "--dir",
                "/work/tree",
                "--check",
                "test=cargo test"
            ]
        );
        assert_eq!(server.tools, [TOOL]);
        assert_eq!(server.timeout_secs, Some(CALL_TIMEOUT.as_secs()));
        let config = server.to_json();
        let home = config["env"]["PROOFKIN_HOME"].as_str().unwrap();
        let slots = CheckSlots::for_user().unwrap();
        assert_eq!(Path::new(home), slots.home.as_path());
        assert_eq!(config["env"][SLOTS_ENV], slots.limit.to_string());
        assert_eq!(config["env"][QUICK_SECS_ENV], slots.quick_secs.to_string());
    }

    /// Issue #2781: on a shared install whose binary an upgrade by another agent replaced with
    /// a newer release, an agent starts task-checks from the binary of its own release where it
    /// still has one, and otherwise from the shared one, telling it the agent's version, which
    /// it refuses, naming both versions. It never serves the agent silently.
    #[tokio::test]
    async fn an_agent_never_starts_a_newer_shared_binary_for_its_checks_silently() {
        let shared = PathBuf::from("/opt/proofkin/proofkin");
        let own = PathBuf::from("/opt/proofkin/proofkin.old-1765700000");
        let ours = async |path: &Path| path == own.as_path();
        assert_eq!(
            own_of(&[shared.clone(), own.clone()], &ours).await,
            Some(own.clone())
        );
        assert_eq!(own_of(std::slice::from_ref(&shared), &ours).await, None);
        // A binary that doesn't say it is this release isn't used in its place.
        let missing = std::env::temp_dir().join(format!("{}-proofkin", uuid::Uuid::new_v4()));
        assert_eq!(own_program(&missing).await, missing);
        let started = server(&shared, Path::new("/work"), &[], None, &Offers::default()).unwrap();
        let at = started.args.iter().position(|arg| arg == AGENT_VERSION_ARG);
        assert_eq!(
            started.args.get(at.unwrap() + 1).map(String::as_str),
            Some(VERSION)
        );

        assert_eq!(
            refusal("0.56.18", Some("0.56.17")).as_deref(),
            Some(
                "task-checks v0.56.18 refuses agent v0.56.17: restart the agent after the upgrade"
            )
        );
        assert_eq!(
            refusal("0.56.17", Some("v0.56.18")).as_deref(),
            Some(
                "task-checks v0.56.17 refuses agent v0.56.18: its install holds an older \
                 release; restart the agent or install its release again"
            )
        );
        assert!(
            refusal("0.56.18", None)
                .unwrap()
                .contains("doesn't say its version")
        );
        assert_eq!(refusal("0.56.18", Some("0.56.18")), None);
        assert_eq!(version_refusal(Some(VERSION)), None);
    }

    const CRATE_MANIFEST: &str = concat!(
        "[package]\nname = \"deps-fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n",
        "[lib]\npath = \"lib.rs\"\n",
    );
    const CRATE_LOCK: &str = concat!(
        "# This file is automatically @generated by Cargo.\n",
        "# It is not intended for manual editing.\n",
        "version = 4\n\n[[package]]\nname = \"deps-fixture\"\nversion = \"0.1.0\"\n",
    );

    /// A crate in a Git repository, with Cargo offline and a crate beside it (`added`) it may
    /// depend on, and two checks: `locked` uses Cargo.lock as it is, and `mark` leaves a file.
    fn rust_workspace() -> (tempfile::TempDir, BTreeMap<String, String>) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let git = std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["init", "-q"])
            .output()
            .unwrap();
        assert!(
            git.status.success(),
            "{}",
            String::from_utf8_lossy(&git.stderr)
        );
        let added = CRATE_MANIFEST.replace("deps-fixture", "added-crate");
        for (path, text) in [
            (".cargo/config.toml", "[net]\noffline = true\n"),
            ("Cargo.toml", CRATE_MANIFEST),
            ("Cargo.lock", CRATE_LOCK),
            ("lib.rs", ""),
            ("added/Cargo.toml", added.as_str()),
            ("added/lib.rs", ""),
        ] {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let null = if cfg!(windows) { "nul" } else { "/dev/null" };
        let checks = BTreeMap::from([
            (
                "locked".to_owned(),
                format!("cargo metadata --locked --format-version 1 >{null}"),
            ),
            ("mark".to_owned(), "echo marked>marked.txt".to_owned()),
        ]);
        (dir, checks)
    }

    /// Makes the crate in `root` depend on the one at `path`.
    fn depend_on(root: &Path, path: &str) {
        let manifest =
            format!("{CRATE_MANIFEST}\n[dependencies]\nadded-crate = {{ path = '{path}' }}\n");
        std::fs::write(root.join("Cargo.toml"), manifest).unwrap();
    }

    fn text_of(result: &Value) -> &str {
        result["content"][0]["text"].as_str().unwrap()
    }

    async fn description(server: &mut Checks) -> String {
        let list = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" });
        let reply = server.handle(&list).await.unwrap();
        reply["result"]["tools"][0]["description"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    #[tokio::test]
    async fn in_a_step_with_deps_a_check_after_a_manifest_changed_updates_cargo_lock_first() {
        let (dir, checks) = rust_workspace();
        let root = dir.path();
        let mut server = Checks::new(root.to_path_buf(), checks).with_deps(manifests(root).await);
        let told = description(&mut server).await;
        assert!(
            told.contains("a run first runs deps (cargo metadata)"),
            "{told}"
        );
        // No manifest changed since the task started: the check runs alone.
        let unchanged = call(&mut server, "locked").await;
        assert!(
            text_of(&unchanged).starts_with("check locked passed (exit code 0, "),
            "{unchanged}"
        );

        depend_on(root, "added");
        let updated = call(&mut server, "locked").await;
        let text = text_of(&updated);
        assert_eq!(updated["isError"], false, "{text}");
        let (deps, check) = text.split_once("\n\n").unwrap();
        let first = "Cargo.lock: added added-crate 0.1.0\ncheck deps passed (exit code 0, ";
        assert!(
            deps.starts_with(first) && deps.ends_with("; it ran first, as a Cargo.toml changed"),
            "{text}"
        );
        assert!(
            check.starts_with("check locked passed (exit code 0, ")
                && check.contains("; 8 of 10 runs left\n\n"),
            "{text}"
        );
        let lock = std::fs::read_to_string(root.join("Cargo.lock")).unwrap();
        assert!(lock.contains("name = \"added-crate\""), "{lock}");

        // No manifest changed since deps ran: the check runs alone again.
        let again = call(&mut server, "locked").await;
        let text = text_of(&again);
        assert!(
            text.starts_with("check locked passed (exit code 0, ")
                && text.contains("; 7 of 10 runs left"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn in_a_step_with_deps_a_failing_deps_is_the_result_and_the_check_doesnt_run() {
        let (dir, checks) = rust_workspace();
        let root = dir.path();
        let mut server = Checks::new(root.to_path_buf(), checks).with_deps(manifests(root).await);
        depend_on(root, "missing");
        let failed = call(&mut server, "mark").await;
        let text = text_of(&failed);
        assert_eq!(failed["isError"], true, "{text}");
        let (deps, output) = text.split_once("\n\n").unwrap();
        let didnt_run = "as a Cargo.toml changed, and check mark didn't run; 9 of 10 runs left";
        assert!(
            deps.starts_with("check deps failed (exit code ") && deps.ends_with(didnt_run),
            "{text}"
        );
        assert!(output.contains("added-crate"), "{text}");
        assert!(!root.join("marked.txt").exists());
        assert_eq!(
            std::fs::read_to_string(root.join("Cargo.lock")).unwrap(),
            CRATE_LOCK
        );

        // Until deps passes, a check runs it first.
        depend_on(root, "added");
        let fixed = call(&mut server, "mark").await;
        let text = text_of(&fixed);
        assert!(
            text.starts_with("Cargo.lock: added added-crate 0.1.0\n")
                && text.contains("; 8 of 10 runs left"),
            "{text}"
        );
        assert!(root.join("marked.txt").exists());
    }

    #[tokio::test]
    async fn in_a_step_without_deps_a_check_after_a_manifest_changed_runs_alone_as_before() {
        let (dir, checks) = rust_workspace();
        let root = dir.path();
        let mut server = Checks::new(root.to_path_buf(), checks);
        let told = description(&mut server).await;
        assert!(!told.contains("deps"), "{told}");
        depend_on(root, "added");
        let failed = call(&mut server, "locked").await;
        let text = text_of(&failed);
        assert_eq!(failed["isError"], true, "{text}");
        assert!(
            text.starts_with("check locked failed (exit code ")
                && text.contains("; 9 of 10 runs left\n\n")
                && text.contains("--locked"),
            "{text}"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("Cargo.lock")).unwrap(),
            CRATE_LOCK
        );
    }

    #[tokio::test]
    async fn a_worker_tells_the_server_of_a_step_with_deps_when_deps_passed() {
        let (dir, _) = rust_workspace();
        let root = dir.path();
        let program = Path::new("/opt/proofkin");
        let started = manifests(root).await;
        let mut with_deps = server(
            program,
            root,
            &[],
            Some(started.as_str()),
            &Offers::default(),
        )
        .unwrap();
        let told = |server: &McpServer| server.args[server.args.len() - 2..].to_vec();
        assert_eq!(told(&with_deps), [DEPS_ARG, started.as_str()]);
        depend_on(root, "added");
        deps_passed(&mut with_deps, root).await;
        let now = manifests(root).await;
        assert_ne!(now, started);
        assert_eq!(told(&with_deps), [DEPS_ARG, now.as_str()]);
        // A server for a step without deps stays as it is.
        let mut without = server(program, root, &[], None, &Offers::default()).unwrap();
        let args = without.args.clone();
        deps_passed(&mut without, root).await;
        assert_eq!(without.args, args);
    }

    /// Calls the tool with `arguments`; its result.
    async fn call_with(server: &mut Checks, arguments: Value) -> Value {
        let message = json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/call",
            "params": { "name": TOOL, "arguments": arguments } });
        server.handle(&message).await.unwrap()["result"].clone()
    }

    /// The tool the server lists.
    async fn listed(server: &mut Checks) -> Value {
        let list = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" });
        server.handle(&list).await.unwrap()["result"]["tools"][0].clone()
    }

    /// Writes each (path, text) in `dir`, with the folders they need.
    fn write_files(dir: &Path, files: &[(&str, &str)]) {
        for (path, text) in files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
    }

    /// What a task with full access in folder `dir` is offered: check changed from `commit`,
    /// and tests its model names, Rust ones with `test_command`.
    fn offered(dir: &Path, commit: &str, test_command: Option<&str>) -> Offers {
        Offers {
            changed_from: Some(commit.to_owned()),
            changed_repo: Some(dir.to_path_buf()),
            changed_root: Some(dir.join("checkouts")),
            named_tests: true,
            test_command: test_command.map(str::to_owned),
            ..Offers::default()
        }
    }

    /// Issue #1768: a worker starts the server with what it offers a task with full access,
    /// which the server reads back from its arguments as `proofkin task-checks` does, and tells
    /// it when the task's work moves onto a newer commit. Without the commit the task started
    /// from, it offers named tests alone.
    #[test]
    fn a_worker_starts_it_with_what_it_offers_and_tells_it_of_a_newer_commit() {
        #[derive(clap::Parser)]
        struct TaskChecks {
            #[arg(long)]
            agent_version: Option<String>,
            #[arg(long)]
            dir: PathBuf,
            #[arg(long = "check")]
            checks: Vec<String>,
            #[arg(long)]
            deps: Option<String>,
            #[command(flatten)]
            offers: Offers,
        }
        let read = |server: &McpServer| {
            let parsed = <TaskChecks as clap::Parser>::try_parse_from(&server.args).unwrap();
            assert_eq!(parsed.agent_version.as_deref(), Some(VERSION));
            assert_eq!(parsed.dir, Path::new("/work/tree"));
            assert!(parsed.deps.is_none());
            (parsed.checks, parsed.offers)
        };
        let folder = BTreeMap::from([
            ("lint".to_owned(), "cargo clippy".to_owned()),
            ("test".to_owned(), "cargo test --locked".to_owned()),
        ]);
        let (repo, root) = (Path::new("/repos/app"), Path::new("/work/app"));
        let mut offers =
            Offers::full_access(Some(("abc123", Path::new("sub/"))), repo, root, &folder);
        offers.step_base = Some("abc123".into());
        assert_eq!(
            offers,
            Offers {
                changed_from: Some("abc123".into()),
                changed_prefix: Some("sub/".into()),
                changed_repo: Some(repo.into()),
                changed_root: Some(root.into()),
                changed_ci: false,
                named_tests: true,
                test_command: Some("cargo test --locked".into()),
                claims_tests: None,
                step_base: Some("abc123".into()),
            }
        );
        let program = Path::new("/opt/proofkin");
        let lint = [("lint".to_owned(), "cargo clippy".to_owned())];
        let mut started = server(program, Path::new("/work/tree"), &lint, None, &offers).unwrap();
        assert_eq!(
            read(&started),
            (vec!["lint=cargo clippy".to_owned()], offers.clone())
        );
        moved_to(&mut started, "def456");
        let moved = Offers {
            changed_from: Some("def456".into()),
            step_base: Some("def456".into()),
            ..offers
        };
        assert_eq!(read(&started).1, moved);

        let offers = Offers::full_access(None, repo, root, &BTreeMap::new());
        assert_eq!(
            offers,
            Offers {
                named_tests: true,
                ..Offers::default()
            }
        );
        let mut started = server(program, Path::new("/work/tree"), &[], None, &offers).unwrap();
        let args = started.args.clone();
        moved_to(&mut started, "def456");
        assert_eq!(started.args, args);
        assert_eq!(read(&started), (Vec::new(), offers));
    }

    /// Issue #1768: where the task has full access, the tool lists check changed beside the
    /// step's checks, and runs of tests the model names (at most 20 a call), saying what each
    /// runs, that it runs outside the model's sandbox, which blocks loopback, and its budget of
    /// calls. Without a folder test command it can filter exactly, it says it runs no Rust
    /// tests by name, and refuses one. A step's tool without them lists its checks alone.
    #[tokio::test]
    async fn the_tool_lists_check_changed_and_named_test_runs_where_the_folder_can_run_them() {
        let dir = tempfile::tempdir().unwrap();
        write_files(dir.path(), &[("tests/api.rs", "")]);
        let offers = offered(dir.path(), "abc123", Some("cargo test --locked"));
        let mut server = checks(dir.path()).with_offers(offers);
        let tool = listed(&mut server).await;
        let schema = &tool["inputSchema"];
        assert_eq!(
            schema["properties"]["name"]["enum"],
            json!(["changed", "lint", "test"])
        );
        let tests = &schema["properties"]["tests"];
        assert_eq!(tests["type"], "array", "{schema}");
        assert_eq!(tests["items"]["type"], "string", "{schema}");
        assert_eq!(tests["minItems"], 1, "{schema}");
        assert_eq!(tests["maxItems"], MAX_TESTS, "{schema}");
        assert!(schema.get("required").is_none(), "{schema}");
        let told = tool["description"].as_str().unwrap();
        for part in [
            "this step is checked with (lint, test)",
            "Check changed runs the Rust tests your change adds or edits",
            "give tests (at most 20)",
            "Rust tests by their full names as the test harness prints them",
            "tests/NAME.rs files, each as its whole test target",
            "Node.js test files under tests/ (.test.cjs, .test.mjs), each with node --test",
            "outside your sandbox, which blocks loopback and other network access",
            "Each call is one run: at most 10 in this task",
            "After your last edit, name all tests in one call, not one call per target",
            "For a plan review, check once: name the claims' tests and tests of files you changed",
            "Skip tests earlier steps passed on files you didn't change",
            "Cargo builds the targets together",
            "reports build and run time separately",
            "plan steps and pull request rounds",
            "since the last passing check touch only documentation (`docs/**` or `*.md`)",
            "don't run tests or claims again",
        ] {
            assert!(told.contains(part), "{part}: {told}");
        }

        // #3800: check the actual conventions as the drafter sees them.
        use crate::plan::conventions::{Conventions, Linked, RepoConventions};
        let linked = Linked {
            repos: vec![RepoConventions {
                folder: "proofkin".into(),
                repo: "mcbelton/proofkin".into(),
                host: "github.com".into(),
                conventions: Conventions::parse(include_str!("../.proofkin/plan-conventions.md"))
                    .unwrap(),
                missing_docs: Vec::new(),
            }],
            ..Linked::default()
        };
        let prompt = linked.prompt_text(&crate::plan::SquadStore::default());
        for part in [
            "every review step's prompt: Make all edits first. Check once after your last edit",
            "the claims' tests and the tests of the files you changed in one `run_check` call",
            "Skip tests earlier steps already passed on files you didn't change",
        ] {
            assert!(prompt.contains(part), "{part}: {prompt}");
        }

        let offers = offered(dir.path(), "abc123", None);
        let mut node_only = checks(dir.path()).with_offers(offers);
        let told = description(&mut node_only).await;
        assert!(
            told.contains(
                "give tests (at most 20) to run: Node.js test files under tests/ (.test.cjs, \
                 .test.mjs), each with node --test. It says how each test went."
            ) && told.contains(
                "It runs no Rust tests by name here: the folder has no cargo test or cargo \
                 nextest run check with options only, which it could filter exactly."
            ) && !told.contains("Rust tests by their full names"),
            "{told}"
        );
        for test in ["shares::tests::keeps_ci_checks", "tests/api.rs"] {
            let refused = call_with(&mut node_only, json!({ "tests": [test] })).await;
            assert_eq!(refused["isError"], true, "{refused}");
            assert!(
                text_of(&refused).contains("is a Rust test, and the tool runs none here"),
                "{refused}"
            );
        }

        let mut plain = checks(dir.path());
        let tool = listed(&mut plain).await;
        let schema = &tool["inputSchema"];
        assert_eq!(
            schema["properties"]["name"]["enum"],
            json!(["lint", "test"])
        );
        assert!(schema["properties"].get("tests").is_none(), "{schema}");
        assert_eq!(schema["required"], json!(["name"]));
        let told = tool["description"].as_str().unwrap();
        assert!(
            !told.contains("changed") && !told.contains("loopback"),
            "{told}"
        );
        let refused = call(&mut plain, "changed").await;
        assert_eq!(
            text_of(&refused),
            "there is no check \"changed\"; this step's checks are: lint, test"
        );
        let refused = call_with(&mut plain, json!({ "tests": ["tests::a"] })).await;
        assert_eq!(
            text_of(&refused),
            "this tool runs only these checks: lint, test"
        );
    }

    /// Issue #2246: the tool of a CI fix of the claims offers check `claims gate`: the claims
    /// gate on the workspace's claims files, as they are now, against the tests CI ran that the
    /// worker's file lists, without running any test. It names the id CI ran a test function
    /// by when a claim cites another. It offers no check it isn't given, such as the folder's
    /// whole `test`.
    #[tokio::test]
    async fn a_fix_of_the_claims_runs_the_claims_gate_against_the_tests_ci_ran_through_the_tool() {
        let dir = tempfile::tempdir().unwrap();
        let cites = |test: &str| {
            let claim = json!({"id": "C-1", "claim": "One.", "tests": [test]});
            json!({ "claims": [claim] }).to_string()
        };
        write_files(
            dir.path(),
            &[("evidence/claims.json", &cites("lib::x::tests::t"))],
        );
        let run = crate::pulls::claims::CiTests {
            windows: false,
            tests: BTreeMap::from([("lib::x::t".to_owned(), "ok".to_owned())]),
        };
        let against = crate::pulls::claims::Against {
            runs: vec![run],
            left: Default::default(),
        };
        let file = dir.path().join("ci-tests.json");
        std::fs::write(&file, serde_json::to_vec(&against).unwrap()).unwrap();
        let offers = Offers {
            claims_tests: Some(file),
            ..Offers::default()
        };
        let mut server = Checks::new(dir.path().to_path_buf(), BTreeMap::new()).with_offers(offers);
        let tool = listed(&mut server).await;
        assert_eq!(
            tool["inputSchema"]["properties"]["name"]["enum"],
            json!(["claims gate"])
        );
        let told = tool["description"].as_str().unwrap();
        assert!(
            told.contains(
                "Check claims gate runs the claims gate on the claims files of your workspace as \
                 it is now, against the tests CI ran, without running any test"
            ),
            "{told}"
        );

        let failed = call(&mut server, "claims gate").await;
        assert_eq!(failed["isError"], true, "{failed}");
        let text = text_of(&failed);
        assert!(
            text.starts_with("check claims gate failed (exit code 1, ")
                && text.contains(
                    "- `lib::x::tests::t`, cited by `C-1`: CI ran the same test function as \
                     `lib::x::t`"
                ),
            "{text}"
        );
        write_files(dir.path(), &[("evidence/claims.json", &cites("lib::x::t"))]);
        let passed = call(&mut server, "claims gate").await;
        assert_eq!(passed["isError"], false, "{passed}");
        assert!(text_of(&passed).contains("; 8 of 10 runs left"), "{passed}");
        let refused = call(&mut server, "test").await;
        assert_eq!(
            text_of(&refused),
            "there is no check \"test\"; this step's checks are: claims gate"
        );
    }

    /// Issue #1768: named Rust tests run with the folder's test command: its check `test`, else
    /// the first by name, that runs cargo test or cargo nextest run with options only, so that
    /// the tool's exact filter is the only one. Each name runs exactly, every one even after
    /// one fails, and a tests/NAME.rs file runs as its whole target; nextest's status lines
    /// say how each test went.
    #[test]
    fn named_rust_tests_run_with_the_folders_test_command_and_an_exact_filter() {
        let folder = |checks: &[(&str, &str)]| -> BTreeMap<String, String> {
            checks
                .iter()
                .map(|(name, command)| ((*name).to_owned(), (*command).to_owned()))
                .collect()
        };
        let doc = folder(&[("doc", "cargo test --doc"), ("test", "cargo test --locked")]);
        assert_eq!(test_command(&doc), Some("cargo test --locked"));
        let suite = folder(&[
            ("lint", "cargo clippy"),
            ("suite", "cargo nextest run --locked"),
        ]);
        assert_eq!(test_command(&suite), Some("cargo nextest run --locked"));
        for command in [
            "cargo test --locked -- --test-threads=1",
            "cargo test shares",
            "cargo test -p proofkin",
            "cargo test --locked && echo done",
            "cargo test --locked > test.log",
            "RUST_LOG=debug cargo test",
            "cargo test --features \"a b\"",
            "cargo build --locked",
            "npm test",
        ] {
            assert_eq!(
                test_command(&folder(&[("test", command)])),
                None,
                "{command}"
            );
        }

        let cargo = TestCommand::parse("cargo test --locked").unwrap();
        assert_eq!(
            cargo.exact(["a::tests::b", "c"]),
            [
                "cargo",
                "test",
                "--locked",
                "--no-fail-fast",
                "--",
                "--exact",
                "a::tests::b",
                "c"
            ]
        );
        assert_eq!(
            cargo.target("api"),
            [
                "cargo",
                "test",
                "--locked",
                "--no-fail-fast",
                "--test",
                "api"
            ]
        );
        let nextest = TestCommand::parse("cargo nextest run --no-fail-fast").unwrap();
        assert_eq!(
            nextest.exact(["a::b"]),
            [
                "cargo",
                "nextest",
                "run",
                "--no-fail-fast",
                "--",
                "--exact",
                "a::b"
            ]
        );
        // Quiet, the test harness would print a dot for each test, not how it went.
        for quiet in ["cargo test -q --locked", "cargo test --quiet --locked"] {
            let command = TestCommand::parse(quiet).unwrap();
            assert_eq!(
                command.exact(["a"]),
                [
                    "cargo",
                    "test",
                    "--locked",
                    "--no-fail-fast",
                    "--",
                    "--exact",
                    "a"
                ],
                "{quiet}"
            );
        }
        let output = concat!(
            "    Starting 3 tests across 2 binaries (9 tests skipped)\n",
            "        PASS [   0.004s] fixture tests::passes\n",
            "        FAIL [   0.006s] fixture tests::fails\n",
            "--- STDOUT:              fixture tests::fails ---\n",
            "     SIGSEGV [   0.010s] fixture::api crashes\n",
            "------------\n",
            "     Summary [   0.011s] 3 tests run: 1 passed, 2 failed, 9 skipped\n",
            "        FAIL [   0.006s] fixture tests::fails\n",
        );
        let found = nextest.outcomes(output);
        assert_eq!(found.len(), 3, "{found:?}");
        assert_eq!(found["tests::passes"], Outcome::Passed);
        assert_eq!(found["tests::fails"], Outcome::Failed);
        assert_eq!(found["crashes"], Outcome::Failed);
    }

    /// Issue #1768: what a call names is checked before anything runs. A Rust test is named by
    /// its full name, a test file by its path under tests/ with /: a Node.js test file, or a
    /// file of an integration test target, which runs as its target. A name with shell
    /// characters or spaces, an option, a path outside tests/ (absolute, with `..` or a
    /// backslash), a file that isn't there, no names or more than 20 are refused, saying why,
    /// and nothing runs: no run is counted, and no shell made a file.
    #[tokio::test]
    async fn named_tests_with_shell_characters_spaces_or_paths_outside_tests_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let files = [
            "tests/app.test.cjs",
            "tests/app.test.mjs",
            "tests/api.rs",
            "tests/cli/main.rs",
            "tests/cli/args.rs",
            "tests/common/mod.rs",
            "tests/ui/pages.rs",
            "src/lib.rs",
            "app.test.cjs",
        ];
        write_files(root, &files.map(|path| (path, "")));
        // It includes a file that it also declares in a `mod` that is never built.
        let ui = "#[cfg(false)]\n#[path = \"ui/pages.rs\"]\nmod pages;\n\
                  include!(\"ui/pages.rs\");\n";
        write_files(root, &[("tests/ui.rs", ui)]);
        let rust = |name: &str| Ok(Named::Rust(name.to_owned()));
        let node = |path: &str| Ok(Named::Node(path.to_owned()));
        let target = |path: &str, target: &str| {
            Ok(Named::Target {
                path: path.to_owned(),
                target: target.to_owned(),
            })
        };
        for (item, named) in [
            (
                "shares::tests::keeps_ci_checks",
                rust("shares::tests::keeps_ci_checks"),
            ),
            ("my-crate::tests::a_1", rust("my-crate::tests::a_1")),
            ("tests/app.test.cjs", node("tests/app.test.cjs")),
            ("tests/app.test.mjs", node("tests/app.test.mjs")),
            ("tests/api.rs", target("tests/api.rs", "api")),
            ("tests/cli/main.rs", target("tests/cli/main.rs", "cli")),
            ("tests/cli/args.rs", target("tests/cli/args.rs", "cli")),
            ("tests/ui/pages.rs", target("tests/ui/pages.rs", "ui")),
        ] {
            assert_eq!(
                named_test(root, item, &mut TestTargets::default()),
                named,
                "{item}"
            );
        }

        let offers = Offers {
            named_tests: true,
            test_command: Some("cargo test --locked".to_owned()),
            ..Offers::default()
        };
        let mut server = Checks::new(root.to_path_buf(), BTreeMap::new()).with_offers(offers);
        let long = "a".repeat(MAX_NAME + 1);
        for (tests, why) in [
            (json!(["tests::a b"]), "\"tests::a b\" has a space."),
            (json!(["tests::a;reboot"]), "has ';'"),
            (json!(["tests::a&&reboot"]), "has '&'"),
            (json!(["tests::a|reboot"]), "has '|'"),
            (json!(["tests::a>pwned"]), "has '>'"),
            (json!(["$(reboot)"]), "has '$'"),
            (json!(["`reboot`"]), "has '`'"),
            (json!(["%PATH%"]), "has '%'"),
            (
                json!(["tests:a"]),
                "is neither a test's full name nor a test file's path",
            ),
            (
                json!(["tests/app.test.cjs:x.test.cjs"]),
                "is neither a test's full name nor a test file's path",
            ),
            (
                json!(["tests/--release.rs"]),
                "has a part starting with -, as an option does",
            ),
            (
                json!(["--logfile=pwned"]),
                "starts with -, as an option does",
            ),
            (json!(["tests/../src/lib.rs"]), "has a `..` segment"),
            (json!(["src/lib.rs"]), "isn't a path under tests/"),
            (json!(["app.test.cjs"]), "isn't a path under tests/"),
            (json!(["/etc/passwd"]), "is an absolute path"),
            (json!(["C:/tests/app.test.cjs"]), "is an absolute path"),
            (json!(["tests\\app.test.cjs"]), "has a backslash"),
            (
                json!(["tests/app.test.js"]),
                "isn't a .test.cjs, .test.mjs or .rs file",
            ),
            (
                json!(["tests/missing.test.cjs"]),
                "isn't a file under tests/ in your workspace",
            ),
            (json!(["tests/common/mod.rs"]), "is in no test target"),
            (json!([long]), "is longer than 256 characters"),
            (json!(["tests::passes", "tests::a b"]), "has a space"),
            (json!([]), "name at least one test"),
            (
                json!(std::iter::repeat_n("tests::a", MAX_TESTS + 1).collect::<Vec<_>>()),
                "a call may name at most 20 tests, and this one names 21",
            ),
            (json!("tests::a"), "tests must be a list of tests"),
            (json!([7]), "each test must be a name or a path, as text"),
        ] {
            let refused = call_with(&mut server, json!({ "tests": tests })).await;
            let text = text_of(&refused);
            assert_eq!(refused["isError"], true, "{tests}: {text}");
            assert!(
                text.starts_with("refused, nothing ran: ") && text.contains(why),
                "{tests}: {text}"
            );
        }
        let both = call_with(
            &mut server,
            json!({ "name": "test", "tests": ["tests::a"] }),
        )
        .await;
        assert_eq!(
            text_of(&both),
            "refused, nothing ran: give a check's name or tests, not both"
        );
        let neither = call_with(&mut server, json!({})).await;
        assert_eq!(
            text_of(&neither),
            "refused, nothing ran: give a check's name, or tests to run"
        );
        assert_eq!(server.runs, 0);
        assert!(!root.join("pwned").exists());
    }

    const FIXTURE_MANIFEST: &str =
        "[package]\nname = \"named-fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    /// A library with a unit test that passes.
    const FIXTURE_LIB: &str = "pub fn answer() -> u32 {\n    42\n}\n\n#[cfg(test)]\nmod tests {\n    \
                               #[test]\n    fn passes() {\n        assert_eq!(super::answer(), 42);\n    \
                               }\n}\n";
    /// The unit test that fails, added to [`FIXTURE_LIB`].
    const FAILING_TEST: &str = "\n    #[test]\n    fn fails() {\n        \
                                assert_eq!(super::answer(), 41, \"the answer is off\");\n    }\n}\n";
    const FIXTURE_API: &str =
        "#[test]\nfn answers() {\n    assert_eq!(named_fixture::answer(), 42);\n}\n";
    const NODE_PASSES: &str = "const test = require('node:test');\nconst assert = require('node:assert');\n\
                               test('adds', () => assert.strictEqual(1 + 1, 2));\n";
    const NODE_FAILS: &str = "const test = require('node:test');\nconst assert = require('node:assert');\n\
                              test('breaks', () => assert.strictEqual(1 + 1, 3, 'the sum is off'));\n";

    /// [`FIXTURE_LIB`] with [`FAILING_TEST`] added to its tests.
    fn with_failing_test() -> String {
        format!("{}{FAILING_TEST}", FIXTURE_LIB.strip_suffix("}\n").unwrap())
    }

    /// A Rust package that builds offline, with a unit test that passes and one that fails and
    /// an integration test file, and Node.js test files, one that passes and one that fails; a
    /// folder Cargo builds it in, apart from the one this test runs from (whose build lock
    /// Cargo may hold).
    fn named_tests_workspace() -> (tempfile::TempDir, tempfile::TempDir) {
        let (dir, target) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let lib = with_failing_test();
        write_files(
            dir.path(),
            &[
                (".cargo/config.toml", "[net]\noffline = true\n"),
                ("Cargo.toml", FIXTURE_MANIFEST),
                ("src/lib.rs", &lib),
                ("tests/api.rs", FIXTURE_API),
                ("tests/app.test.cjs", NODE_PASSES),
                ("tests/broken.test.cjs", NODE_FAILS),
            ],
        );
        (dir, target)
    }

    /// The environment that has Cargo build in `target`.
    fn cargo_target(target: &Path) -> Vec<(String, String)> {
        let target = target.to_string_lossy().into_owned();
        vec![("CARGO_TARGET_DIR".to_owned(), target)]
    }

    /// #3800: hold the real two-target build open until the server has read another
    /// request for one of its targets. The second call runs its own (different) test.
    #[tokio::test]
    async fn a_call_during_a_multi_target_build_waits_and_reuses_it() {
        let (dir, target) = named_tests_workspace();
        let root = dir.path();
        write_files(
            root,
            &[(
                "build.rs",
                r#"fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    std::fs::write("building", "").unwrap();
    while !std::path::Path::new("continue").exists() {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}"#,
            )],
        );
        let mut server = checks(root).with_offers(offered(root, "abc", Some("cargo test")));
        server.env = cargo_target(target.path());
        let slots = CheckSlots {
            home: target.path().join("home"),
            limit: std::num::NonZeroUsize::MIN,
            quick_secs: 0,
            gauge: None,
        };
        let together = slots.history(TESTS, "cargo test --lib --test api --no-run");
        let lib = slots.history(TESTS, "cargo test --lib --no-run");
        let api = slots.history(TESTS, "cargo test --test api --no-run");
        server.slots = Ok(slots);
        let (mut input, reader) = tokio::io::duplex(1);
        let (writer, output) = tokio::io::duplex(4096);
        let client = async move {
            let request = |id: u32, tests: &[&str]| {
                json!({"jsonrpc":"2.0", "id":id, "method":"tools/call",
                       "params":{"name":TOOL, "arguments":{"tests":tests}}})
            };
            send(&mut input, request(1, &["api::answers", "lib::passes"])).await;
            while !root.join("building").exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            send(&mut input, request(2, &["lib::fails"])).await;
            // With a one-byte pipe this can't complete until the second newline was read.
            input.write_all(b" ").await.unwrap();
            std::fs::write(root.join("continue"), "").unwrap();
            let mut replies = BufReader::new(output).lines();
            for id in 1..=2 {
                let line = replies.next_line().await.unwrap().unwrap();
                let reply: Value = serde_json::from_str(&line).unwrap();
                assert_eq!(reply["id"], id, "{reply}");
                let result = &reply["result"];
                let text = text_of(result);
                assert_eq!(result["isError"], id == 2, "{text}");
                assert!(
                    text.contains("built in ") && text.contains("; ran in "),
                    "{text}"
                );
                if id == 1 {
                    assert!(text.contains("`api::answers`: passed"), "{text}");
                    assert!(text.contains("`lib::passes`: passed"), "{text}");
                    let build = together.typical_millis().expect("one combined build");
                    assert!(build > 0 && !text.contains("built in 0.0 s;"), "{text}");
                } else {
                    assert!(
                        text.contains("for this task's build and reused its result"),
                        "{text}"
                    );
                    assert!(text.contains("`lib::fails`: failed"), "{text}");
                    assert!(text.contains("8 of 10 runs left"), "{text}");
                    assert_eq!(lib.typical_millis(), None, "{text}");
                    assert_eq!(api.typical_millis(), None, "{text}");
                }
            }
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(180), async {
            tokio::join!(serve_on(reader, writer, server), client)
        })
        .await
        .expect("the build and both calls finish");
        result.unwrap();
    }

    /// Issue #1768: the tests a model names run and the answer says how each went: a Rust test
    /// by its full name with the folder's test command and an exact filter, a tests/NAME.rs
    /// file as its target, and a Node.js test file with node --test. A call passes only when
    /// each test passes: one that fails, or a name no test has, fails it, and the answer shows
    /// what the failed runs printed.
    #[tokio::test]
    async fn named_rust_tests_and_node_test_files_run_and_say_how_each_went() {
        let (dir, target) = named_tests_workspace();
        let offers = Offers {
            named_tests: true,
            test_command: Some("cargo test".to_owned()),
            ..Offers::default()
        };
        let mut server = Checks::new(dir.path().to_path_buf(), BTreeMap::new()).with_offers(offers);
        server.env = cargo_target(target.path());

        let tests = ["tests::passes", "tests/api.rs", "tests/app.test.cjs"];
        let passed = call_with(&mut server, json!({ "tests": tests })).await;
        let text = text_of(&passed);
        assert_eq!(passed["isError"], false, "{text}");
        assert!(
            text.starts_with("tests passed (3 runs, ") && text.contains("; 9 of 10 runs left\n"),
            "{text}"
        );
        for test in tests {
            assert!(
                text.contains(&format!("\n- `{test}`: passed\n")),
                "{test}: {text}"
            );
        }

        let tests = [
            "tests::fails",
            "tests::passes",
            "tests::missing",
            "tests/broken.test.cjs",
        ];
        let failed = call_with(&mut server, json!({ "tests": tests })).await;
        let text = text_of(&failed);
        assert_eq!(failed["isError"], true, "{text}");
        assert!(
            text.starts_with("tests failed (2 runs, ") && text.contains("; 8 of 10 runs left\n"),
            "{text}"
        );
        for said in [
            "\n- `tests::fails`: failed\n",
            "\n- `tests::passes`: passed\n",
            "\n- `tests::missing`: not found: no test has this name\n",
            "\n- `tests/broken.test.cjs`: failed\n",
            "\n$ cargo test --no-fail-fast -- --exact tests::fails tests::passes tests::missing\n",
            "the answer is off",
            "\n$ node --test tests/broken.test.cjs\n",
            "the sum is off",
        ] {
            assert!(text.contains(said), "{said}: {text}");
        }
    }

    /// Only a feature, which is off, decides which target loads the file: it runs as the one whose
    /// harness lists its tests, also where the first has one of the same name from another file,
    /// and is refused where none does, rather than passing with none of its tests run.
    #[tokio::test]
    async fn a_named_file_runs_as_the_target_whose_harness_has_its_tests() {
        let (dir, target) = named_tests_workspace();
        let root = dir.path();
        let (on, off) = (
            "#[cfg(feature = \"legacy\")]\n",
            "#[cfg(not(feature = \"legacy\"))]\n",
        );
        let load = |file: &str| format!("#[path = \"common/{file}.rs\"]\nmod pages;\n");
        let legacy = load("legacy");
        let manifest = format!("{FIXTURE_MANIFEST}\n[features]\nlegacy = []\n");
        let (enabled, disabled) = (format!("{on}{legacy}"), format!("{off}{legacy}"));
        write_files(
            root,
            &[
                ("Cargo.toml", &manifest),
                ("tests/a.rs", &enabled),
                ("tests/b.rs", &disabled),
                ("tests/common/current.rs", "#[test]\nfn loads() {}\n"),
                (
                    "tests/common/legacy.rs",
                    "#[test]\nfn loads() { panic!(\"legacy is off\") }\n",
                ),
            ],
        );
        let offers = Offers {
            named_tests: true,
            test_command: Some("cargo test".to_owned()),
            ..Offers::default()
        };
        let mut server = Checks::new(root.to_path_buf(), BTreeMap::new()).with_offers(offers);
        server.env = cargo_target(target.path());
        let file = "tests/common/legacy.rs";
        let same_name = format!("{off}{}{enabled}", load("current"));
        for a in [&enabled, &same_name] {
            write_files(root, &[("tests/a.rs", a)]);
            let failed = call_with(&mut server, json!({ "tests": [file] })).await;
            let text = text_of(&failed);
            assert_eq!(failed["isError"], true, "{text}");
            for said in [
                format!("\n- `{file}`: failed\n"),
                "\n$ cargo test --no-fail-fast --test b\n".to_owned(),
                "legacy is off".to_owned(),
            ] {
                assert!(text.contains(&said), "{said}: {text}");
            }
        }
        let looped = call_with(&mut server, json!({ "tests": [file], "repeat": 2 })).await;
        let text = text_of(&looped);
        assert!(
            text.contains("2 of 2 runs, 0 passed, 2 failed") && text.contains("legacy is off"),
            "{text}"
        );

        write_files(root, &[("tests/a.rs", &enabled), ("tests/b.rs", &enabled)]);
        let refused = call_with(&mut server, json!({ "tests": [file] })).await;
        let text = text_of(&refused);
        assert_eq!(refused["isError"], true, "{text}");
        assert!(
            text.contains("refused: no test target that may load it lists its tests (a, b)"),
            "{text}"
        );

        // Nextest's runs list nothing first: what one ran tells.
        let nextest = TestCommand::parse("cargo nextest run");
        let named = named_test(root, file, &mut TestTargets::default()).unwrap();
        let ran = |name: &str| format!("PASS [   0.004s] named-fixture::b {name}\n");
        assert!(named.ran_in(nextest.as_ref(), &ran("pages::loads")));
        assert!(!named.ran_in(nextest.as_ref(), &ran("answers")));
    }

    /// Issue #1768: check changed runs through the tool on the workspace as it is now, as the
    /// runtime runs it after the model, from the commit the task started from: a test the
    /// change adds that fails fails it, naming the test.
    #[tokio::test]
    async fn check_changed_runs_through_the_tool_on_the_workspace_as_it_is_now() {
        let (repo, target) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dir = repo.path();
        write_files(
            dir,
            &[
                (".cargo/config.toml", "[net]\noffline = true\n"),
                (".gitignore", "/target\nCargo.lock\n"),
                ("Cargo.toml", FIXTURE_MANIFEST),
                ("src/lib.rs", FIXTURE_LIB),
            ],
        );
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .output()
                .unwrap();
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success(), "git {args:?}: {err}");
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        git(&["init", "-q"]);
        git(&["config", "core.autocrlf", "false"]);
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "start"]);
        let base = git(&["rev-parse", "HEAD"]);
        // The model's work so far adds a test that fails.
        std::fs::write(dir.join("src/lib.rs"), with_failing_test()).unwrap();

        let mut server =
            Checks::new(dir.to_path_buf(), BTreeMap::new()).with_offers(offered(dir, &base, None));
        server.env = cargo_target(target.path());
        let failed = call(&mut server, "changed").await;
        let text = text_of(&failed);
        assert_eq!(failed["isError"], true, "{text}");
        assert!(
            text.starts_with("check changed failed (exit code 1, ")
                && text.contains("; 9 of 10 runs left\n\n"),
            "{text}"
        );
        assert!(text.contains("Failed: `tests::fails`."), "{text}");
        assert!(
            text.contains("built in ") && text.contains("; ran in "),
            "{text}"
        );

        // Only an actual changed run, on the same base and under the same CI policy.
        std::fs::write(
            dir.join("src/lib.rs"),
            FIXTURE_LIB.replace("42\n", "40 + 2\n"),
        )
        .unwrap();
        let runs = TaskRuns::in_folder(target.path()).unwrap();
        runs.record_checks();
        server = server.counting_in(runs.0.clone());
        server.env.clear();
        let start = offered(dir, &base, Some("cargo test"));
        server = server.with_offers(start.clone());
        let start = start.start().unwrap();
        let changed = || ToolCheck::Changed(&start, false);
        let named = call_with(&mut server, json!({"tests": ["lib::passes"]})).await;
        assert_eq!(named["isError"], false, "{named}");
        assert!(runs.reuse(dir, changed()).await.is_none());
        let passed = call(&mut server, CHANGED).await;
        assert_eq!(passed["isError"], false, "{passed}");
        let reused = runs.reuse(dir, changed()).await.unwrap();
        assert!(
            reused.passed && reused.output.contains("`tests::passes`"),
            "{reused:?}"
        );
        let ci = || ToolCheck::Changed(&start, true);
        assert!(runs.reuse(dir, ci()).await.is_none());
        let moved = Start {
            commit: "another",
            ..start
        };
        assert!(
            runs.reuse(dir, ToolCheck::Changed(&moved, false))
                .await
                .is_none()
        );
        server.offers.changed_ci = true;
        let home = tempfile::tempdir().unwrap();
        server.slots = Ok(slots_with_times(home.path(), dir, &[("tests::passes", 11)]).await);
        let deferred = call(&mut server, CHANGED).await;
        assert!(text_of(&deferred).contains("left to CI:"), "{deferred}");
        assert!(runs.reuse(dir, ci()).await.is_none());
    }

    /// Check slots of the Proofkin home `home`, which has recorded that these tests of the
    /// library in the folder `dir` took so many minutes.
    async fn slots_with_times(home: &Path, dir: &Path, tests: &[(&str, u64)]) -> CheckSlots {
        let tests: Vec<(&str, &str, u64)> = tests
            .iter()
            .map(|(name, minutes)| ("src/lib.rs", *name, minutes * 60_000))
            .collect();
        let run = crate::check_history::testing::tests_took(&tests);
        let folder = crate::changed_tests::times_folder(dir).await;
        crate::check_history::TestTimes::record(home, &folder, run, |_| true).unwrap();
        CheckSlots {
            home: home.to_path_buf(),
            limit: std::num::NonZeroUsize::MIN,
            quick_secs: 0,
            gauge: None,
        }
    }

    /// Runs git with `args` in `dir`, as a test's author, and what it printed.
    fn git_at(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "git {args:?}: {err}");
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    /// Commits the files of folder `dir` to a new Git repository there, and returns the commit.
    fn committed(dir: &Path) -> String {
        git_at(dir, &["init", "-q"]);
        git_at(dir, &["config", "core.autocrlf", "false"]);
        git_at(dir, &["add", "-A"]);
        git_at(dir, &["commit", "-q", "-m", "start"]);
        git_at(dir, &["rev-parse", "HEAD"])
    }

    pub(crate) fn step_tool(
        dir: &Path,
        home: &Path,
        commands: BTreeMap<String, String>,
    ) -> (TaskRuns, Checks) {
        let base = committed(dir);
        let runs = TaskRuns::in_folder(home).unwrap();
        runs.record_checks();
        let server = Checks::new(dir.to_owned(), commands)
            .counting_in(runs.0.clone())
            .with_offers(offered(dir, &base, None));
        (runs, server)
    }

    #[tokio::test]
    async fn a_check_in_a_package_is_not_reused_after_a_workspace_edit() {
        let repo = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let package = repo.path().join("package");
        write_files(repo.path(), &[("package/file", "a"), ("shared", "b")]);
        committed(repo.path());
        let runs = TaskRuns::in_folder(home.path()).unwrap();
        runs.record_checks();
        let mut server = checks(&package).counting_in(runs.0.clone());
        assert_eq!(call(&mut server, "test").await["isError"], false);
        let check = || ToolCheck::Command("test", &server.checks["test"], None);
        assert!(runs.reuse(&package, check()).await.is_some());
        std::fs::write(repo.path().join("shared"), "c").unwrap();
        assert!(runs.reuse(&package, check()).await.is_none());
    }

    /// The model's run of a change's browser tests is told the commit the step started from, as
    /// the runtime's is, and no other check is. The runtime takes its pass for its own only when
    /// both started from the same commit.
    #[tokio::test]
    async fn the_tools_e2e_run_is_told_the_steps_start_and_reused_only_for_that_start() {
        let repo = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let dir = repo.path();
        let says = "console.log(`base ${process.env.E2E_BASE ?? \"none\"}`);\n";
        write_files(dir, &[("e2e-changed.mjs", says), ("other.mjs", says)]);
        let command = "node e2e-changed.mjs";
        let commands = BTreeMap::from([
            ("e2e".to_owned(), command.to_owned()),
            ("other".to_owned(), "node other.mjs".to_owned()),
        ]);
        let (runs, mut tool) = step_tool(dir, home.path(), commands);
        tool.offers.step_base = Some("abc123".into());
        let ran = call(&mut tool, "e2e").await;
        assert!(text_of(&ran).contains("\n\nbase abc123"), "{ran}");
        let other = call(&mut tool, "other").await;
        assert!(text_of(&other).contains("\n\nbase none"), "{other}");

        let from = |start| runs.reuse(dir, ToolCheck::Command("e2e", command, start));
        assert!(from(Some("abc123")).await.is_some());
        assert!(from(Some("def456")).await.is_none());
        assert!(from(None).await.is_none());
    }

    /// Issue #5195: one browser spec the model names waits for the machine's one check slot, as
    /// the check does, and its pass never stands in for the check's: that one runs every spec of
    /// the change. It is called with the arguments the step's instructions give.
    #[tokio::test]
    async fn a_named_spec_takes_a_check_slot_and_never_stands_in_for_the_check() {
        let repo = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let dir = repo.path();
        let script = r#"import fs from "node:fs";
fs.writeFileSync("started", "");
const tests = [{ status: "expected", results: [{ status: "passed" }] }];
const suites = [{ file: "one.spec.mjs", specs: [{ title: "opens", tests }] }];
const report = process.env.PLAYWRIGHT_JSON_OUTPUT_FILE;
if (report) fs.writeFileSync(report, JSON.stringify({ suites }));
console.log(`base ${process.env.E2E_BASE}, only ${process.env.E2E_ONLY}`);
"#;
        write_files(
            dir,
            &[
                (".gitignore", "started\n"),
                ("scripts/e2e-changed.mjs", script),
                ("e2e/tests/one.spec.mjs", ""),
            ],
        );
        let command = "node scripts/e2e-changed.mjs";
        let commands = BTreeMap::from([("e2e".to_owned(), command.to_owned())]);
        let (runs, mut tool) = step_tool(dir, home.path(), commands);
        tool.offers.step_base = Some("abc123".into());
        let slots = || CheckSlots {
            home: home.path().to_path_buf(),
            limit: std::num::NonZeroUsize::MIN,
            quick_secs: 30,
            gauge: None,
        };
        tool.slots = Ok(slots());
        let held = slots().acquire(|_| panic!("the slot is free")).await;
        let held = held.unwrap();
        let file = phase_file(&runs.0);
        let started = dir.join("started");
        let waits = async {
            while !phase(&file).is_some_and(|phase| phase.waiting) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let early = started.exists();
            drop(held);
            early
        };
        let note = crate::plan::checks_note(&["e2e".to_owned()]);
        let said = note.split('`').find(|part| part.starts_with('{')).unwrap();
        let arguments = serde_json::from_str(&said.replace("NAME", "one")).unwrap();
        let (ran, early) = tokio::join!(call_with(&mut tool, arguments), waits);
        assert!(!early, "it ran without the slot");
        let text = text_of(&ran);
        assert_eq!(ran["isError"], false, "{text}");
        assert!(
            text.starts_with("check e2e on one.spec.mjs passed (exit code 0, ")
                && text.contains(" s for a check slot on this machine); 9 of 10 runs left\n\n")
                && text.contains("Tests passed: 1 passed."),
            "{text}"
        );

        let check = || ToolCheck::Command("e2e", command, Some("abc123"));
        assert!(runs.reuse(dir, check()).await.is_none());
        // Without spec the check runs as before, and its pass counts.
        let whole = call(&mut tool, "e2e").await;
        assert!(
            text_of(&whole).ends_with("\n\nbase abc123, only undefined"),
            "{whole}"
        );
        assert!(runs.reuse(dir, check()).await.is_some());
    }

    /// Cargo aliases outside the checkout stand in for two versions of the test runner, so
    /// the test needs no cargo-nextest: Cargo, rustc and the checkout stay the same.
    #[tokio::test]
    async fn another_nextest_changes_the_fingerprint_of_only_the_checks_that_run_it() {
        let outside = tempfile::tempdir().unwrap();
        let repo = outside.path().join("repo");
        write_files(&repo, &[("file", "a")]);
        committed(&repo);
        let snapshots = async |runner: &str| {
            let alias = format!("[alias]\nnextest = \"{runner}\"\n");
            write_files(outside.path(), &[(".cargo/config.toml", &alias)]);
            let of = async |command| {
                ToolCheck::Command("test", command, None)
                    .snapshot(outside.path(), &repo)
                    .await
            };
            (of("cargo nextest run").await, of("cargo test").await)
        };
        let (nextest, test) = snapshots("fmt").await;
        assert!(nextest.is_some() && test.is_some());
        assert_eq!(snapshots("fmt").await, (nextest.clone(), test.clone()));
        let (other_nextest, same_test) = snapshots("clippy").await;
        assert!(other_nextest.is_some());
        assert_ne!(other_nextest, nextest);
        assert_eq!(same_test, test);
        // A runner that can't say its version is never taken for the same one.
        assert_eq!(snapshots("no-such-runner").await, (None, test));
    }

    /// Issue #2790: a worker gives the tool of a task whose work goes to a pull request whose CI
    /// runs the tests what its check changed needs to choose the tests as the runtime's does:
    /// for the same change, both select the same tests, and both run them, or both leave them
    /// to that CI, from the test times this worker recorded. The tool's answer then says what
    /// the runtime's check says.
    #[tokio::test]
    async fn the_tool_and_the_runtime_choose_the_same_changed_tests_and_leave_the_same_to_ci() {
        let (repo, target) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dir = repo.path();
        let units = |n: usize| {
            let tests: String = (0..n)
                .map(|i| format!("#[test]\nfn t{i}() {{}}\n"))
                .collect();
            format!("pub fn x() {{}}\n#[cfg(test)]\nmod tests {{\n{tests}}}\n")
        };
        // A suite of 6 tests, 4 of them in src/b.rs.
        write_files(
            dir,
            &[
                (".cargo/config.toml", "[net]\noffline = true\n"),
                (".gitignore", "/target\nCargo.lock\n"),
                ("Cargo.toml", FIXTURE_MANIFEST),
                ("src/lib.rs", "mod a;\nmod b;\n"),
                ("src/a.rs", &units(2)),
                ("src/b.rs", &units(4)),
            ],
        );
        let base = committed(dir);
        std::fs::write(
            dir.join("src/b.rs"),
            units(4).replace("pub fn x() {}", "pub fn x() { }"),
        )
        .unwrap();
        let changes = crate::changed_tests::changes(dir, &base).await.unwrap();

        let folder = BTreeMap::from([
            ("lint".to_owned(), "cargo clippy".to_owned()),
            ("test".to_owned(), "cargo test --locked".to_owned()),
        ]);
        let start = Some((base.as_str(), Path::new("")));
        let mut offers = Offers::full_access(start, dir, &dir.join("co"), &folder);
        assert!(!offers.changed_ci);
        offers.leave_to_ci();
        // As `proofkin task-checks` reads it back from its arguments.
        #[derive(clap::Parser)]
        struct TaskChecks {
            #[command(flatten)]
            offers: Offers,
        }
        let args = std::iter::once("task-checks".to_owned()).chain(offers.args());
        let offers = <TaskChecks as clap::Parser>::try_parse_from(args)
            .unwrap()
            .offers;
        assert!(offers.changed_ci);

        let threads = crate::changed_tests::test_threads(&[]);
        for (minutes, left) in [(11, true), (0, false)] {
            let home = tempfile::tempdir().unwrap();
            let names: Vec<String> = (0..4).map(|i| format!("b::tests::t{i}")).collect();
            let tests: Vec<(&str, u64)> = names.iter().map(|n| (n.as_str(), minutes)).collect();
            let slots = slots_with_times(home.path(), dir, &tests).await;
            let folder = crate::changed_tests::times_folder(dir).await;
            let ci = crate::changed_tests::PullRequestCi {
                times: crate::check_history::TestTimes::load(home.path(), &folder),
                threads,
            };
            let choice = crate::changed_tests::choose(dir, &changes, Some(&ci));
            assert_eq!(choice.selection.tests.len(), 4);
            assert_eq!(choice.left_to_ci.is_some(), left, "{choice:?}");

            let env = cargo_target(target.path());
            let (runtime, _) = crate::changed_tests::run_reporting(
                Ok(&slots),
                dir,
                offers.start(),
                true,
                RUN_TIMEOUT,
                &env,
                &mut Builds::default(),
                |_| {},
            )
            .await;
            assert!(runtime.passed, "{}", runtime.output);
            let expected = choice
                .left_to_ci
                .unwrap_or_else(|| "Ran the 4 tests".into());
            assert!(runtime.output.starts_with(&expected), "{}", runtime.output);

            let mut server =
                Checks::new(dir.to_path_buf(), BTreeMap::new()).with_offers(offers.clone());
            server.slots = Ok(slots);
            server.env = env;
            let ran = call(&mut server, "changed").await;
            let text = text_of(&ran);
            assert_eq!(ran["isError"], false, "{text}");
            assert!(
                text.starts_with("check changed passed (exit code 0, ")
                    && text.contains(&runtime.output),
                "{text}"
            );
        }
    }

    /// Issue #2790: a run of check changed through the tool that couldn't run a test it
    /// selected by name names that test, and says it ran a subset, never plainly that it passed.
    #[tokio::test]
    async fn the_tools_changed_run_names_each_test_it_skipped_and_says_it_ran_a_subset() {
        let (repo, target) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dir = repo.path();
        write_files(
            dir,
            &[
                (".cargo/config.toml", "[net]\noffline = true\n"),
                (".gitignore", "/target\nCargo.lock\n"),
                ("Cargo.toml", FIXTURE_MANIFEST),
                ("src/lib.rs", FIXTURE_LIB),
            ],
        );
        let base = committed(dir);
        // The work adds a test the build leaves out, so no target lists it by its name.
        let hidden = "\n    #[cfg(any())]\n    #[test]\n    fn never_built() {}\n}\n";
        let lib = format!("{}{hidden}", FIXTURE_LIB.strip_suffix("}\n").unwrap());
        std::fs::write(dir.join("src/lib.rs"), lib).unwrap();

        let mut server =
            Checks::new(dir.to_path_buf(), BTreeMap::new()).with_offers(offered(dir, &base, None));
        server.env = cargo_target(target.path());
        let ran = call(&mut server, "changed").await;
        let text = text_of(&ran);
        assert_eq!(ran["isError"], false, "{text}");
        assert!(
            text.starts_with("check changed passed (exit code 0, ")
                && text.contains(", but ran a subset: ")
                && text.contains(" it selected, as it couldn't run 1 by name; 9 of 10 runs left"),
            "{text}"
        );
        assert!(
            text.ends_with(
                "It ran a subset, so it passed or failed on the tests it ran alone.\nNot run, as \
                 it couldn't find them by name in their targets: `tests::never_built`."
            ),
            "{text}"
        );
    }

    /// Issue #1768: every call counts against the task's budget of runs, named tests and check
    /// changed too, and once it is used up the tool refuses each of them with a message.
    #[tokio::test]
    async fn the_budget_of_calls_stops_named_tests_and_check_changed_too() {
        let dir = tempfile::tempdir().unwrap();
        write_files(dir.path(), &[("tests/app.test.cjs", NODE_PASSES)]);
        let mut server = checks(dir.path()).with_offers(offered(dir.path(), "abc123", None));
        for _ in 1..MAX_RUNS {
            call(&mut server, "test").await;
        }
        let tests = json!({ "tests": ["tests/app.test.cjs"] });
        let last = call_with(&mut server, tests.clone()).await;
        assert!(text_of(&last).contains("; 0 of 10 runs left\n"), "{last}");
        for arguments in [
            tests,
            json!({ "name": "changed" }),
            json!({ "name": "test" }),
        ] {
            let spent = call_with(&mut server, arguments).await;
            assert_eq!(spent["isError"], true, "{spent}");
            assert!(
                text_of(&spent).starts_with(
                    "you ran checks 10 times already, the most a task may: finish your work"
                ),
                "{spent}"
            );
        }
        assert_eq!(server.runs, MAX_RUNS);
    }

    /// Issue #1768: the budget the tool states is the task's, not each model run's. A worker
    /// has the server count its runs in a file of the task's ([`TaskRuns`]), so the server a
    /// later model run of the task starts (its next attempt) has only the runs the earlier ones
    /// left; a refused call isn't one. Another task counts its own, and a task's file goes when
    /// the task ends.
    #[tokio::test]
    async fn the_budget_of_runs_is_the_tasks_across_its_model_runs() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("task-checks");
        let runs = TaskRuns::in_folder(&folder).unwrap();
        let test = [("test".to_owned(), "echo all good".to_owned())];
        let program = Path::new("/opt/proofkin");
        let mut started = server(program, dir.path(), &test, None, &Offers::default()).unwrap();
        runs.count_in(&mut started).unwrap();
        let told = &started.args[started.args.len() - 2..];
        assert_eq!(told[0], RUNS_FILE_ARG);
        let path = PathBuf::from(&told[1]);
        assert!(path.starts_with(&folder), "{}", path.display());

        let mut first = checks(dir.path()).counting_in(path.clone());
        for _ in 0..6 {
            call(&mut first, "test").await;
        }
        call(&mut first, "deploy").await;
        drop(first);
        let mut next = checks(dir.path()).counting_in(path.clone());
        let text = text_of(&call(&mut next, "test").await).to_owned();
        assert!(text.contains("; 3 of 10 runs left\n\n"), "{text}");
        for _ in 0..3 {
            call(&mut next, "test").await;
        }
        let spent = call(&mut next, "test").await;
        assert!(
            text_of(&spent).starts_with("you ran checks 10 times already"),
            "{spent}"
        );

        let other = TaskRuns::in_folder(&folder).unwrap();
        let mut theirs = checks(dir.path()).counting_in(other.0.clone());
        let text = text_of(&call(&mut theirs, "test").await).to_owned();
        assert!(text.contains("; 9 of 10 runs left\n\n"), "{text}");
        assert!(path.is_file());
        drop(runs);
        assert!(!path.exists());
    }

    /// #4360: while a call waits for a check slot, and once it runs, its server says so in the
    /// file the worker reads, so that the wait isn't taken for a silent model. The file goes
    /// with the call. The next call's phases go on from its last one, so that a call queued
    /// behind another tells its own run from that one's.
    #[tokio::test]
    async fn a_call_says_whether_it_waits_for_a_check_slot_or_runs() {
        let dir = tempfile::tempdir().unwrap();
        let runs = TaskRuns::in_folder(&dir.path().join("task-checks")).unwrap();
        let program = Path::new("/opt/proofkin");
        let test = [("test".to_owned(), "echo all good".to_owned())];
        let mut started = server(program, dir.path(), &test, None, &Offers::default()).unwrap();
        assert_eq!(phases_of(&started), None);
        runs.count_in(&mut started).unwrap();
        let file = phases_of(&started).unwrap();
        // A server that was killed in a call left its phase.
        std::fs::write(&file, "7 wait").unwrap();
        let mut server = checks(dir.path()).counting_in(runs.0.clone());
        assert_eq!(phase(&file), None);

        let slots = || CheckSlots {
            home: dir.path().join("home"),
            limit: std::num::NonZeroUsize::MIN,
            quick_secs: 0,
            gauge: None,
        };
        server.slots = Ok(slots());
        let print = if cfg!(windows) { "type" } else { "cat" };
        server
            .checks
            .insert("phase".into(), format!("{print} \"{}\"", file.display()));
        let held = slots().acquire(|_| panic!("the slot is free")).await;
        let held = held.unwrap();
        let waits = async {
            while phase(&file).is_none() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let seen = phase(&file);
            drop(held);
            seen
        };
        let (ran, seen) = tokio::join!(call(&mut server, "phase"), waits);
        let waiting = CallPhase {
            number: 1,
            waiting: true,
        };
        assert_eq!(seen, Some(waiting));
        assert!(text_of(&ran).ends_with("2 run"), "{ran}");
        assert_eq!(phase(&file), None);
        let next = call(&mut server, "phase").await;
        assert!(text_of(&next).ends_with("3 run"), "{next}");
    }
}
