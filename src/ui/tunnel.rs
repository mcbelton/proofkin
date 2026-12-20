//! Remote access to the web UI through a private Microsoft Dev Tunnel (#1090): the Remote
//! access card on the Settings page and `proofkin ui tunnel`. With the devtunnel CLI the owner
//! installed and signed in to, the agent sets up a private tunnel (never anonymous) whose port
//! forwards the web UI's port with the `Host` and `Origin` headers unchanged, allows its host
//! with a GitHub sign-in (see [`super::hosts`]), hosts it as a child process it restarts after a
//! crash, checks it end to end (the page, the API's sign-in, MCP refused and a live stream that
//! carries an event), replaces it when the relay wedged its port (#1080), and removes it.
//!
//! Every action answers only this computer (at 127.0.0.1 with the agent's link), never a
//! request through an allowed host. The connect token a check uses stays in memory: it is
//! never logged, saved or shown.

use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use axum::extract::{Query, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::sync::Notify;
use tokio::task::AbortHandle;

use super::cached::{Cached, STATE_AT_MS, STATE_REFRESHING, Snapshot};
use super::sessions::GithubSession;
use super::{ApiError, AppState, Shared, hosts, internal, now_ms};
use crate::profile::{Profile, UiTunnel};

/// How often a hosted tunnel is checked.
const CHECK_EVERY: Duration = Duration::from_secs(600);
/// How long Start waits for `devtunnel host` to say it accepts connections before it checks.
const READY_WAIT: Duration = Duration::from_secs(20);
/// How long the check waits for the live stream to open, and then for its event.
const STREAM_WAIT: Duration = Duration::from_secs(10);
/// How long a devtunnel command (other than `host`) may take.
const CLI_WAIT: Duration = Duration::from_secs(60);
/// How long an action waits for another one to end.
const BUSY_WAIT: Duration = Duration::from_secs(90);
/// How long what `devtunnel user show` said is answered before a request refreshes it.
const READY_MAX_AGE: Duration = Duration::from_secs(60);
const SIGN_IN: &str = "devtunnel user login -g";
const DOCS: &str = "https://aka.ms/devtunnels/cli";
const READY_LINE: &str = "Ready to accept connections";
const HERE_ONLY: &str = "Remote access is set up only on this computer: open the web UI at \
                         127.0.0.1 with the agent's link (proofkin open), never through a tunnel \
                         host.";
/// The check's parts, in order: name and what it shows.
const PARTS: [(&str, &str); 4] = [
    ("page", "The page loads"),
    ("sign-in", "The API asks for a sign-in"),
    ("mcp", "MCP is refused"),
    ("stream", "A live stream carries an event"),
];

/// Why a devtunnel command gave no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum CliError {
    /// The devtunnel CLI isn't installed.
    Missing,
    Failed(String),
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CliError::Missing => write!(
                f,
                "the devtunnel CLI isn't installed: install it with {} (see {DOCS})",
                install_command()
            ),
            CliError::Failed(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for CliError {}

/// The devtunnel CLI.
pub(super) trait Cli: Send + Sync {
    /// Runs `devtunnel ARGS` to its end: what it printed.
    fn run(&self, args: &[&str]) -> Result<String, CliError>;
}

/// The devtunnel CLI on this computer: `PROOFKIN_DEVTUNNEL`, or `devtunnel` on the PATH.
struct SystemCli {
    program: OsString,
}

impl Cli for SystemCli {
    fn run(&self, args: &[&str]) -> Result<String, CliError> {
        let what = args.first().copied().unwrap_or_default();
        let mut child = std::process::Command::new(&self.program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => CliError::Missing,
                _ => CliError::Failed(format!("could not run devtunnel: {e}")),
            })?;
        let out = read_all(child.stdout.take());
        let err = read_all(child.stderr.take());
        let deadline = Instant::now() + CLI_WAIT;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(CliError::Failed(format!(
                        "devtunnel {what} didn't finish in {} s",
                        CLI_WAIT.as_secs()
                    )));
                }
                Err(e) => return Err(CliError::Failed(format!("waiting for devtunnel: {e}"))),
            }
        };
        let out = out.join().unwrap_or_default();
        let err = err.join().unwrap_or_default();
        if status.success() {
            return Ok(out);
        }
        // What `token` prints is never shown, even when it fails.
        let said = if err.trim().is_empty() && what != "token" {
            out.trim()
        } else {
            err.trim()
        };
        Err(CliError::Failed(format!(
            "devtunnel {what} failed ({status}){}",
            if said.is_empty() {
                String::new()
            } else {
                format!(": {}", last_lines(said))
            }
        )))
    }
}

fn read_all<R: Read + Send + 'static>(pipe: Option<R>) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

/// The last few lines of a command's output, on one line.
fn last_lines(text: &str) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    lines[lines.len().saturating_sub(3)..].join(" ")
}

/// How to install the devtunnel CLI on this computer.
fn install_command() -> &'static str {
    if cfg!(windows) {
        "winget install Microsoft.devtunnel"
    } else if cfg!(target_os = "macos") {
        "brew install --cask devtunnel"
    } else {
        "curl -sL https://aka.ms/DevTunnelCliInstall | bash"
    }
}

/// Whether the devtunnel CLI is installed and signed in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Ready {
    NotInstalled,
    /// Not signed in, and why if the CLI said more than that.
    SignedOut(String),
    /// Signed in, as this account.
    SignedIn(String),
}

/// What `devtunnel user show` says.
pub(super) fn readiness(cli: &dyn Cli) -> Ready {
    match cli.run(&["user", "show"]) {
        Err(CliError::Missing) => Ready::NotInstalled,
        Ok(out) => signed_in_as(&out).map_or(Ready::SignedOut(String::new()), Ready::SignedIn),
        Err(CliError::Failed(why)) => {
            signed_in_as(&why).map_or(Ready::SignedOut(why), Ready::SignedIn)
        }
    }
}

/// The account in "Logged in as alice using GitHub.", if the output says one.
fn signed_in_as(out: &str) -> Option<String> {
    const SAYS: &str = "logged in as ";
    out.lines().find_map(|line| {
        let at = line.to_ascii_lowercase().find(SAYS)?;
        let rest = line[at + SAYS.len()..].trim();
        let login = rest.split(" using").next().unwrap_or(rest);
        Some(login.trim().trim_end_matches('.').to_owned())
    })
}

/// The value of the line `name: value` (or `name   : value`) in a command's output.
fn field(out: &str, name: &str) -> Option<String> {
    out.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        let value = value.trim();
        (key.trim().eq_ignore_ascii_case(name) && !value.is_empty()).then(|| value.to_owned())
    })
}

fn valid_id(id: &str) -> bool {
    (1..=100).contains(&id.len())
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
}

/// Makes a private tunnel (never `--allow-anonymous`) whose port forwards `port` over HTTP with
/// the `Host` and `Origin` headers unchanged: its ID and host. A tunnel made but not finished
/// is deleted.
pub(super) fn create(cli: &dyn Cli, port: u16) -> Result<(String, String), CliError> {
    let out = cli.run(&["create"])?;
    let id = field(&out, "Tunnel ID")
        .filter(|id| valid_id(id))
        .ok_or_else(|| {
            CliError::Failed(format!(
                "devtunnel create didn't say the new tunnel's ID; it said: {}",
                last_lines(&out)
            ))
        })?;
    let port_text = port.to_string();
    let made = cli
        .run(&[
            "port",
            "create",
            &id,
            "-p",
            &port_text,
            "--protocol",
            "http",
            "--host-header",
            "unchanged",
            "--origin-header",
            "unchanged",
        ])
        .and_then(|_| cli.run(&["show", &id]))
        .and_then(|shown| {
            tunnel_host(&shown, &id, port).ok_or_else(|| {
                CliError::Failed(format!(
                    "devtunnel show {id} didn't say the address of port {port}"
                ))
            })
        });
    match made {
        Ok(host) => Ok((id, host)),
        Err(e) => {
            let _ = delete(cli, &id);
            Err(e)
        }
    }
}

