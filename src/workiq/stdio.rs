//! The Work IQ CLI over stdio (see docs/work-iq.md, section 1): [`StdioTransport`] starts
//! `workiq mcp` and speaks newline-delimited JSON-RPC to it. The CLI signs in by itself, so
//! there is no bearer ([`NoToken`]).
//!
//! Reads sent together run together, at most [`MAX_IN_FLIGHT`] at once per transport: one
//! task reads everything the CLI writes and hands each response to the request with its id,
//! so answers that come out of order can't mix. Changes, tools not known to only read, and
//! the handshake run alone, in the order they came, after the reads before them.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, Weak};
use std::time::{Duration, Instant};

use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::{Mutex, OnceCell, OwnedSemaphorePermit, Semaphore, oneshot};
use tokio::task::JoinHandle;

use super::client::{
    Incoming, Outgoing, ProgressSink, READ_TOOLS, RequestIds, Slot, SlotSink, TokenSource,
    Transport, WorkIqError, progress_for,
};
use crate::profile::{INHERITED_CREDENTIAL_VARS, MODEL_SHELL_VAR};

/// The longest Proofkin waits for the CLI to answer one message.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
/// The longest Proofkin waits for npm or the CLI to say where the CLI is or whose account it
/// uses.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(30);
/// How long Proofkin waits for a stopped CLI to finish, to read what it said on stderr.
const EXIT_WAIT: Duration = Duration::from_secs(2);
const STDERR_KEPT: usize = 600;
/// How many reads one transport (one client, so one account) has in flight at the CLI at
/// once. A read sent while all are taken waits for one to be answered.
pub const MAX_IN_FLIGHT: usize = 3;
/// How long a CLI with nothing in flight keeps running before it is stopped; the next message
/// starts it again.
const IDLE_LIMIT: Duration = Duration::from_secs(10 * 60);
/// How often a running CLI is checked for being idle, or stuck on calls nobody waits for.
const WATCH_EVERY: Duration = Duration::from_secs(5);

/// The token source of a CLI account: there is no bearer, the CLI signs in by itself.
pub struct NoToken;

#[async_trait]
impl TokenSource for NoToken {
    async fn token(&self) -> Result<String> {
        Ok(String::new())
    }
}

/// A request waiting for its response.
struct Waiter {
    sent: Value,
    progress: Option<ProgressSink>,
    /// Gets the response; `None` once its caller stopped waiting, so the response is dropped.
    reply: Option<oneshot::Sender<Value>>,
    /// When its caller gives up on it.
    deadline: Instant,
    /// Its slot, kept until the CLI answers or stops, even when its caller stopped waiting:
    /// the CLI is still working on it.
    _slot: Option<Arc<OwnedSemaphorePermit>>,
}

struct Calls {
    waiting: HashMap<u64, Waiter>,
    /// Set when the CLI stopped, or was stopped: no more requests go to it.
    closed: bool,
    /// Why reading from the CLI failed, when not because its output ended.
    read_error: Option<String>,
    last_used: Instant,
}

/// What the task that reads the CLI's output shares with those that send to it.
struct Shared {
    calls: std::sync::Mutex<Calls>,
}

impl Shared {
    fn new() -> Self {
        Shared {
            calls: std::sync::Mutex::new(Calls {
                waiting: HashMap::new(),
                closed: false,
                read_error: None,
                last_used: Instant::now(),
            }),
        }
    }

    fn calls(&self) -> std::sync::MutexGuard<'_, Calls> {
        self.calls.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Ends every request still waiting: their callers learn that the CLI stopped.
    fn close(&self, read_error: Option<String>) {
        let mut calls = self.calls();
        calls.closed = true;
        if calls.read_error.is_none() {
            calls.read_error = read_error;
        }
        calls.waiting.clear();
    }

    /// Ends every request still waiting, as [`Shared::close`], if `now` holds of the calls:
    /// checked and closed under one lock, so a request sent in between is never cut off after
    /// it was written. Whether it closed them.
    fn close_if(&self, now: impl FnOnce(&Calls) -> bool) -> bool {
        let mut calls = self.calls();
        if calls.closed || !now(&calls) {
            return false;
        }
        calls.closed = true;
        calls.waiting.clear();
        true
    }

