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
use crate::evidence::CheckProgress;
use crate::mcp::McpServer;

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
/// `checks` (name, command) in the task's workspace `dir`.
pub fn server(program: &Path, dir: &Path, checks: &[(String, String)]) -> Result<McpServer> {
    let mut args = vec![
        "task-checks".to_owned(),
        "--dir".to_owned(),
        dir.display().to_string(),
    ];
    for (name, command) in checks {
        args.push("--check".to_owned());
        args.push(format!("{name}={command}"));
    }
    // The provider may start the server in a different directory or with a different
    // environment. Give it the same queue and limits as the worker's own checks.
    let slots = CheckSlots::for_user()?;
    Ok(McpServer {
        env: BTreeMap::from([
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
        ]),
        tools: vec![TOOL.to_owned()],
        timeout_secs: Some(CALL_TIMEOUT.as_secs()),
        ..McpServer::local(program.display().to_string(), args)
    })
}

/// The server: the checks (name → command), where they run, and how many runs were made.
pub struct Checks {
    dir: PathBuf,
    checks: BTreeMap<String, String>,
    runs: u32,
    slots: Result<CheckSlots>,
}

impl Checks {
    pub fn new(dir: PathBuf, checks: BTreeMap<String, String>) -> Self {
        Self {
            dir,
            checks,
            runs: 0,
            slots: CheckSlots::for_user(),
        }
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
        json!({ "tools": [{
            "name": TOOL,
            "title": "Run one of the step's checks",
            "description": format!(
                "Runs one of the checks this step is checked with ({}) in your workspace, as the runtime will after you finish, and says whether it passed, with the end of its output. Use it to find mistakes while you work. At most {MAX_RUNS} runs, each up to {} minutes; only the runs after you finish count.",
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
        let (r, waited) = crate::evidence::run_check_in(
            self.slots.as_ref(),
            name,
            command,
            &self.dir,
            RUN_TIMEOUT,
            |state| {
                if matches!(state, CheckProgress::Starting) {
                    self.runs += 1;
                }
            },
        )
        .await;
        let how = match r.exit_code {
            Some(code) => format!("exit code {code}"),
            None => "it timed out or couldn't start".to_owned(),
        };
        let output = crate::redact::redact(&r.output).0;
        let waited = waited.map_or_else(String::new, |d| {
            format!(
                "; waited {:.1} s for a check slot on this machine",
                d.as_secs_f64()
            )
        });
        said(
            format!(
                "check {name} {} ({how}, {:.1} s){waited}; {} of {MAX_RUNS} runs left\n\n{}",
                if r.passed { "passed" } else { "failed" },
                r.millis as f64 / 1000.0,
                MAX_RUNS - self.runs,
                if output.trim().is_empty() {
                    "(no output)"
                } else {
                    output.trim_end()
                }
            ),
            !r.passed,
        )
    }
}

/// Serves `checks` over stdin and stdout, a JSON-RPC message per line, until stdin closes
/// (`proofkin task-checks`).
pub async fn serve(dir: PathBuf, checks: BTreeMap<String, String>) -> Result<()> {
    serve_on(
        tokio::io::stdin(),
        tokio::io::stdout(),
        Checks::new(dir, checks),
    )
    .await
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
}