/// The host tunnel `id` forwards `port` at: as `devtunnel show` says it, or else made from the
/// ID (`name.region` forwards at `name-port.region.devtunnels.ms`).
pub(super) fn tunnel_host(shown: &str, id: &str, port: u16) -> Option<String> {
    let marker = format!("-{port}.");
    let said = shown
        .split(|c: char| c.is_whitespace() || matches!(c, '"' | ',' | '(' | ')'))
        .filter_map(|word| word.strip_prefix("https://"))
        .map(|rest| rest.split(['/', ':']).next().unwrap_or(rest))
        .find(|host| {
            let host = host.to_ascii_lowercase();
            host.contains(&marker) && host.ends_with(".devtunnels.ms")
        });
    let host = match said {
        Some(host) => host.to_owned(),
        None => {
            let (name, region) = id.split_once('.')?;
            format!("{name}-{port}.{region}.devtunnels.ms")
        }
    };
    hosts::parse(&host).ok()
}

/// A token that connects to tunnel `id`, for the check alone.
pub(super) fn connect_token(cli: &dyn Cli, id: &str) -> Result<String, CliError> {
    let out = cli.run(&["token", id, "--scopes", "connect"])?;
    field(&out, "Token")
        .filter(|token| !token.contains(char::is_whitespace))
        .ok_or_else(|| CliError::Failed("devtunnel token didn't print a token".into()))
}

pub(super) fn delete(cli: &dyn Cli, id: &str) -> Result<(), CliError> {
    cli.run(&["delete", id, "-f"]).map(|_| ())
}

/// What the profile still needs before a tunnel can be set up: what, and the command for it.
fn missing(profile: &Profile) -> Vec<Value> {
    let name = &profile.name;
    let mut missing = Vec::new();
    let client_id = profile
        .config
        .ui_github_client_id
        .as_deref()
        .and_then(|id| hosts::parse_client_id(id).ok());
    if client_id.is_none() {
        missing.push(json!({
            "what": "A GitHub app for the sign-in at the tunnel's host: register an OAuth app \
                     with Enable Device Flow checked at \
                     https://github.com/settings/applications/new, and set its Client ID.",
            "command": format!("proofkin ui github-app <CLIENT-ID> --profile {name}"),
        }));
    }
    if hosts::accounts(profile).is_empty() {
        missing.push(json!({
            "what": "A GitHub account that may sign in there.",
            "command": format!("proofkin ui github-users add <LOGIN> --profile {name}"),
        }));
    }
    missing
}

/// The tunnel's state while the agent runs.
pub(super) struct Tunnel {
    cli: Arc<dyn Cli>,
    program: OsString,
    /// Whether the devtunnel CLI is installed and signed in, as `GET /api/tunnel` answers it.
    ready: Cached<Ready>,
    /// One action at a time; a periodic check skips while one runs.
    busy: tokio::sync::Mutex<()>,
    hosting: Mutex<Option<Hosting>>,
    check: Mutex<Option<Check>>,
}

/// The tunnel the agent hosts: its host process's supervisor and its periodic check.
struct Hosting {
    id: String,
    state: Arc<Mutex<HostState>>,
    tasks: Vec<AbortHandle>,
}

#[derive(Debug, Clone, Default, Serialize)]
struct HostState {
    running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    since_ms: Option<u128>,
    restarts: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_stop: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_start_ms: Option<u128>,
}

#[derive(Debug, Clone, Serialize)]
struct Part {
    name: &'static str,
    label: &'static str,
    ok: bool,
    detail: String,
}

#[derive(Debug, Clone, Serialize)]
struct Check {
    at_ms: u128,
    id: String,
    host: String,
    parts: Vec<Part>,
    ok: bool,
    /// The relay wedged the tunnel's port (#1080): everything passes but the live stream.
    wedged: bool,
}

impl Tunnel {
    pub(super) fn new() -> Self {
        let program =
            crate::profile::env_setting_os("DEVTUNNEL").unwrap_or_else(|| "devtunnel".into());
        let cli: Arc<dyn Cli> = Arc::new(SystemCli {
            program: program.clone(),
        });
        let probe = cli.clone();
        Self {
            cli,
            program,
            ready: Cached::new(READY_MAX_AGE, move || readiness(&*probe)),
            busy: tokio::sync::Mutex::new(()),
            hosting: Mutex::new(None),
            check: Mutex::new(None),
        }
    }
}

/// Where the host process's output goes.
fn log_path(profile: &Profile) -> PathBuf {
    profile.dir.join("devtunnel-host.log")
}