    /// Hands a response to the request with its id. Progress goes to each request it is for;
    /// other messages, and responses nobody waits for, are dropped.
    fn deliver(&self, message: Value) {
        let mut calls = self.calls();
        let is_response = message.get("method").is_none()
            && (message.get("result").is_some() || message.get("error").is_some());
        if is_response {
            let id = message.get("id").and_then(Value::as_u64);
            if let Some(waiter) = id.and_then(|id| calls.waiting.remove(&id)) {
                calls.last_used = Instant::now();
                if let Some(reply) = waiter.reply {
                    let _ = reply.send(message);
                }
            }
            return;
        }
        let updates: Vec<_> = calls
            .waiting
            .values()
            .filter(|waiter| waiter.reply.is_some())
            .filter_map(|waiter| Some((waiter.progress.clone()?, &waiter.sent)))
            .filter_map(|(sink, sent)| Some((sink, progress_for(&message, sent)?)))
            .collect();
        drop(calls);
        for (sink, update) in updates {
            sink(update);
        }
    }

    /// Whether the CLI has nothing in flight and hasn't for `idle`.
    fn idle_for(calls: &Calls, idle: Duration) -> bool {
        calls.waiting.is_empty() && calls.last_used.elapsed() >= idle
    }

    /// Whether nobody waits for any of the requests in flight any more, and one of them is
    /// past its time: the CLI may be stuck, and only holds slots.
    fn hung(calls: &Calls) -> bool {
        let now = Instant::now();
        !calls.waiting.is_empty()
            && calls.waiting.values().all(|waiter| waiter.reply.is_none())
            && calls.waiting.values().any(|waiter| now >= waiter.deadline)
    }
}

/// A request sent, until its response comes. Dropping it stops waiting: the response is
/// dropped when it comes, and the request keeps its slot until then.
struct Expected {
    shared: Arc<Shared>,
    id: u64,
    reply: oneshot::Receiver<Value>,
}

impl Drop for Expected {
    fn drop(&mut self) {
        if let Some(waiter) = self.shared.calls().waiting.get_mut(&self.id) {
            waiter.reply = None;
        }
    }
}

/// Set once the caller of [`Conn::write`] is done with it, or stopped waiting.
#[derive(Default)]
struct Abandoned(Arc<AtomicBool>);

impl Drop for Abandoned {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// The time left until `deadline`.
fn left(deadline: Instant) -> Duration {
    deadline.saturating_duration_since(Instant::now())
}

/// A message the CLI didn't answer within `timeout`; not sent again.
fn late(timeout: Duration) -> Failure {
    Failure {
        text: format!(
            "the Work IQ CLI did not answer in {} seconds",
            timeout.as_secs()
        ),
        retry: false,
    }
}

/// A running CLI. Dropping it kills the CLI.
struct Conn {
    child: Mutex<Child>,
    /// Taken when the CLI is being stopped.
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    shared: Arc<Shared>,
    reader: JoinHandle<()>,
    watcher: std::sync::Mutex<Option<JoinHandle<()>>>,
    /// Ends with the CLI's last words on stderr when the CLI stops.
    stderr: Mutex<Option<JoinHandle<String>>>,
    farewell: OnceCell<String>,
}

impl Drop for Conn {
    fn drop(&mut self) {
        self.reader.abort();
        if let Some(watcher) = self
            .watcher
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            watcher.abort();
        }
    }
}

impl Conn {
    /// Whether it takes requests: not closed, and the CLI hasn't exited.
    fn is_open(&self) -> bool {
        let exited = self
            .child
            .try_lock()
            .is_ok_and(|mut child| !matches!(child.try_wait(), Ok(None)));
        !exited && !self.shared.calls().closed
    }

    /// Waits for the response to `sent` (whose id is `id`) from now on, until `deadline`; it
    /// gets `progress`.
    fn expect(
        &self,
        id: u64,
        sent: &Value,
        progress: Option<ProgressSink>,
        deadline: Instant,
        slot: Option<Arc<OwnedSemaphorePermit>>,
    ) -> Result<Expected, Failure> {
        let (reply, receiver) = oneshot::channel();
        let mut calls = self.shared.calls();
        if calls.closed {
            return Err(Failure {
                text: "the Work IQ CLI stopped without answering".to_string(),
                retry: true,
            });
        }
        if calls.waiting.contains_key(&id) {
            return Err(Failure {
                text: format!("request {id} to the Work IQ CLI is already waiting for an answer"),
                retry: false,
            });
        }
        calls.last_used = Instant::now();
        calls.waiting.insert(
            id,
            Waiter {
                sent: sent.clone(),
                progress,
                reply: Some(reply),
                deadline,
                _slot: slot,
            },
        );
        Ok(Expected {
            shared: self.shared.clone(),
            id,
            reply: receiver,
        })
    }

