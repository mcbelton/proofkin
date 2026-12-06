//! The step's checks as a tool for its model: a small MCP server over stdio,
//! `proofkin task-checks`, which a worker starts for a task that asks for checks its
//! folder defines (see [`crate::agent`]). Its one tool, [`TOOL`], runs one of them in the
//! task's workspace and says how it went, so the model learns of a mistake while it works
//! instead of from a failed attempt. What it learns is never evidence: the runtime runs
//! the checks again after the model, and only those runs count.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::{Value, json};
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, Lines,
};
use tokio::time::{Instant, MissedTickBehavior};

use crate::check_slots::{CheckSlots, QUICK_SECS_ENV, SLOTS_ENV};
use crate::evidence::{CheckProgress, CheckResult};
use crate::mcp::McpServer;
use crate::spec::DEPS;

/// The server's name in the task's MCP servers.
pub const SERVER: &str = "proofkin-checks";
/// Its one tool.
pub const TOOL: &str = "run_check";
/// The most times a task's model may run checks.
pub const MAX_RUNS: u32 = 10;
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
/// `checks` (name, command) in the task's workspace `dir`. In a step checked with `deps`,
/// `deps` is what the workspace's Cargo manifests were ([`manifests`]) when `deps` last ran
/// in the task, or when it started: a check after one changed runs `deps` first.
pub fn server(
    program: &Path,
    dir: &Path,
    checks: &[(String, String)],
    deps: Option<&str>,
) -> Result<McpServer> {
    let mut args = vec![
        "task-checks".to_owned(),
        "--dir".to_owned(),
        dir.display().to_string(),
    ];
    for (name, command) in checks {
        args.push("--check".to_owned());
        args.push(format!("{name}={command}"));
    }
    if let Some(manifests) = deps {
        args.push(DEPS_ARG.to_owned());
        args.push(manifests.to_owned());
    }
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

/// The argument of [`server`] that says what the manifests were when `deps` last ran.
const DEPS_ARG: &str = "--deps";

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

/// The server: the checks (name → command), where they run, and how many runs were made.
pub struct Checks {
    dir: PathBuf,
    checks: BTreeMap<String, String>,
    /// In a step checked with `deps`: what the manifests were when it last ran.
    deps: Option<String>,
    runs: u32,
    slots: Result<CheckSlots>,
}

impl Checks {
    pub fn new(dir: PathBuf, checks: BTreeMap<String, String>) -> Self {
        Self {
            dir,
            checks,
            deps: None,
            runs: 0,
            slots: CheckSlots::for_user(),
        }
    }

    /// These checks in a step checked with `deps` too, which last ran (or the task started)
    /// when the workspace's manifests were `manifests` ([`manifests`]): a check after one
    /// changes runs `deps` first, as the runtime does after the model.
    pub fn with_deps(mut self, manifests: String) -> Self {
        self.deps = Some(manifests);
        self
    }

    /// The reply to JSON-RPC message `message`, if it takes one (notifications don't).
    pub async fn handle(&mut self, message: &Value) -> Option<Value> {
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
            "tools/call" => self.call(&message["params"]).await,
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

    fn tools(&self) -> Value {
        let names: Vec<&String> = self.checks.keys().collect();
        let deps = if self.deps.is_some() {
            " This step is checked with deps too: after you change a Cargo.toml, a run first runs deps (cargo metadata), which updates Cargo.lock, and says what changed in it; if deps fails, the check doesn't run."
        } else {
            ""
        };
        json!({ "tools": [{
            "name": TOOL,
            "title": "Run one of the step's checks",
            "description": format!(
                "Runs one of the checks this step is checked with ({}) in your workspace, as the runtime will after you finish, and says whether it passed, with the end of its output. Use it to find mistakes while you work. At most {MAX_RUNS} runs, each up to {} minutes; only the runs after you finish count.{deps}",
                names.iter().map(|n| n.as_str()).collect::<Vec<_>>().join(", "),
                RUN_TIMEOUT.as_secs() / 60
            ),
            "inputSchema": {
                "type": "object",
                "properties": { "name": { "type": "string", "enum": names, "description": "The check to run" } },
                "required": ["name"],
                "additionalProperties": false,
            },
            "annotations": { "readOnlyHint": false, "openWorldHint": false },
        }] })
    }

    async fn call(&mut self, params: &Value) -> Value {
        let said = |text: String, error: bool| json!({ "content": [{ "type": "text", "text": text }], "isError": error });
        if params["name"].as_str() != Some(TOOL) {
            return said(format!("there is no tool {}", params["name"]), true);
        }
        let name = params["arguments"]["name"].as_str().unwrap_or_default();
        let Some(command) = self.checks.get(name) else {
            let names: Vec<&str> = self.checks.keys().map(String::as_str).collect();
            return said(
                format!(
                    "there is no check {name:?}; this step's checks are: {}",
                    names.join(", ")
                ),
                true,
            );
        };
        if self.runs >= MAX_RUNS {
            return said(
                format!(
                    "you ran checks {MAX_RUNS} times already, the most a task may: finish your work, and the runtime runs them after you"
                ),
                true,
            );
        }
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
        // A call is one run, deps and all.
        let mut started = false;
        let mut count = |state: CheckProgress| {
            if matches!(state, CheckProgress::Starting) && !std::mem::replace(&mut started, true) {
                self.runs += 1;
            }
        };
        let mut first = String::new();
        if let Some((why, now)) = deps {
            let (r, waited) = crate::evidence::refresh_cargo_lock_in(
                self.slots.as_ref(),
                &self.dir,
                None,
                RUN_TIMEOUT,
                &mut count,
            )
            .await;
            let how = how_it_went(DEPS, &r, waited);
            if !r.passed {
                return said(
                    format!(
                        "{how}; it ran first, as {why}, and check {name} didn't run; {} of {MAX_RUNS} runs left\n\n{}",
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
        // A perf check's metrics and what missed come back in its output (none of it kept).
        let (r, waited) = if name == crate::perf::CHECK {
            let (r, _) = crate::perf::run(
                self.slots.as_ref(),
                name,
                command,
                &self.dir,
                RUN_TIMEOUT,
                None,
                None,
                &mut count,
            )
            .await;
            (r, None)
        } else {
            crate::evidence::run_check_in(
                self.slots.as_ref(),
                name,
                command,
                &self.dir,
                RUN_TIMEOUT,
                &mut count,
            )
            .await
        };
        said(
            format!(
                "{first}{}; {} of {MAX_RUNS} runs left\n\n{}",
                how_it_went(name, &r, waited),
                MAX_RUNS - self.runs,
                output_of(&r)
            ),
            !r.passed,
        )
    }
}

/// How a run of check `name` went: whether it passed, its exit code and time, and how long
/// it waited for a check slot on this machine if it did.
fn how_it_went(name: &str, r: &CheckResult, waited: Option<Duration>) -> String {
    let how = match r.exit_code {
        Some(code) => format!("exit code {code}"),
        None => "it timed out or couldn't start".to_owned(),
    };
    let waited = waited.map_or_else(String::new, |d| {
        format!(
            "; waited {:.1} s for a check slot on this machine",
            d.as_secs_f64()
        )
    });
    format!(
        "check {name} {} ({how}, {:.1} s){waited}",
        if r.passed { "passed" } else { "failed" },
        r.millis as f64 / 1000.0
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

/// Serves `checks` over stdin and stdout, a JSON-RPC message per line, until stdin closes
/// (`proofkin task-checks`). In a step checked with `deps`, `deps` is what the workspace's
/// manifests were when it last ran ([`Checks::with_deps`]).
pub async fn serve(
    dir: PathBuf,
    checks: BTreeMap<String, String>,
    deps: Option<String>,
) -> Result<()> {
    let mut server = Checks::new(dir, checks);
    if let Some(manifests) = deps {
        server = server.with_deps(manifests);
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
    loop {
        let message = match waiting.pop_front() {
            Some(message) => message,
            None => match read_message(&mut lines).await? {
                Some(message) => message,
                None => return Ok(()),
            },
        };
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
                let handling = server.handle(&message);
                tokio::pin!(handling);
                loop {
                    tokio::select! {
                        biased;
                        reply = &mut handling => break reply,
                        next = read_message(&mut lines) => {
                            let Some(next) = next? else { return Ok(()) };
                            if let Some(id) = next.as_ref().ok().and_then(cancelled_request) {
                                waiting.retain(|message| {
                                    message.as_ref().ok().and_then(|message| message.get("id"))
                                        != Some(id)
                                });
                                if message.get("id") == Some(id) {
                                    // Dropping the call stops its process tree without replying.
                                    break None;
                                }
                            } else {
                                waiting.push_back(next);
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
mod tests {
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

    async fn call(server: &mut Checks, name: &str) -> Value {
        let message = check_request(3, name);
        server.handle(&message).await.unwrap()["result"].clone()
    }

    #[tokio::test]
    async fn the_model_runs_the_steps_checks_while_it_works_a_few_times() {
        let dir = tempfile::tempdir().unwrap();
        let mut server = checks(dir.path());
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
        let unknown = call(&mut server, "deploy").await;
        assert_eq!(
            unknown["content"][0]["text"],
            "there is no check \"deploy\"; this step's checks are: lint, test"
        );
        // Runs are counted: an unknown check isn't one.
        for _ in 2..MAX_RUNS {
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
    /// How long a slow-check test may take. It stays well below [`SLOW_CHECK_SECS`], so a
    /// server that waited for the slow check fails it, and leaves a busy machine time to start
    /// the checks' shells (#389).
    const SLOW_TEST_LIMIT: Duration = Duration::from_secs(60);

    async fn with_slow_check(
        client: impl AsyncFnOnce(DuplexStream, Lines<BufReader<DuplexStream>>),
    ) {
        let dir = tempfile::tempdir().unwrap();
        let started = dir.path().join("started.txt");
        let mut server = checks(dir.path());
        let slow = if cfg!(windows) {
            format!("echo started>started.txt & ping -n {SLOW_CHECK_SECS} 127.0.0.1 >nul")
        } else {
            format!("echo started >started.txt; sleep {SLOW_CHECK_SECS}")
        };
        server.checks.insert("slow".into(), slow);
        let (mut input, reader) = tokio::io::duplex(4096);
        let (writer, output) = tokio::io::duplex(4096);
        let client = async move {
            send(&mut input, check_request(1, "slow")).await;
            while !started.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            client(input, BufReader::new(output).lines()).await;
        };
        let (result, ()) = tokio::time::timeout(SLOW_TEST_LIMIT, async {
            tokio::join!(serve_on(reader, writer, server), client)
        })
        .await
        .expect("the slow check should not hold up the server");
        result.unwrap();
    }

    #[tokio::test]
    async fn cancelling_a_running_call_stops_it_without_a_reply_and_counts_the_run() {
        with_slow_check(async |mut input, mut replies| {
            send(&mut input, cancel(1)).await;
            send(&mut input, check_request(2, "test")).await;
            expect_passed(&mut replies, 2, MAX_RUNS - 2).await;
            drop(input);
            assert!(replies.next_line().await.unwrap().is_none());
        })
        .await;
    }

    #[tokio::test]
    async fn cancelling_a_waiting_call_drops_it_without_counting_a_run() {
        with_slow_check(async |mut input, mut replies| {
            send(&mut input, check_request("waiting", "test")).await;
            send(&mut input, check_request(3, "test")).await;
            send(&mut input, cancel("waiting")).await;
            send(&mut input, cancel(1)).await;
            expect_passed(&mut replies, 3, MAX_RUNS - 2).await;
            drop(input);
            assert!(replies.next_line().await.unwrap().is_none());
        })
        .await;
    }

    #[tokio::test]
    async fn closing_the_input_stops_the_running_check_and_ends_the_server() {
        with_slow_check(async |input, mut replies| {
            drop(input);
            assert!(replies.next_line().await.unwrap().is_none());
        })
        .await;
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
        )
        .unwrap();
        assert_eq!(server.command.as_deref(), Some("/opt/proofkin"));
        assert_eq!(
            server.args,
            [
                "task-checks",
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
        let mut with_deps = server(program, root, &[], Some(started.as_str())).unwrap();
        let told = |server: &McpServer| server.args[server.args.len() - 2..].to_vec();
        assert_eq!(told(&with_deps), [DEPS_ARG, started.as_str()]);
        depend_on(root, "added");
        deps_passed(&mut with_deps, root).await;
        let now = manifests(root).await;
        assert_ne!(now, started);
        assert_eq!(told(&with_deps), [DEPS_ARG, now.as_str()]);
        // A server for a step without deps stays as it is.
        let mut without = server(program, root, &[], None).unwrap();
        let args = without.args.clone();
        deps_passed(&mut without, root).await;
        assert_eq!(without.args, args);
    }
}