/// The log, appended to; one over a megabyte is kept as `.old` and begun again.
fn open_log(path: &Path) -> std::io::Result<std::fs::File> {
    if std::fs::metadata(path).is_ok_and(|meta| meta.len() > 1 << 20) {
        let _ = std::fs::rename(path, path.with_extension("log.old"));
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
}

fn write_line(file: &Mutex<std::fs::File>, line: &str) {
    let mut file = file.lock().unwrap();
    let _ = writeln!(file, "{line}");
}

/// Runs a devtunnel command off the async threads.
async fn with_cli<T, F>(s: &Shared, run: F) -> Result<T, CliError>
where
    T: Send + 'static,
    F: FnOnce(&dyn Cli) -> Result<T, CliError> + Send + 'static,
{
    let cli = s.tunnel.cli.clone();
    tokio::task::spawn_blocking(move || run(&*cli))
        .await
        .unwrap_or_else(|e| Err(CliError::Failed(format!("devtunnel stopped: {e}"))))
}

/// What `devtunnel user show` says now, kept for `GET /api/tunnel`.
async fn readiness_of(s: &Shared) -> Ready {
    let ready = with_cli(s, |cli| Ok(readiness(cli)))
        .await
        .unwrap_or_else(|e| Ready::SignedOut(e.to_string()));
    s.tunnel.ready.set(ready.clone());
    ready
}

/// Tells the open pages to load the card again when what the devtunnel CLI says changes.
pub(super) fn wire(s: &AppState) {
    let weak = Arc::downgrade(s);
    s.tunnel.ready.on_change(move || {
        if let Some(s) = weak.upgrade() {
            s.send(json!({ "type": "tunnel" }));
        }
    });
}

/// Hosts tunnel `id` from now on, replacing any tunnel hosted before; checks it every 10
/// minutes, and first once it is ready if `check_first`. Fires once it is ready.
fn start_hosting(s: &AppState, id: &str, check_first: bool) -> Arc<Notify> {
    let ready = Arc::new(Notify::new());
    let state = Arc::new(Mutex::new(HostState::default()));
    let mut hosting = s.tunnel.hosting.lock().unwrap();
    if let Some(old) = hosting.take() {
        old.tasks.iter().for_each(AbortHandle::abort);
    }
    let weak = Arc::downgrade(s);
    let host = tokio::spawn(supervise(
        weak.clone(),
        id.to_owned(),
        state.clone(),
        ready.clone(),
    ));
    let checks = tokio::spawn(check_while_hosting(
        weak,
        check_first.then(|| ready.clone()),
    ));
    *hosting = Some(Hosting {
        id: id.to_owned(),
        state,
        tasks: vec![host.abort_handle(), checks.abort_handle()],
    });
    ready
}

/// Stops hosting the tunnel, ending its host process: whether it was hosted.
fn stop_hosting(s: &Shared) -> bool {
    let Some(old) = s.tunnel.hosting.lock().unwrap().take() else {
        return false;
    };
    old.tasks.iter().for_each(AbortHandle::abort);
    true
}

fn hosted_id(s: &Shared) -> Option<String> {
    s.tunnel
        .hosting
        .lock()
        .unwrap()
        .as_ref()
        .map(|h| h.id.clone())
}

/// Runs `devtunnel host ID` until the agent stops, starting it again after it stops on its
/// own: after 5 s at first, twice as long after each stop up to 5 minutes, and 5 s again once
/// it ran for 10 minutes.
async fn supervise(s: Weak<Shared>, id: String, state: Arc<Mutex<HostState>>, ready: Arc<Notify>) {
    let retry = crate::service::Retry::default();
    let mut wait = retry.initial;
    loop {
        let Some(shared) = s.upgrade() else {
            return;
        };
        let agent = shared.agent.clone();
        let program = shared.tunnel.program.clone();
        let log = log_path(&shared.info.profile);
        drop(shared);
        let started = Instant::now();
        let ended = tokio::select! {
            ended = host_once(&s, &program, &id, &log, &state, &ready) => ended,
            _ = agent.wait_stopped() => return,
        };
        let this = retry.after_run(wait, started.elapsed());
        wait = (this * 2).min(retry.max);
        {
            let mut state = state.lock().unwrap();
            state.running = false;
            state.since_ms = None;
            state.restarts += 1;
            state.last_stop = Some(ended.clone());
            state.next_start_ms = Some(now_ms() + this.as_millis());
        }
        if let Some(shared) = s.upgrade() {
            shared.system(
                "warn",
                format!(
                    "Remote access: the Dev Tunnel {id} stopped on its own ({ended}); it starts \
                     again in {}. Its output is in {}",
                    crate::workers::wait_in_words(this),
                    log.display()
                ),
            );
            shared.send(json!({ "type": "tunnel" }));
        }
        tokio::select! {
            _ = tokio::time::sleep(this) => {}
            _ = agent.wait_stopped() => return,
        }
    }
}

/// Runs `devtunnel host ID` once, its output going to `log`: why it ended.
async fn host_once(
    s: &Weak<Shared>,
    program: &OsStr,
    id: &str,
    log: &Path,
    state: &Mutex<HostState>,
    ready: &Arc<Notify>,
) -> String {
    let file = match open_log(log) {
        Ok(file) => Arc::new(Mutex::new(file)),
        Err(e) => return format!("could not open its log {}: {e}", log.display()),
    };
    let mut command = tokio::process::Command::new(program);
    command
        .args(["host", id])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return "the devtunnel CLI isn't installed".into();
        }
        Err(e) => return format!("could not start devtunnel: {e}"),
    };
    write_line(
        &file,
        &format!(
            "--- devtunnel host {id}, started {}",
            chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
        ),
    );
    {
        let mut state = state.lock().unwrap();
        state.running = true;
        state.since_ms = Some(now_ms());
        state.next_start_ms = None;
    }
    if let Some(shared) = s.upgrade() {
        shared.send(json!({ "type": "tunnel" }));
    }
    let copies: Vec<_> = [
        child
            .stdout
            .take()
            .map(|pipe| tokio::spawn(copy_lines(pipe, file.clone(), ready.clone()))),
        child
            .stderr
            .take()
            .map(|pipe| tokio::spawn(copy_lines(pipe, file.clone(), ready.clone()))),
    ]
    .into_iter()
    .flatten()
    .collect();
    let status = child.wait().await;
    for copy in copies {
        let _ = tokio::time::timeout(Duration::from_secs(1), copy).await;
    }
    let ended = match status {
        Ok(status) => format!("it exited, {status}"),
        Err(e) => format!("waiting for it failed: {e}"),
    };
    write_line(&file, &format!("--- {ended}"));
    ended
}

/// Copies a host process's output into its log, and fires `ready` when it says it accepts
/// connections.
async fn copy_lines(
    pipe: impl AsyncRead + Unpin,
    file: Arc<Mutex<std::fs::File>>,
    ready: Arc<Notify>,
) {
    let mut pipe = BufReader::new(pipe);
    let mut line = Vec::new();
    loop {
        line.clear();
        match pipe.read_until(b'\n', &mut line).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {
                let text = String::from_utf8_lossy(&line);
                let text = text.trim_end();
                if text.contains(READY_LINE) {
                    ready.notify_one();
                }
                write_line(&file, text);
            }
        }
    }
}

/// Checks the hosted tunnel every 10 minutes, first once it is ready if `first` is given. A
/// check skips while an action runs.
async fn check_while_hosting(s: Weak<Shared>, first: Option<Arc<Notify>>) {
    if let Some(ready) = first {
        let _ = tokio::time::timeout(READY_WAIT, ready.notified()).await;
        if !check_unless_busy(&s).await {
            return;
        }
    }
    loop {
        tokio::time::sleep(CHECK_EVERY).await;
        if !check_unless_busy(&s).await {
            return;
        }
    }
}

/// Whether the agent's web UI is still there.
async fn check_unless_busy(s: &Weak<Shared>) -> bool {
    let Some(s) = s.upgrade() else {
        return false;
    };
    let Ok(_busy) = s.tunnel.busy.try_lock() else {
        return true;
    };
    run_check(&s).await;
    true
}

/// Checks the tunnel set up, keeps the result for the card, and tells the feed when it
/// changed.
async fn run_check(s: &AppState) {
    let Some(tunnel) = s.profile_now().config.ui_tunnel else {
        return;
    };
    let check = check_tunnel(s, &tunnel).await;
    let before = s.tunnel.check.lock().unwrap().replace(check.clone());
    let changed = before.is_none_or(|before| {
        before.id != check.id || before.ok != check.ok || before.wedged != check.wedged
    });
    if changed {
        let name = &s.info.profile.name;
        let host = &check.host;
        if check.ok {
            s.system(
                "info",
                format!(
                    "Remote access: the Dev Tunnel at https://{host}/ passed its check: the \
                     page loads, the API asks for a sign-in, MCP is refused and a live stream \
                     carries events."
                ),
            );
        } else if check.wedged {
            s.system(
                "warn",
                format!(
                    "Remote access: the Dev Tunnel at https://{host}/ doesn't pass the live \
                     stream on: the relay wedged its port (#1080). Replace it under Settings › \
                     Remote access, or with: proofkin ui tunnel replace --yes --profile {name}"
                ),
            );
        } else {
            let failed: Vec<String> = check
                .parts
                .iter()
                .filter(|part| !part.ok)
                .map(|part| format!("{}: {}", part.label, part.detail))
                .collect();
            s.system(
                "warn",
                format!(
                    "Remote access: the Dev Tunnel at https://{host}/ failed its check. {}",
                    failed.join(" ")
                ),
            );
        }
    }
    s.send(json!({ "type": "tunnel" }));
}

fn part(index: usize, ok: bool, detail: impl Into<String>) -> Part {
    let (name, label) = PARTS[index];
    Part {
        name,
        label,
        ok,
        detail: detail.into(),
    }
}