    /// Writes `message`, the request `id` if it has one, as one line. A task of its own writes
    /// it, so a caller that stops waiting never leaves half a line for the next message; one
    /// that stops waiting before the line is begun leaves it unsent, and no longer waits for
    /// its response.
    async fn write(&self, message: &Value, id: Option<u64>) -> io::Result<()> {
        let mut line = serde_json::to_vec(message)?;
        line.push(b'\n');
        let stdin = self.stdin.clone();
        let shared = self.shared.clone();
        let abandoned = Abandoned::default();
        let gone = abandoned.0.clone();
        let written = tokio::spawn(async move {
            let mut stdin = stdin.lock().await;
            if gone.load(Ordering::SeqCst) {
                if let Some(id) = id {
                    shared.calls().waiting.remove(&id);
                }
                return Err(io::ErrorKind::Interrupted.into());
            }
            let Some(stdin) = stdin.as_mut() else {
                return Err(io::ErrorKind::BrokenPipe.into());
            };
            stdin.write_all(&line).await?;
            stdin.flush().await
        });
        let written = written.await.unwrap_or_else(|e| Err(io::Error::other(e)));
        drop(abandoned);
        written
    }

    /// Writes `message` as [`Conn::write`] does, by `deadline`. A CLI that hasn't taken it by
    /// then has stopped reading: it is stopped, and the message, which it may have begun to
    /// take, fails without being sent again.
    async fn write_by(
        &self,
        message: &Value,
        id: Option<u64>,
        deadline: Instant,
        timeout: Duration,
    ) -> Result<(), Failure> {
        match tokio::time::timeout(left(deadline), self.write(message, id)).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => Err(self.stopped(Some(&error)).await),
            Err(_) => {
                self.shared.close(None);
                self.kill().await;
                Err(late(timeout))
            }
        }
    }

    /// Kills the CLI and waits a little for it to end, so it leaves no zombie behind while
    /// the transport keeps it.
    async fn kill(&self) {
        let mut child = self.child.lock().await;
        let _ = child.start_kill();
        let _ = tokio::time::timeout(EXIT_WAIT, child.wait()).await;
    }

    /// Stops the CLI, and the requests still waiting learn that it stopped, if `now` holds of
    /// its calls (checked as they are closed: see [`Shared::close_if`]). Whether it stopped it.
    async fn stop_if(&self, now: impl FnOnce(&Calls) -> bool) -> bool {
        if !self.shared.close_if(now) {
            return false;
        }
        self.kill().await;
        true
    }

    /// Stops the CLI if it only holds slots for calls nobody waits for, one of them late.
    async fn stop_if_hung(&self) {
        self.stop_if(Shared::hung).await;
    }

    /// The CLI stopped or broke the pipe (`error`, if not seen by the reader): ends it, and
    /// says what it said on stderr.
    async fn stopped(&self, error: Option<&io::Error>) -> Failure {
        self.shared.close(None);
        let read_error = self.shared.calls().read_error.clone();
        let mut text = "the Work IQ CLI stopped without answering".to_string();
        let detail = error
            .filter(|error| error.kind() != io::ErrorKind::UnexpectedEof)
            .map(ToString::to_string)
            .or(read_error);
        if let Some(detail) = detail {
            text.push_str(&format!(" ({detail})"));
        }
        let tail = self.farewell().await.trim();
        if !tail.is_empty() {
            text.push_str(&format!(": {tail}"));
        }
        self.kill().await;
        Failure { text, retry: true }
    }

    /// What the CLI said last on stderr, once it ended (waiting a little for that).
    async fn farewell(&self) -> &str {
        self.farewell
            .get_or_init(|| async {
                self.stdin.lock().await.take();
                let _ = tokio::time::timeout(EXIT_WAIT, self.child.lock().await.wait()).await;
                let Some(stderr) = self.stderr.lock().await.take() else {
                    return String::new();
                };
                match tokio::time::timeout(EXIT_WAIT, stderr).await {
                    Ok(Ok(tail)) => tail,
                    _ => String::new(),
                }
            })
            .await
    }
}

#[derive(Default)]
struct State {
    conn: Option<Arc<Conn>>,
    /// What the CLI was told to start its session: `initialize` and `initialized`. A CLI that
    /// is started again gets them again before the message that was being sent.
    handshake: Vec<Value>,
    /// The result of the last successful `initialize`.
    initialized: Option<Value>,
}

/// Why a message did not get through, and whether a new CLI process may try it again.
struct Failure {
    text: String,
    retry: bool,
}

/// Runs the Work IQ CLI as a child process and talks to it over its stdin and stdout. Reads
/// run together, up to [`MAX_IN_FLIGHT`]; other messages one at a time. The child is started
/// again once if it exits during a message, stopped after it has been idle a while, and
/// killed when the transport is dropped.
pub struct StdioTransport {
    program: OsString,
    /// What comes before the CLI's own arguments (`-y @microsoft/workiq` for npx).
    base: Vec<OsString>,
    account: Option<String>,
    /// [`MAX_IN_FLIGHT`] slots: a read takes one, any other message all of them. Fair, so a
    /// message waits for those sent before it.
    slots: Arc<Semaphore>,
    idle_limit: Duration,
    /// Held only to find or start the CLI, never while a message waits for its response.
    state: Mutex<State>,
}

impl StdioTransport {
    /// The Work IQ CLI (see [`cli_command`]) running `mcp`, with `--account` when the account
    /// is given.
    pub fn new(program: Option<&Path>, account: Option<&str>) -> Self {
        let (program, base) = cli_command(program);
        Self::with_command(program, &base, account)
    }

    /// Starts `program` with `args` in place of the CLI, for tests: then `mcp` and
    /// `--account`, as for the CLI.
    pub fn with_command(
        program: impl Into<OsString>,
        args: &[&str],
        account: Option<&str>,
    ) -> Self {
        StdioTransport {
            program: program.into(),
            base: args.iter().map(OsString::from).collect(),
            account: account.map(str::to_string),
            slots: Arc::new(Semaphore::new(MAX_IN_FLIGHT)),
            idle_limit: IDLE_LIMIT,
            state: Mutex::new(State::default()),
        }
    }

    /// Stops the CLI once it has had nothing in flight for `limit` (10 minutes by default).
    pub fn with_idle_limit(mut self, limit: Duration) -> Self {
        self.idle_limit = limit;
        self
    }

    /// The account the CLI signs in with when it is given none: `defaultAccount` in what
    /// `workiq config show` prints, if it says (best effort).
    pub async fn default_account(&self) -> Option<String> {
        let mut command = Command::new(&self.program);
        command.args(&self.base).args(["config", "show"]);
        for var in INHERITED_CREDENTIAL_VARS {
            command.env_remove(var);
        }
        command
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let out = tokio::time::timeout(LOOKUP_TIMEOUT, command.output())
            .await
            .ok()?
            .ok()?;
        out.status
            .success()
            .then(|| default_account_in(&String::from_utf8_lossy(&out.stdout)))
            .flatten()
    }