async fn check_tunnel(s: &AppState, tunnel: &UiTunnel) -> Check {
    let id = tunnel.id.clone();
    let parts = match with_cli(s, move |cli| connect_token(cli, &id)).await {
        Ok(token) => check_parts(s, tunnel, &token).await,
        Err(e) => (0..PARTS.len())
            .map(|i| {
                part(
                    i,
                    false,
                    format!("Could not get a connect token for the tunnel: {e}"),
                )
            })
            .collect(),
    };
    let passed = |name: &str| parts.iter().any(|p| p.name == name && p.ok);
    let ok = parts.iter().all(|p| p.ok);
    let wedged = passed("page") && passed("sign-in") && passed("mcp") && !passed("stream");
    Check {
        at_ms: now_ms(),
        id: tunnel.id.clone(),
        host: tunnel.host.clone(),
        parts,
        ok,
        wedged,
    }
}

/// Requests through the tunnel's relay with its connect token: at `https://HOST`, or in tests
/// at the loopback relay `PROOFKIN_TEST_TUNNEL_RELAY` with `Host: HOST`.
struct Through {
    client: reqwest::Client,
    base: String,
    host: String,
    relay: bool,
    auth: String,
}

impl Through {
    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let request = self
            .client
            .request(method, format!("{}{path}", self.base))
            .header("X-Tunnel-Authorization", &self.auth)
            .header("X-Tunnel-Skip-AntiPhishing-Page", "true");
        if self.relay {
            request.header(header::HOST, &self.host)
        } else {
            request
        }
    }
}

/// What a relay's answer `status` means when the web UI's wasn't expected.
fn relay_said(status: u16, body: &str, port: u16) -> String {
    match status {
        301 | 302 | 303 | 307 | 308 => "The relay sent the check to a sign-in: it refused the \
                                       connect token."
            .into(),
        403 if body.trim() == "forbidden host" => format!(
            "The web UI refused the tunnel's host: its port must keep the Host and Origin \
             headers. Run: {}",
            hosts::dev_tunnel_fix(&port.to_string())
        ),
        404 | 502 | 503 | 504 => format!(
            "The relay answered {status}: is the tunnel hosted? Start it, or check its log."
        ),
        _ => format!("The tunnel answered {status}."),
    }
}

async fn check_parts(s: &AppState, tunnel: &UiTunnel, token: &str) -> Vec<Part> {
    let relay = crate::profile::env_setting("TEST_TUNNEL_RELAY")
        .filter(|relay| relay.starts_with("http://127.0.0.1:"));
    let client = crate::workiq::client::http_client_builder(Duration::from_secs(30)).map(|b| {
        let b = b
            .redirect(reqwest::redirect::Policy::none())
            .pool_max_idle_per_host(0);
        if relay.is_some() { b.no_proxy() } else { b }
    });
    let client = match client.and_then(|b| b.build().map_err(anyhow::Error::from)) {
        Ok(client) => client,
        Err(e) => {
            return (0..PARTS.len())
                .map(|i| part(i, false, format!("Could not make an HTTP client: {e:#}")))
                .collect();
        }
    };
    let through = Through {
        client,
        base: relay.clone().map_or_else(
            || format!("https://{}", tunnel.host),
            |r| r.trim_end_matches('/').to_owned(),
        ),
        host: tunnel.host.clone(),
        relay: relay.is_some(),
        auth: format!("tunnel {token}"),
    };
    let unreachable = |e: reqwest::Error| format!("The tunnel didn't answer: {}", e.without_url());
    let page = match through.request(reqwest::Method::GET, "/").send().await {
        Ok(r) if r.status().as_u16() == 200 => part(0, true, "The page loads through the tunnel."),
        Ok(r) => {
            let status = r.status().as_u16();
            let body = r.text().await.unwrap_or_default();
            part(0, false, relay_said(status, &body, tunnel.port))
        }
        Err(e) => part(0, false, unreachable(e)),
    };
    let sign_in = match through
        .request(reqwest::Method::GET, "/api/state")
        .send()
        .await
    {
        Ok(r) => {
            let status = r.status().as_u16();
            let body = r.text().await.unwrap_or_default();
            let said: Value = serde_json::from_str(&body).unwrap_or_default();
            match status {
                401 if said["github"] == json!(true) => {
                    part(1, true, "The API asks for a GitHub sign-in.")
                }
                200 => part(1, false, "The API answered without a sign-in."),
                _ => match said["error"].as_str() {
                    Some(error) => part(1, false, error),
                    None => part(1, false, relay_said(status, &body, tunnel.port)),
                },
            }
        }
        Err(e) => part(1, false, unreachable(e)),
    };
    let mcp = match through
        .request(reqwest::Method::POST, "/mcp")
        .header(header::CONTENT_TYPE, "application/json")
        .body("{}")
        .send()
        .await
    {
        Ok(r) if r.status().as_u16() == 403 => part(2, true, "MCP is refused through the tunnel."),
        Ok(r) => {
            let status = r.status().as_u16();
            let body = r.text().await.unwrap_or_default();
            if (200..300).contains(&status) || status == 401 {
                part(
                    2,
                    false,
                    format!("MCP answered {status} through the tunnel: it must be refused."),
                )
            } else {
                part(2, false, relay_said(status, &body, tunnel.port))
            }
        }
        Err(e) => part(2, false, unreachable(e)),
    };
    let stream = stream_part(s, &through).await;
    vec![page, sign_in, mcp, stream]
}