    /// The user the CLI reported in its `initialize` reply (`serverInfo.user`, else
    /// `serverInfo.upn`), when it did.
    pub async fn reported_user(&self) -> Option<String> {
        let state = self.state.lock().await;
        let info = state.initialized.as_ref()?.get("serverInfo")?;
        ["user", "upn"]
            .iter()
            .find_map(|key| info.get(*key).and_then(Value::as_str))
            .map(str::trim)
            .filter(|user| !user.is_empty())
            .map(str::to_string)
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command.args(&self.base).arg("mcp");
        if let Some(account) = &self.account {
            command.arg("--account").arg(account);
        }
        for var in INHERITED_CREDENTIAL_VARS {
            command.env_remove(var);
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env(MODEL_SHELL_VAR, "1")
            .kill_on_drop(true);
        command
    }

    fn spawn(&self) -> Result<Arc<Conn>, Failure> {
        let failed = |text: String| Failure { text, retry: false };
        let mut child = self
            .command()
            .spawn()
            .map_err(|e| failed(start_error(&self.program, &e)))?;
        let pipes = (child.stdin.take(), child.stdout.take(), child.stderr.take());
        let (Some(stdin), Some(stdout), Some(stderr)) = pipes else {
            return Err(failed("could not connect to the Work IQ CLI".to_string()));
        };
        let shared = Arc::new(Shared::new());
        let conn = Arc::new(Conn {
            child: Mutex::new(child),
            stdin: Arc::new(Mutex::new(Some(stdin))),
            reader: tokio::spawn(read_replies(BufReader::new(stdout), shared.clone())),
            shared,
            watcher: std::sync::Mutex::new(None),
            stderr: Mutex::new(Some(tokio::spawn(read_tail(stderr)))),
            farewell: OnceCell::new(),
        });
        let watcher = tokio::spawn(watch(Arc::downgrade(&conn), self.idle_limit));
        *conn.watcher.lock().unwrap_or_else(PoisonError::into_inner) = Some(watcher);
        Ok(conn)
    }

    /// The slots a message needs: one for a read, all of them for anything else. Says on
    /// `sink` whether it has to wait for them, and when it has them.
    async fn slots_for(&self, message: &Value, sink: Option<&SlotSink>) -> OwnedSemaphorePermit {
        let wanted = if runs_alongside(message) {
            1
        } else {
            MAX_IN_FLIGHT as u32
        };
        let permit = match self.slots.clone().try_acquire_many_owned(wanted) {
            Ok(permit) => permit,
            Err(_) => {
                if let Some(sink) = sink {
                    sink(Slot::Waiting);
                }
                self.slots
                    .clone()
                    .acquire_many_owned(wanted)
                    .await
                    .expect("the slots are never closed")
            }
        };
        if let Some(sink) = sink {
            sink(Slot::Running);
        }
        permit
    }

    /// The running CLI, starting it first when it isn't. A freshly started CLI first gets
    /// the handshake again when `replay`. Fails if that isn't done by `deadline`, of a
    /// message that waits up to `timeout`.
    async fn connection(
        &self,
        replay: bool,
        deadline: Instant,
        timeout: Duration,
    ) -> Result<Arc<Conn>, Failure> {
        let Ok(mut state) = tokio::time::timeout(left(deadline), self.state.lock()).await else {
            return Err(late(timeout));
        };
        if let Some(conn) = state.conn.as_ref().filter(|conn| conn.is_open()) {
            return Ok(conn.clone());
        }
        state.conn = None;
        let conn = self.spawn()?;
        if replay {
            for step in state.handshake.clone() {
                let id = step.get("id").and_then(Value::as_u64);
                let expected = match id {
                    Some(id) => Some(conn.expect(id, &step, None, deadline, None)?),
                    None => None,
                };
                conn.write_by(&step, id, deadline, timeout).await?;
                if let Some(expected) = expected {
                    response(&conn, expected, deadline, timeout).await?;
                }
            }
        }
        state.conn = Some(conn.clone());
        Ok(conn)
    }

    /// Sends `outgoing` and waits for the response, starting the CLI first when it isn't
    /// running; all of it within the message's timeout. `written` says whether the message
    /// was written to a CLI. `resent`: the message is being sent again, so the slot sink
    /// hears when it runs again.
    async fn attempt(
        &self,
        outgoing: &Outgoing,
        replay: bool,
        slot: &Arc<OwnedSemaphorePermit>,
        written: &mut bool,
        resent: bool,
    ) -> Result<Option<Value>, Failure> {
        let timeout = outgoing.timeout.unwrap_or(REQUEST_TIMEOUT);
        let deadline = Instant::now() + timeout;
        let conn = self.connection(replay, deadline, timeout).await?;
        if resent && let Some(sink) = &outgoing.slot {
            sink(Slot::Running);
        }
        let message = &outgoing.message;
        let expected = match outgoing.expect_id {
            Some(id) => {
                let progress = outgoing.progress.clone();
                Some(conn.expect(id, message, progress, deadline, Some(slot.clone()))?)
            }
            None => None,
        };
        conn.write_by(message, outgoing.expect_id, deadline, timeout)
            .await?;
        *written = true;
        match expected {
            Some(expected) => Ok(Some(response(&conn, expected, deadline, timeout).await?)),
            None => Ok(None),
        }
    }
}

/// The response `expected` waits for, until `deadline`, of a message that waits up to
/// `timeout`. A CLI that stops fails it; one that doesn't answer in time is stopped if nobody
/// else waits for it.
async fn response(
    conn: &Conn,
    mut expected: Expected,
    deadline: Instant,
    timeout: Duration,
) -> Result<Value, Failure> {
    match tokio::time::timeout(left(deadline), &mut expected.reply).await {
        Ok(Ok(body)) => Ok(body),
        Ok(Err(_)) => Err(conn.stopped(None).await),
        Err(_) => {
            drop(expected);
            conn.stop_if_hung().await;
            Err(late(timeout))
        }
    }
}

#[async_trait]
impl Transport for StdioTransport {
    fn is_cli(&self) -> bool {
        true
    }