/// Aborts its task when dropped.
struct AbortOnDrop(AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Opens a live stream through the tunnel with a GitHub sign-in's session made for the check
/// (and ended after it), and waits for an event the check sends.
async fn stream_part(s: &AppState, through: &Through) -> Part {
    let profile = s.profile_now();
    let Some(login) = hosts::accounts(&profile).into_iter().next() else {
        return part(
            3,
            false,
            format!(
                "No GitHub account may sign in there: allow one with proofkin ui github-users \
                 add <LOGIN> --profile {}",
                profile.name
            ),
        );
    };
    let github = GithubSession {
        login,
        host: through.host.to_ascii_lowercase(),
    };
    let auth = s.auth.clone();
    let check = Some("Remote access check".to_owned());
    let session = match tokio::task::spawn_blocking(move || auth.create(Some(github), check)).await
    {
        Ok(Ok(session)) => session,
        Ok(Err(e)) => return part(3, false, format!("Could not make a session: {e:#}")),
        Err(e) => return part(3, false, format!("Could not make a session: {e}")),
    };
    let result = stream_through(s, through, &session).await;
    let auth = s.auth.clone();
    let _ = tokio::task::spawn_blocking(move || auth.remove(&session)).await;
    result
}

async fn stream_through(s: &AppState, through: &Through, session: &str) -> Part {
    let nonce = data_encoding::HEXLOWER.encode(&iroh::SecretKey::generate().to_bytes()[..8]);
    let started = Instant::now();
    let opened = tokio::time::timeout(
        STREAM_WAIT,
        through
            .request(
                reqwest::Method::GET,
                &format!("/api/events?token={session}"),
            )
            .send(),
    )
    .await;
    let mut response = match opened {
        Err(_) => {
            return part(
                3,
                false,
                format!(
                    "The live stream got no response in {} s: the relay wedged the tunnel's \
                     port (#1080). Replace the tunnel.",
                    STREAM_WAIT.as_secs()
                ),
            );
        }
        Ok(Err(e)) => {
            return part(
                3,
                false,
                format!("The live stream didn't open: {}", e.without_url()),
            );
        }
        Ok(Ok(response)) => response,
    };
    let status = response.status().as_u16();
    if status != 200 {
        let body = response.text().await.unwrap_or_default();
        let said: Value = serde_json::from_str(&body).unwrap_or_default();
        let why = said["error"]
            .as_str()
            .map_or_else(|| relay_said(status, &body, 0), str::to_owned);
        return part(
            3,
            false,
            format!("The live stream answered {status}. {why}"),
        );
    }
    let pinger = {
        let s = s.clone();
        let nonce = nonce.clone();
        AbortOnDrop(
            tokio::spawn(async move {
                loop {
                    s.send(json!({ "type": "tunnel-check", "id": nonce }));
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            })
            .abort_handle(),
        )
    };
    let wanted = nonce.as_bytes();
    let mut seen: Vec<u8> = Vec::new();
    let carried = tokio::time::timeout(STREAM_WAIT, async {
        loop {
            match response.chunk().await {
                Ok(Some(bytes)) => {
                    seen.extend_from_slice(&bytes);
                    if seen.windows(wanted.len()).any(|w| w == wanted) {
                        return Ok(());
                    }
                    let keep = seen.len().saturating_sub(wanted.len());
                    seen.drain(..keep);
                }
                Ok(None) => return Err("The live stream ended before it carried an event.".into()),
                Err(e) => {
                    return Err(format!("The live stream broke: {}", e.without_url()));
                }
            }
        }
    })
    .await;
    drop(pinger);
    match carried {
        Ok(Ok(())) => part(
            3,
            true,
            format!(
                "A live stream opened and carried an event in {} ms.",
                started.elapsed().as_millis()
            ),
        ),
        Ok(Err(why)) => part(3, false, why),
        Err(_) => part(
            3,
            false,
            format!(
                "The live stream opened but carried no event in {} s: the relay holds it back \
                 (#1080). Replace the tunnel.",
                STREAM_WAIT.as_secs()
            ),
        ),
    }
}

/// Hosts the tunnel again when the agent starts, if it was hosted.
pub(super) fn resume(s: &AppState) {
    let Some(tunnel) = s.profile_now().config.ui_tunnel.filter(|t| t.on) else {
        return;
    };
    let port = s.port.load(Ordering::Relaxed);
    if tunnel.port != port {
        s.system(
            "warn",
            format!(
                "Remote access: the Dev Tunnel {} forwards port {}, but the web UI listens on \
                 port {port} this time, so it isn't hosted. Start the agent with --ui-port {}, \
                 or replace the tunnel under Settings › Remote access (proofkin ui tunnel \
                 replace --yes --profile {}).",
                tunnel.id, tunnel.port, tunnel.port, s.info.profile.name
            ),
        );
        return;
    }
    start_hosting(s, &tunnel.id, true);
    s.system(
        "info",
        format!(
            "Remote access: hosting the Dev Tunnel at https://{}/ again",
            tunnel.host
        ),
    );
}

/// The remote access routes, for this computer alone.
pub(super) fn routes(s: &AppState) -> Router<AppState> {
    Router::new()
        .route("/api/tunnel", get(status).delete(remove))
        .route("/api/tunnel/setup", post(setup))
        .route("/api/tunnel/start", post(start))
        .route("/api/tunnel/stop", post(stop))
        .route("/api/tunnel/check", post(check_now))
        .route("/api/tunnel/replace", post(replace))
        .route_layer(middleware::from_fn_with_state(s.clone(), only_here))
}

/// Refuses every request that didn't come straight to 127.0.0.1 from this computer: one
/// through an allowed host, a tunnel's included.
async fn only_here(State(s): State<AppState>, req: Request, next: Next) -> Response {
    if super::is_local_request(&s, &req) {
        next.run(req).await
    } else {
        (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": HERE_ONLY, "remote": true })),
        )
            .into_response()
    }
}

fn refuse(status: StatusCode, msg: impl ToString) -> ApiError {
    (status, Json(json!({ "error": msg.to_string() })))
}

fn cli_failed(e: CliError) -> ApiError {
    let status = match e {
        CliError::Missing => StatusCode::BAD_REQUEST,
        CliError::Failed(_) => StatusCode::BAD_GATEWAY,
    };
    refuse(status, e)
}

async fn busy(s: &Shared) -> Result<tokio::sync::MutexGuard<'_, ()>, ApiError> {
    tokio::time::timeout(BUSY_WAIT, s.tunnel.busy.lock())
        .await
        .map_err(|_| {
            refuse(
                StatusCode::CONFLICT,
                "Another remote access action is still running: try again once it ends.",
            )
        })
}

/// The tunnel set up, or why there is none.
fn set_up(s: &Shared) -> Result<UiTunnel, ApiError> {
    s.profile_now().config.ui_tunnel.ok_or_else(|| {
        refuse(
            StatusCode::CONFLICT,
            format!(
                "Remote access has no Dev Tunnel yet: set one up first (proofkin ui tunnel setup \
                 --profile {}).",
                s.info.profile.name
            ),
        )
    })
}

async fn require_ready(s: &Shared) -> Result<(), ApiError> {
    match readiness_of(s).await {
        Ready::SignedIn(_) => Ok(()),
        Ready::NotInstalled => Err(refuse(
            StatusCode::BAD_REQUEST,
            format!(
                "The devtunnel CLI isn't installed on this computer. Install it with {} (see \
                 {DOCS}), then sign in with {SIGN_IN}",
                install_command()
            ),
        )),
        Ready::SignedOut(_) => Err(refuse(
            StatusCode::BAD_REQUEST,
            format!("The devtunnel CLI isn't signed in. Run on this computer: {SIGN_IN}"),
        )),
    }
}

/// The remote access status, with what the devtunnel CLI said last (`readiness`): `ready` is
/// `checking` until it said anything, and the freshness fields say when it did.
fn status_json(s: &AppState, readiness: Snapshot<Ready>) -> Value {
    s.refresh_ui_hosts();
    let profile = s.profile_now();
    let (ready, login, why) = match &readiness.value {
        None => ("checking", None, None),
        Some(Ready::NotInstalled) => ("not-installed", None, None),
        Some(Ready::SignedOut(why)) => ("signed-out", None, Some(why).filter(|w| !w.is_empty())),
        Some(Ready::SignedIn(login)) => ("ready", Some(login), None),
    };
    let tunnel = profile.config.ui_tunnel.as_ref();
    let (hosting, hosted_id) = {
        let hosting = s.tunnel.hosting.lock().unwrap();
        match hosting.as_ref() {
            Some(h) => (h.state.lock().unwrap().clone(), Some(h.id.clone())),
            None => (HostState::default(), None),
        }
    };
    let hosted = tunnel.is_some_and(|t| hosted_id.as_deref() == Some(&t.id));
    let check = s
        .tunnel
        .check
        .lock()
        .unwrap()
        .clone()
        .filter(|c| tunnel.is_some_and(|t| t.id == c.id));
    let mut answer = json!({
        "profile": profile.name,
        "ready": ready,
        "login": login,
        "why": why,
        "install": install_command(),
        "sign_in": SIGN_IN,
        "docs": DOCS,
        "missing": missing(&profile),
        "port": s.port.load(Ordering::Relaxed),
        "fixed_port": s.fixed_port,
        "tunnel": tunnel.map(|t| json!({
            "id": t.id,
            "host": t.host,
            "url": format!("https://{}/", t.host),
            "port": t.port,
            "on": t.on,
            "host_allowed": s.ui_host_allowed(&t.host),
        })),
        "hosted": hosted,
        "hosting": if hosted { json!(hosting) } else { json!(HostState::default()) },
        "check": check,
        "log": log_path(&profile).display().to_string(),
    });
    readiness.stamp(&mut answer);
    answer
}

/// The query of `GET /api/tunnel`.
#[derive(Debug, Default, Deserialize)]
struct StatusQuery {
    /// Asks the devtunnel CLI again now, as the card's Check again does.
    refresh: Option<String>,
}

/// `GET /api/tunnel`: whether the devtunnel CLI is ready, what the profile still needs, and
/// the tunnel: hosted or not, and its last check. It answers at once from what the CLI said
/// last, and refreshes that in the background (at once with `?refresh=1`); a `tunnel` event
/// says when it changed. It reads the profile's files, so it runs on a blocking thread.
async fn status(
    State(s): State<AppState>,
    Query(q): Query<StatusQuery>,
) -> Result<Json<Value>, ApiError> {
    tokio::task::spawn_blocking(move || {
        let readiness = if q.refresh.is_some() {
            s.tunnel.ready.changed()
        } else {
            s.tunnel.ready.get()
        };
        status_json(&s, readiness)
    })
    .await
    .map(Json)
    .map_err(internal)
}

/// The status an action answers with, from what the CLI said last.
fn action_status(s: &AppState) -> Value {
    status_json(s, s.tunnel.ready.get())
}

/// `POST /api/tunnel/setup`: a private tunnel to the web UI's port, its host allowed with a
/// GitHub sign-in.
async fn setup(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let _busy = busy(&s).await?;
    let profile = s.profile_now();
    if let Some(tunnel) = &profile.config.ui_tunnel {
        return Err(refuse(
            StatusCode::CONFLICT,
            format!(
                "Remote access already has the Dev Tunnel {} at https://{}/: start it, replace it \
                 or remove it.",
                tunnel.id, tunnel.host
            ),
        ));
    }
    require_ready(&s).await?;
    let missing = missing(&profile);
    if !missing.is_empty() {
        let first: Vec<String> = missing
            .iter()
            .map(|m| {
                format!(
                    "{} Run: {}",
                    m["what"].as_str().unwrap_or_default(),
                    m["command"].as_str().unwrap_or_default()
                )
            })
            .collect();
        return Err(refuse(
            StatusCode::BAD_REQUEST,
            format!("Set up needs first: {}", first.join(" ")),
        ));
    }
    let port = s.port.load(Ordering::Relaxed);
    let (id, host) = with_cli(&s, move |cli| create(cli, port))
        .await
        .map_err(cli_failed)?;
    let saved = s.info.profile.add_ui_host(&host, false).and_then(|_| {
        s.info.profile.set_ui_tunnel(Some(UiTunnel {
            id: id.clone(),
            host: host.clone(),
            port,
            on: false,
        }))
    });
    if let Err(e) = saved {
        let _ = s.info.profile.remove_ui_host(&host);
        let made = id.clone();
        let _ = with_cli(&s, move |cli| delete(cli, &made)).await;
        return Err(internal(format!("{e:#}")));
    }
    s.refresh_ui_hosts();
    s.system(
        "info",
        format!(
            "Remote access: set up the private Dev Tunnel {id}. The web UI also answers at \
             https://{host}/ with a GitHub sign-in once the tunnel is started."
        ),
    );
    s.send(json!({ "type": "tunnel" }));
    Ok(Json(action_status(&s)))
}

/// `POST /api/tunnel/start`: hosts the tunnel, now and whenever the agent starts, and checks
/// it once it is ready.
async fn start(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let _busy = busy(&s).await?;
    let tunnel = set_up(&s)?;
    let port = s.port.load(Ordering::Relaxed);
    if tunnel.port != port {
        return Err(refuse(
            StatusCode::CONFLICT,
            format!(
                "The Dev Tunnel {} forwards port {}, but the web UI listens on port {port}: start \
                 the agent with --ui-port {}, or replace the tunnel.",
                tunnel.id, tunnel.port, tunnel.port
            ),
        ));
    }
    s.refresh_ui_hosts();
    if !s.ui_host_allowed(&tunnel.host) {
        return Err(refuse(
            StatusCode::CONFLICT,
            format!(
                "The web UI no longer answers at {}: replace or remove the tunnel.",
                tunnel.host
            ),
        ));
    }
    require_ready(&s).await?;
    s.info.profile.set_ui_tunnel_on(true).map_err(internal)?;
    if hosted_id(&s).as_deref() != Some(tunnel.id.as_str()) {
        let ready = start_hosting(&s, &tunnel.id, false);
        s.system(
            "info",
            format!(
                "Remote access: hosting the Dev Tunnel at https://{}/",
                tunnel.host
            ),
        );
        let _ = tokio::time::timeout(READY_WAIT, ready.notified()).await;
    }
    run_check(&s).await;
    Ok(Json(action_status(&s)))
}

/// `POST /api/tunnel/stop`: stops hosting the tunnel, also when the agent starts again.
async fn stop(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let _busy = busy(&s).await?;
    let tunnel = set_up(&s)?;
    s.info.profile.set_ui_tunnel_on(false).map_err(internal)?;
    if stop_hosting(&s) {
        s.system(
            "info",
            format!(
                "Remote access: stopped hosting the Dev Tunnel at https://{}/",
                tunnel.host
            ),
        );
    }
    s.send(json!({ "type": "tunnel" }));
    Ok(Json(action_status(&s)))
}

/// `POST /api/tunnel/check`: checks the tunnel now.
async fn check_now(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let _busy = busy(&s).await?;
    set_up(&s)?;
    run_check(&s).await;
    Ok(Json(action_status(&s)))
}

/// `POST /api/tunnel/replace`: a new private tunnel and its host for the old ones, for a port
/// the relay wedged (#1080): the old host removed, the old tunnel stopped and deleted.
async fn replace(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let _busy = busy(&s).await?;
    let old = set_up(&s)?;
    require_ready(&s).await?;
    let port = s.port.load(Ordering::Relaxed);
    let (id, host) = with_cli(&s, move |cli| create(cli, port))
        .await
        .map_err(cli_failed)?;
    if let Err(e) = s.info.profile.add_ui_host(&host, false) {
        let made = id.clone();
        let _ = with_cli(&s, move |cli| delete(cli, &made)).await;
        return Err(internal(format!("{e:#}")));
    }
    stop_hosting(&s);
    let removed = s.info.profile.remove_ui_host(&old.host);
    s.info
        .profile
        .set_ui_tunnel(Some(UiTunnel {
            id: id.clone(),
            host: host.clone(),
            port,
            on: old.on,
        }))
        .map_err(internal)?;
    *s.tunnel.check.lock().unwrap() = None;
    s.refresh_ui_hosts();
    let old_id = old.id.clone();
    let deleted = with_cli(&s, move |cli| delete(cli, &old_id)).await;
    s.system(
        "info",
        format!(
            "Remote access: replaced the Dev Tunnel {} with {id}. The web UI now answers at \
             https://{host}/ and no longer at {}.",
            old.id, old.host
        ),
    );
    let mut warnings = Vec::new();
    if let Err(e) = removed {
        warnings.push(format!(
            "Could not remove the old host {}: {e:#}. Run: proofkin ui hosts remove {} --profile {}",
            old.host, old.host, s.info.profile.name
        ));
    }
    if let Err(e) = deleted {
        warnings.push(format!(
            "Could not delete the old Dev Tunnel {}: {e}. Run: devtunnel delete {} -f",
            old.id, old.id
        ));
    }
    for warning in &warnings {
        s.system("warn", format!("Remote access: {warning}"));
    }
    s.send(json!({ "type": "tunnel" }));
    if old.on {
        let ready = start_hosting(&s, &id, false);
        let _ = tokio::time::timeout(READY_WAIT, ready.notified()).await;
        run_check(&s).await;
    }
    let mut answer = action_status(&s);
    answer["replaced"] = json!({
        "old_id": old.id,
        "old_host": old.host,
        "url": format!("https://{host}/"),
        "warnings": warnings,
    });
    Ok(Json(answer))
}

/// `DELETE /api/tunnel`: stops the tunnel, removes its host and deletes it.
async fn remove(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let _busy = busy(&s).await?;
    let old = set_up(&s)?;
    stop_hosting(&s);
    s.info.profile.remove_ui_host(&old.host).map_err(internal)?;
    s.info.profile.set_ui_tunnel(None).map_err(internal)?;
    *s.tunnel.check.lock().unwrap() = None;
    s.refresh_ui_hosts();
    let id = old.id.clone();
    let deleted = with_cli(&s, move |cli| delete(cli, &id)).await;
    s.send(json!({ "type": "tunnel" }));
    match deleted {
        Ok(()) => {
            s.system(
                "info",
                format!(
                    "Remote access: removed the Dev Tunnel {}. The web UI no longer answers at {}.",
                    old.id, old.host
                ),
            );
            Ok(Json(action_status(&s)))
        }
        Err(e) => {
            let msg = format!(
                "Stopped the Dev Tunnel {} and removed its host {}, but could not delete it: {e}. \
                 Run: devtunnel delete {} -f",
                old.id, old.host, old.id
            );
            s.system("warn", format!("Remote access: {msg}"));
            Err(refuse(StatusCode::BAD_GATEWAY, msg))
        }
    }
}

/// What `proofkin ui tunnel` asks the running agent to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TunnelAction {
    Status,
    Setup,
    Start,
    Stop,
    Check,
    Replace,
    Remove,
}