    async fn send(&self, outgoing: Outgoing) -> Result<Incoming, WorkIqError> {
        let ids = RequestIds {
            client_request_id: Some(outgoing.client_request_id.clone()),
            ..RequestIds::default()
        };
        let message = &outgoing.message;
        let method = message.get("method").and_then(Value::as_str).unwrap_or("");
        let replay = method != "initialize";
        // Kept through a second attempt, so the CLI never has more in flight than its slots.
        let slot = Arc::new(self.slots_for(message, outgoing.slot.as_ref()).await);
        let mut written = false;
        let mut outcome = self
            .attempt(&outgoing, replay, &slot, &mut written, false)
            .await;
        // A change that may have reached the CLI before it stopped is not sent again.
        let again = outcome
            .as_ref()
            .err()
            .is_some_and(|failure| failure.retry && !(written && is_change(message)));
        if again {
            if let Some(sink) = &outgoing.slot {
                sink(Slot::Retrying);
            }
            written = false;
            outcome = self
                .attempt(&outgoing, replay, &slot, &mut written, true)
                .await;
        }
        let body = outcome.map_err(|failure| WorkIqError::transport(failure.text, ids.clone()))?;
        let result = body.as_ref().and_then(|body| body.get("result")).cloned();
        if method == "initialize" && result.is_some() {
            let mut state = self.state.lock().await;
            state.handshake = vec![message.clone()];
            state.initialized = result;
        } else if method == "notifications/initialized" {
            self.state.lock().await.handshake.push(message.clone());
        }
        Ok(Incoming {
            body,
            session_id: None,
            ids,
        })
    }
}

/// Reads what the CLI writes and hands it out (see [`Shared::deliver`]) until it ends; then
/// the requests still waiting learn that the CLI stopped. Lines that aren't JSON are skipped.
async fn read_replies(mut stdout: BufReader<ChildStdout>, shared: Arc<Shared>) {
    let mut line = Vec::new();
    let error = loop {
        line.clear();
        match stdout.read_until(b'\n', &mut line).await {
            Ok(0) => break None,
            Ok(_) => {}
            Err(error) => break Some(error.to_string()),
        }
        if let Ok(message) = serde_json::from_slice::<Value>(&line) {
            shared.deliver(message);
        }
    };
    shared.close(error);
}

/// Stops the CLI of `conn` once it has had nothing in flight for `idle`, or only calls
/// nobody waits for any more, one of them late; ends with it.
async fn watch(conn: Weak<Conn>, idle: Duration) {
    let every = idle.min(WATCH_EVERY);
    loop {
        tokio::time::sleep(every).await;
        let Some(conn) = conn.upgrade() else {
            return;
        };
        if conn.shared.calls().closed {
            return;
        }
        let stuck = |calls: &Calls| Shared::idle_for(calls, idle) || Shared::hung(calls);
        if conn.stop_if(stuck).await {
            return;
        }
    }
}

/// What the CLI printed on stderr last.
async fn read_tail(stderr: ChildStderr) -> String {
    let mut reader = BufReader::new(stderr);
    let mut tail: Vec<u8> = Vec::new();
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line).await {
            Ok(0) | Err(_) => break,
            Ok(_) => tail.extend_from_slice(&line),
        }
        if tail.len() > STDERR_KEPT {
            let excess = tail.len() - STDERR_KEPT;
            tail.drain(..excess);
        }
    }
    String::from_utf8_lossy(&tail).into_owned()
}

fn start_error(program: &OsStr, error: &io::Error) -> String {
    format!(
        "could not start the Work IQ CLI ({}): {error}; install it with `npm install -g \
         @microsoft/workiq` and sign in again (`proofkin auth login workiq --cli`, with \
         `--cli-path` if it isn't found), or install Node.js so that `npx` works",
        program.to_string_lossy()
    )
}

/// Whether `message` is a call of a tool that may change things in Microsoft 365, or isn't
/// known to only read.
fn is_change(message: &Value) -> bool {
    let is_call = message.get("method").and_then(Value::as_str) == Some("tools/call");
    let reads = message
        .pointer("/params/name")
        .and_then(Value::as_str)
        .is_some_and(|name| READ_TOOLS.contains(&name));
    is_call && !reads
}

/// Whether `message` may be in flight with others: the tools list, or a call of a tool that
/// only reads. Everything else, the handshake and notifications included, runs alone.
fn runs_alongside(message: &Value) -> bool {
    match message.get("method").and_then(Value::as_str) {
        Some("tools/list") => true,
        Some("tools/call") => !is_change(message),
        _ => false,
    }
}

/// The first file called `name` in a PATH directory (with the extensions Windows runs).
fn find_on_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    let extensions: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string())
            .split(';')
            .filter(|ext| !ext.is_empty())
            .map(str::to_string)
            .collect()
    } else {
        vec![String::new()]
    };
    for dir in std::env::split_paths(&paths) {
        for ext in &extensions {
            let path = dir.join(format!("{name}{ext}"));
            if path.is_file() {
                return Some(path);
            }
        }
    }
    None
}

/// The command that runs the Work IQ CLI, and what comes before its own arguments: the CLI
/// at `program` if it is still there, else `workiq` on the PATH, else `npx -y
/// @microsoft/workiq` (which fetches it from the npm registry).
pub fn cli_command(program: Option<&Path>) -> (OsString, Vec<&'static str>) {
    let found = program
        .filter(|path| path.is_file())
        .map(Path::to_path_buf)
        .or_else(|| find_on_path("workiq"));
    match found {
        Some(path) => (path.into_os_string(), Vec::new()),
        None => {
            let npx = find_on_path("npx").unwrap_or_else(|| PathBuf::from("npx"));
            (npx.into_os_string(), vec!["-y", "@microsoft/workiq"])
        }
    }
}