/// Does `action` through the running agent of `profile` (at 127.0.0.1 with its link), as the
/// Remote access card does: what to print. Replace and Remove need `yes`.
pub async fn tunnel_command(profile: &Profile, action: TunnelAction, yes: bool) -> Result<String> {
    let name = &profile.name;
    let Some(link) = super::running_link(profile).await? else {
        bail!(
            "profile '{name}' has no running agent with a web UI on this computer: start it first, \
             such as with: proofkin --name {name} --ui --ui-port 7420"
        );
    };
    let (base, token) = link.split_once("/#t=").context("invalid web UI link")?;
    let host = base.strip_prefix("http://").unwrap_or(base);
    let client = crate::workiq::client::http_client_builder(Duration::from_secs(300))?
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let call = |method: reqwest::Method, path: &str| {
        client
            .request(method, format!("{base}{path}"))
            .header(header::HOST, host)
            .bearer_auth(token)
    };
    let (method, path) = match action {
        // Asks the devtunnel CLI again now: the status says what it says now.
        TunnelAction::Status => (reqwest::Method::GET, "/api/tunnel?refresh=1"),
        TunnelAction::Setup => (reqwest::Method::POST, "/api/tunnel/setup"),
        TunnelAction::Start => (reqwest::Method::POST, "/api/tunnel/start"),
        TunnelAction::Stop => (reqwest::Method::POST, "/api/tunnel/stop"),
        TunnelAction::Check => (reqwest::Method::POST, "/api/tunnel/check"),
        TunnelAction::Replace => (reqwest::Method::POST, "/api/tunnel/replace"),
        TunnelAction::Remove => (reqwest::Method::DELETE, "/api/tunnel"),
    };
    let destructive = matches!(action, TunnelAction::Replace | TunnelAction::Remove);
    if destructive && !yes {
        let reply = call(reqwest::Method::GET, "/api/tunnel")
            .send()
            .await
            .map_err(reqwest::Error::without_url)?;
        let status: Value = serde_json::from_slice(&reply.bytes().await?)?;
        let Some(tunnel) = status["tunnel"].as_object() else {
            bail!("profile '{name}' has no Dev Tunnel set up");
        };
        let (id, host) = (
            tunnel["id"].as_str().unwrap_or_default(),
            tunnel["host"].as_str().unwrap_or_default(),
        );
        let verb = if action == TunnelAction::Replace {
            "replace"
        } else {
            "remove"
        };
        bail!(
            "this deletes the Dev Tunnel {id}, and the web UI stops answering at {host}{}. Run \
             again with --yes to go ahead: proofkin ui tunnel {verb} --yes --profile {name}",
            if action == TunnelAction::Replace {
                "; a new private tunnel and its host replace them"
            } else {
                ""
            }
        );
    }
    let reply = call(method, path)
        .send()
        .await
        .map_err(reqwest::Error::without_url)?;
    let ok = reply.status().is_success();
    let mut answer: Value = serde_json::from_slice(&reply.bytes().await?)
        .context("reading the web UI's remote access answer")?;
    if !ok {
        bail!(
            "{}",
            answer["error"]
                .as_str()
                .unwrap_or("the web UI refused the remote access action")
        );
    }
    // The agent hasn't asked the devtunnel CLI yet, or the status's own ask still runs: ask
    // again once it has. An agent whose answer has no freshness fields answered from the CLI.
    let first_at = answer.get(STATE_AT_MS).cloned();
    let waits = |answer: &Value| match answer.get(STATE_AT_MS) {
        None => false,
        Some(at) => {
            at.is_null()
                || (action == TunnelAction::Status
                    && answer[STATE_REFRESHING] == json!(true)
                    && Some(at) == first_at.as_ref())
        }
    };
    let replaced = answer.get("replaced").cloned();
    let deadline = Instant::now() + CLI_WAIT;
    while waits(&answer) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let reply = call(reqwest::Method::GET, "/api/tunnel")
            .send()
            .await
            .map_err(reqwest::Error::without_url)?
            .error_for_status()
            .map_err(reqwest::Error::without_url)?;
        answer = serde_json::from_slice(&reply.bytes().await?)
            .context("reading the web UI's remote access answer")?;
    }
    if let Some(replaced) = replaced {
        answer["replaced"] = replaced;
    }
    let mut text = String::new();
    if let Some(replaced) = answer["replaced"].as_object() {
        text += &format!(
            "Replaced the Dev Tunnel {} ({}): the web UI now answers at {}\n",
            replaced["old_id"].as_str().unwrap_or_default(),
            replaced["old_host"].as_str().unwrap_or_default(),
            replaced["url"].as_str().unwrap_or_default(),
        );
        for warning in replaced["warnings"].as_array().into_iter().flatten() {
            text += &format!("warning: {}\n", warning.as_str().unwrap_or_default());
        }
    }
    if action == TunnelAction::Remove {
        text += "Removed the Dev Tunnel and its host.\n";
    }
    text += &describe(&answer);
    Ok(text)
}

fn stamp(ms: &Value) -> String {
    ms.as_u64()
        .and_then(|ms| chrono::DateTime::from_timestamp_millis(ms as i64))
        .map(|at| {
            at.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_default()
}

/// The remote access status as `proofkin ui tunnel` prints it.
fn describe(status: &Value) -> String {
    let name = status["profile"].as_str().unwrap_or_default();
    let mut lines = Vec::new();
    lines.push(match status["ready"].as_str() {
        Some("ready") => format!(
            "devtunnel CLI: ready, signed in as {}",
            status["login"].as_str().unwrap_or("?")
        ),
        Some("signed-out") => format!(
            "devtunnel CLI: not signed in; run {}",
            status["sign_in"].as_str().unwrap_or(SIGN_IN)
        ),
        Some("checking") => "devtunnel CLI: not checked yet".to_owned(),
        _ => format!(
            "devtunnel CLI: not installed; install it with {} (see {DOCS})",
            status["install"].as_str().unwrap_or_default()
        ),
    });
    let Some(tunnel) = status["tunnel"].as_object() else {
        for missing in status["missing"].as_array().into_iter().flatten() {
            lines.push(format!(
                "Needed first: {} Run: {}",
                missing["what"].as_str().unwrap_or_default(),
                missing["command"].as_str().unwrap_or_default()
            ));
        }
        lines.push(format!(
            "No Dev Tunnel set up; set one up with: proofkin ui tunnel setup --profile {name}"
        ));
        return lines.join("\n") + "\n";
    };
    lines.push(format!(
        "Dev Tunnel {} at {} (forwards port {})",
        tunnel["id"].as_str().unwrap_or_default(),
        tunnel["url"].as_str().unwrap_or_default(),
        tunnel["port"]
    ));
    let hosting = &status["hosting"];
    if status["hosted"] == json!(true) {
        if hosting["running"] == json!(true) {
            lines.push(format!(
                "Hosted: running since {}",
                stamp(&hosting["since_ms"])
            ));
        } else {
            lines.push(format!(
                "Hosted: stopped on its own ({}); starts again at {}",
                hosting["last_stop"].as_str().unwrap_or("?"),
                stamp(&hosting["next_start_ms"])
            ));
        }
    } else {
        lines.push(format!(
            "Not hosted; start it with: proofkin ui tunnel start --profile {name}"
        ));
    }
    if let Some(check) = status["check"].as_object() {
        let verdict = if check["ok"] == json!(true) {
            "passed".to_owned()
        } else if check["wedged"] == json!(true) {
            format!(
                "the live stream is wedged; replace it with: proofkin ui tunnel replace --yes \
                 --profile {name}"
            )
        } else {
            "failed".to_owned()
        };
        lines.push(format!("Last check {}: {verdict}", stamp(&check["at_ms"])));
        for part in check["parts"].as_array().into_iter().flatten() {
            lines.push(format!(
                "  {} {}: {}",
                if part["ok"] == json!(true) {
                    "ok  "
                } else {
                    "FAIL"
                },
                part["label"].as_str().unwrap_or_default(),
                part["detail"].as_str().unwrap_or_default()
            ));
        }
    }
    lines.push(format!(
        "Host process output: {}",
        status["log"].as_str().unwrap_or_default()
    ));
    lines.join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A devtunnel CLI that answers with `answer` and keeps the commands it ran.
    struct Fake<F> {
        calls: Mutex<Vec<String>>,
        answer: F,
    }

    impl<F: Fn(&[&str]) -> Result<String, CliError> + Send + Sync> Fake<F> {
        fn new(answer: F) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                answer,
            }
        }

        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl<F: Fn(&[&str]) -> Result<String, CliError> + Send + Sync> Cli for Fake<F> {
        fn run(&self, args: &[&str]) -> Result<String, CliError> {
            self.calls.lock().unwrap().push(args.join(" "));
            (self.answer)(args)
        }
    }

    /// Answers as the devtunnel CLI does for a new tunnel `boss-ui.usw2`.
    fn devtunnel(args: &[&str]) -> Result<String, CliError> {
        Ok(match args {
            ["create"] => "Tunnel ID             : boss-ui.usw2\nDescription           :\n".into(),
            ["port", "create", ..] => "Port number: 7420\nProtocol: http\n".into(),
            ["show", id] => format!(
                "Tunnel ID : {id}\nPorts     : 1\n  7420  http  https://boss-ui-7420.usw2.devtunnels.ms/\n"
            ),
            ["token", ..] => {
                "Tunnel ID: boss-ui.usw2\nScope: connect\nToken: eyJhbGciOi.abc.def\n".into()
            }
            ["delete", id, "-f"] => format!("Deleted: {id}\n"),
            _ => return Err(CliError::Failed(format!("unexpected: {args:?}"))),
        })
    }

    #[test]
    fn readiness_says_whether_devtunnel_is_installed_and_signed_in() {
        let missing = Fake::new(|_: &[&str]| Err(CliError::Missing));
        assert_eq!(readiness(&missing), Ready::NotInstalled);
        assert_eq!(missing.calls(), ["user show"]);
        let signed_out = Fake::new(|_: &[&str]| Ok("Not logged in.\n".to_owned()));
        assert_eq!(readiness(&signed_out), Ready::SignedOut(String::new()));
        let failed = Fake::new(|_: &[&str]| {
            Err(CliError::Failed(
                "devtunnel user failed: Not logged in".into(),
            ))
        });
        assert!(
            matches!(readiness(&failed), Ready::SignedOut(why) if why.contains("Not logged in"))
        );
        let ready = Fake::new(|_: &[&str]| Ok("Logged in as alice using GitHub.\n".to_owned()));
        assert_eq!(readiness(&ready), Ready::SignedIn("alice".into()));
    }

    #[test]
    fn set_up_makes_a_private_tunnel_whose_port_keeps_host_and_origin() {
        let cli = Fake::new(devtunnel);
        let (id, host) = create(&cli, 7420).unwrap();
        assert_eq!(id, "boss-ui.usw2");
        assert_eq!(host, "boss-ui-7420.usw2.devtunnels.ms");
        assert_eq!(
            cli.calls(),
            [
                "create",
                "port create boss-ui.usw2 -p 7420 --protocol http --host-header unchanged \
                 --origin-header unchanged",
                "show boss-ui.usw2",
            ]
        );
        assert!(
            cli.calls()
                .iter()
                .all(|call| !call.contains("anonymous") && !call.contains("access")),
            "the tunnel stays private: {:?}",
            cli.calls()
        );
    }

    #[test]
    fn a_tunnel_whose_port_could_not_be_made_is_deleted() {
        let cli = Fake::new(|args: &[&str]| match args {
            ["port", ..] => Err(CliError::Failed("devtunnel port failed: quota".into())),
            _ => devtunnel(args),
        });
        let err = create(&cli, 7420).unwrap_err();
        assert!(err.to_string().contains("quota"), "{err}");
        assert_eq!(cli.calls().last().unwrap(), "delete boss-ui.usw2 -f");
    }

    #[test]
    fn the_tunnel_host_comes_from_show_or_else_from_its_id() {
        let shown = "Ports: 1\n 7420 http https://Boss-UI-7420.usw2.devtunnels.ms/\n";
        assert_eq!(
            tunnel_host(shown, "boss-ui.usw2", 7420).as_deref(),
            Some("boss-ui-7420.usw2.devtunnels.ms")
        );
        // Another port's address isn't this one's.
        let other = "https://boss-ui-9000.usw2.devtunnels.ms/";
        assert_eq!(
            tunnel_host(other, "boss-ui.usw2", 7420).as_deref(),
            Some("boss-ui-7420.usw2.devtunnels.ms")
        );
        assert_eq!(tunnel_host("", "no-region", 7420), None);
    }

    #[test]
    fn the_connect_token_is_read_from_its_line_and_a_failure_never_shows_it() {
        let cli = Fake::new(devtunnel);
        assert_eq!(
            connect_token(&cli, "boss-ui.usw2").unwrap(),
            "eyJhbGciOi.abc.def"
        );
        assert_eq!(cli.calls(), ["token boss-ui.usw2 --scopes connect"]);
        let silent = Fake::new(|_: &[&str]| Ok("Scope: connect\n".to_owned()));
        let err = connect_token(&silent, "boss-ui.usw2").unwrap_err();
        assert_eq!(err.to_string(), "devtunnel token didn't print a token");
    }
}