/// Where the Work IQ CLI is: `workiq` on the PATH, else where npm installs global commands
/// (`npm prefix -g`), which a Node version manager may keep off the PATH.
pub async fn find_cli() -> Option<PathBuf> {
    if let Some(path) = find_on_path("workiq") {
        return Some(path);
    }
    let npm = find_on_path("npm")?;
    let mut command = Command::new(npm);
    command
        .args(["prefix", "-g"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(LOOKUP_TIMEOUT, command.output())
        .await
        .ok()?
        .ok()?;
    let prefix = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !prefix.is_empty())
        .then(|| in_npm_prefix(Path::new(&prefix)))
        .flatten()
}

/// The Work IQ CLI npm installed globally under `prefix`, if it is there: `workiq.cmd` in
/// it on Windows, `bin/workiq` elsewhere.
pub fn in_npm_prefix(prefix: &Path) -> Option<PathBuf> {
    let path = if cfg!(windows) {
        prefix.join("workiq.cmd")
    } else {
        prefix.join("bin").join("workiq")
    };
    path.is_file().then_some(path)
}

/// The `defaultAccount` that `workiq config show` printed (`key=value` lines), if any.
pub fn default_account_in(shown: &str) -> Option<String> {
    shown
        .lines()
        .find_map(|line| line.trim().strip_prefix("defaultAccount="))
        .map(str::trim)
        .filter(|account| {
            !account.is_empty() && account.len() <= 256 && !account.contains(char::is_whitespace)
        })
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SLOW_CLI: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/workiq_slow_mcp.py"
    );

    fn python() -> &'static str {
        if cfg!(windows) { "python" } else { "python3" }
    }

    /// The synthetic slow fake CLI, keeping its record in `state`.
    fn slow_cli(state: &Path) -> StdioTransport {
        StdioTransport::with_command(python(), &[SLOW_CLI, state.to_str().unwrap()], None)
    }

    #[test]
    fn the_cli_is_marked_as_a_models_process() {
        let command = slow_cli(Path::new("state")).command();
        let mark = (MODEL_SHELL_VAR.as_ref(), Some("1".as_ref()));
        assert!(command.as_std().get_envs().any(|var| var == mark));
    }

    /// A `retrieve` of `query`, with id `id`, that waits up to `timeout`.
    fn read(id: u64, query: &str, timeout: Duration) -> Outgoing {
        Outgoing {
            message: json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call",
                "params": { "name": "retrieve", "arguments": { "query": query } } }),
            expect_id: Some(id),
            session_id: None,
            protocol_version: None,
            bearer: String::new(),
            client_request_id: format!("request-{id}"),
            progress: None,
            timeout: Some(timeout),
            slot: None,
        }
    }

    /// The keys of the calls the fake CLI received, from its record in `state`.
    fn received(state: &Path) -> Vec<String> {
        std::fs::read_to_string(state.join("calls.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|call| call["event"] == "received")
            .map(|call| call["key"].as_str().unwrap().to_string())
            .collect()
    }

    async fn running(transport: &StdioTransport) -> Arc<Conn> {
        transport.state.lock().await.conn.clone().unwrap()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_request_whose_caller_stops_before_it_is_written_is_never_sent() {
        let state = tempfile::tempdir().unwrap();
        let transport = slow_cli(state.path());
        let wait = Duration::from_secs(20);
        transport.send(read(1, "first", wait)).await.unwrap();
        let conn = running(&transport).await;

        // Another message's line holds the CLI's stdin while the caller gives up.
        let held = conn.stdin.lock().await;
        let gave_up = tokio::time::timeout(
            Duration::from_millis(300),
            transport.send(read(2, "dropped", wait)),
        )
        .await;
        assert!(gave_up.is_err(), "the caller stopped waiting");
        drop(held);
        let after = transport.send(read(3, "after", wait)).await.unwrap();

        assert!(
            after.body.unwrap()["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("after")
        );
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(received(state.path()), ["first", "after"]);
        assert!(
            conn.shared.calls().waiting.is_empty(),
            "nothing waits for it"
        );
        assert_eq!(transport.slots.available_permits(), MAX_IN_FLIGHT);
        assert!(conn.is_open(), "the CLI keeps running for the others");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_cli_that_stops_reading_fails_the_message_in_its_time_and_frees_its_slots() {
        // A CLI that never reads its stdin, so a long message fills the pipe.
        let transport =
            StdioTransport::with_command(python(), &["-c", "import time; time.sleep(60)"], None);
        let mut change = read(1, &"x".repeat(8 << 20), Duration::from_millis(500));
        change.message["params"]["name"] = json!("send_mail");

        let started = Instant::now();
        let failed = tokio::time::timeout(Duration::from_secs(15), transport.send(change))
            .await
            .expect("the message fails in its time, not waiting on the pipe for ever");

        let error = failed.err().expect("the message fails");
        assert!(error.to_string().contains("did not answer"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(transport.slots.available_permits(), MAX_IN_FLIGHT);
        let conn = running(&transport).await;
        assert!(!conn.is_open(), "the stuck CLI was stopped");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_idle_cli_is_reaped_when_it_is_stopped() {
        let state = tempfile::tempdir().unwrap();
        let transport = slow_cli(state.path()).with_idle_limit(Duration::from_millis(200));
        transport
            .send(read(1, "first", Duration::from_secs(20)))
            .await
            .unwrap();
        let conn = running(&transport).await;

        let deadline = Instant::now() + Duration::from_secs(10);
        // Never `try_wait`: only the stop itself may reap the CLI.
        while conn.child.lock().await.id().is_some() {
            assert!(
                Instant::now() < deadline,
                "the stopped CLI was never waited for"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(conn.shared.calls().closed);
    }

    #[test]
    fn the_cli_is_found_where_npm_installs_it_and_names_its_default_account() {
        let prefix = tempfile::tempdir().unwrap();
        assert_eq!(in_npm_prefix(prefix.path()), None);
        let cli = if cfg!(windows) {
            prefix.path().join("workiq.cmd")
        } else {
            std::fs::create_dir(prefix.path().join("bin")).unwrap();
            prefix.path().join("bin").join("workiq")
        };
        std::fs::write(&cli, "").unwrap();
        assert_eq!(in_npm_prefix(prefix.path()), Some(cli.clone()));
        // A CLI found before is used while it is there.
        assert_eq!(cli_command(Some(&cli)), (cli.into_os_string(), Vec::new()));

        let shown = "isMSITTenant=true\r\ndefaultAccount=alice@contoso.example\r\n";
        assert_eq!(
            default_account_in(shown).as_deref(),
            Some("alice@contoso.example")
        );
        for none in [
            "",
            "isMSITTenant=true",
            "defaultAccount=",
            "defaultAccount=a b",
        ] {
            assert_eq!(default_account_in(none), None, "{none:?}");
        }
    }
}
