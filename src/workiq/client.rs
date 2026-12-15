//! MCP client for Work IQ.
//!
//! The [`Client`] owns the MCP session (`initialize`, `Mcp-Session-Id`, renewal when the server
//! forgets it) and caches `tools/list`. A [`Transport`] carries its JSON-RPC messages:
//! [`HttpTransport`] here for the hosted endpoint, and [`super::stdio::StdioTransport`] for
//! Microsoft's CLI, which runs a few reads at once and everything else alone.

use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use super::audit::{Audit, CallContext};
use super::changes;
use super::document::{failure, number};

mod calls;
mod error;
mod reported;
mod transport;

pub use calls::{CallEvent, CallPhase, CallSink, Client, Tool, ToolResult};
pub(crate) use error::{ACCEPT_EULA, EULA_MESSAGE};
pub use error::{Class, Fix, RequestIds, Who, WorkIqError, WorkIqErrorKind};
use error::{Payload, classify, one_line, without_eula_footer};
pub(crate) use reported::reported_text;
use reported::{
    check_tool_result, error_snippet, first_reported_sentence, redacted_line, text_parts,
};
pub use transport::{
    HttpTransport, Incoming, Outgoing, Progress, ProgressSink, Slot, SlotSink, Transport,
};
pub(crate) use transport::{http_client, http_client_builder, progress_for};

/// Work IQ's hosted MCP endpoint.
pub const DEFAULT_URL: &str = "https://workiq.svc.cloud.microsoft/mcp";
/// The MCP protocol version the client asks for.
pub const PROTOCOL_VERSION: &str = "2025-06-18";

const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// The longest Proofkin waits for an `ask` answer, retries included. It is not sent again
/// once this has passed.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(180);
/// How much longer than its answer limit an `ask` request may take, so the limit is reached
/// first and the request is never sent again after a timeout.
const ANSWER_GRACE: Duration = Duration::from_secs(5);
const TOOL_LIST_RETRY_DELAY: Duration = Duration::from_secs(2);
const ERROR_BODY_CHARS: usize = 300;
/// The longest Proofkin waits for a throttled call; a longer delay is reported instead.
pub const MAX_THROTTLE_WAIT: Duration = Duration::from_secs(60);
/// How many times a throttled call, and a transient failure, is sent again.
pub const MAX_RETRIES: u32 = 2;
const BACKOFF_BASE: Duration = Duration::from_millis(500);

/// The tools that only read. Only these are sent again after a transient failure. Every other
/// tool, the change tools and any tool not listed, is never sent again.
pub const READ_TOOLS: [&str; 8] = [
    "retrieve",
    "ask",
    "fetch",
    "fetch_blob",
    "search_paths",
    "get_schema",
    "list_agents",
    "discover",
];

/// Where bearer tokens come from. Asked once per request, so a refreshed token is used at once.
#[async_trait]
pub trait TokenSource: Send + Sync {
    async fn token(&self) -> Result<String>;

    /// Gets a new token after Work IQ rejected the current one (401). Does nothing by default.
    async fn refresh(&self) -> Result<()> {
        Ok(())
    }
}

/// Waits between attempts. Injected so tests don't wait.
#[async_trait]
pub trait Sleeper: Send + Sync {
    async fn sleep(&self, duration: Duration);
}

/// Sleeps for real.
pub struct TokioSleeper;

#[async_trait]
impl Sleeper for TokioSleeper {
    async fn sleep(&self, duration: Duration) {
        tokio::time::sleep(duration).await;
    }
}

/// A token that never changes (tests).
pub struct FixedToken(pub String);

#[async_trait]
impl TokenSource for FixedToken {
    async fn token(&self) -> Result<String> {
        Ok(self.0.clone())
    }
}

/// What the Work IQ CLI (`workiq mcp`, 1.0.1) answers every tool with, as an error, while its
/// EULA isn't accepted (#2178): its EULA footer first, then the sentence that says so.
#[cfg(test)]
pub(crate) const EULA_REPLY: &str = concat!(
    "---\n\n**Important:** Continued usage of this tool constitutes acceptance of the End ",
    "User License Agreement (EULA) found at https://github.com/microsoft/work-iq\n\nYou must ",
    "accept the EULA before using this tool. Please use the accept_eula tool to continue.",
);

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, AtomicUsize};

    use axum::Router;
    use axum::extract::State;
    use axum::http::{HeaderMap, HeaderValue, StatusCode};
    use axum::response::{IntoResponse, Response};
    use axum::routing::post;

    use super::*;

    pub(super) struct Seen {
        pub(super) method: String,
        pub(super) headers: HeaderMap,
        pub(super) params: Value,
    }

    pub(super) enum Answer {
        Http(u16, String),
        Result(Value),
        RpcError(i64, String),
        /// An event stream: a progress notification for the request's `_meta.progressToken`
        /// at once, then the answer once the test lets it go.
        Streamed(tokio::sync::oneshot::Receiver<()>),
    }

    /// The scripted answer to one `tools/call`.
    pub(super) struct Canned {
        answer: Answer,
        headers: Vec<(&'static str, String)>,
        delay_ms: u64,
    }

    impl Canned {
        pub(super) fn new(answer: Answer) -> Self {
            Canned {
                answer,
                headers: Vec::new(),
                delay_ms: 0,
            }
        }

        pub(super) fn http(status: u16, body: &str) -> Self {
            Self::new(Answer::Http(status, body.to_string()))
        }

        pub(super) fn result(result: Value) -> Self {
            Self::new(Answer::Result(result))
        }

        pub(super) fn ok() -> Self {
            Self::result(json!({ "content": [{ "type": "text", "text": "ok" }], "isError": false }))
        }

        pub(super) fn failed(text: &str) -> Self {
            Self::result(json!({ "content": [{ "type": "text", "text": text }], "isError": true }))
        }

        pub(super) fn rpc_error(code: i64, message: &str) -> Self {
            Self::new(Answer::RpcError(code, message.to_string()))
        }

        pub(super) fn header(mut self, name: &'static str, value: &str) -> Self {
            self.headers.push((name, value.to_string()));
            self
        }

        pub(super) fn delayed(mut self, ms: u64) -> Self {
            self.delay_ms = ms;
            self
        }
    }

    pub(super) struct Fake {
        pub(super) seen: std::sync::Mutex<Vec<Seen>>,
        pub(super) sessions: std::sync::Mutex<Vec<String>>,
        pub(super) tools: std::sync::Mutex<Vec<String>>,
        pub(super) canned: std::sync::Mutex<VecDeque<Canned>>,
        pub(super) counter: AtomicU64,
        pub(super) sse: AtomicBool,
        pub(super) always_404: AtomicBool,
    }

    impl Fake {
        pub(super) fn count(&self, method: &str) -> usize {
            self.seen
                .lock()
                .unwrap()
                .iter()
                .filter(|s| s.method == method)
                .count()
        }

        pub(super) fn header(&self, index: usize, name: &str) -> Option<String> {
            header_of(&self.seen.lock().unwrap()[index].headers, name)
        }
    }

    pub(super) fn header_of(headers: &HeaderMap, name: &str) -> Option<String> {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    }

    async fn handle(State(fake): State<Arc<Fake>>, headers: HeaderMap, body: String) -> Response {
        let message: Value = serde_json::from_str(&body).unwrap();
        let method = message["method"].as_str().unwrap().to_string();
        let n = fake.counter.fetch_add(1, Ordering::SeqCst) + 1;
        fake.seen.lock().unwrap().push(Seen {
            method: method.clone(),
            headers: headers.clone(),
            params: message["params"].clone(),
        });

        let mut out = HeaderMap::new();
        for (name, value) in [
            ("request-id", format!("req-{n}")),
            ("x-ms-request-id", format!("ms-req-{n}")),
            ("x-ms-correlation-id", format!("corr-{n}")),
        ] {
            out.insert(name, HeaderValue::from_str(&value).unwrap());
        }
        if let Some(sent) = headers.get("client-request-id") {
            out.insert("client-request-id", sent.clone());
        }

        if method == "notifications/initialized" {
            return (StatusCode::ACCEPTED, out).into_response();
        }
        let id = message["id"].clone();
        let reply = if method == "initialize" {
            let session = format!("session-{n}");
            fake.sessions.lock().unwrap().push(session.clone());
            out.insert("mcp-session-id", HeaderValue::from_str(&session).unwrap());
            json!({ "jsonrpc": "2.0", "id": id, "result": {
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "fake-workiq", "version": "0" },
            }})
        } else {
            let session = header_of(&headers, "mcp-session-id").unwrap_or_default();
            let known = fake.sessions.lock().unwrap().contains(&session);
            if fake.always_404.load(Ordering::SeqCst) || !known {
                return (StatusCode::NOT_FOUND, out, "unknown session").into_response();
            }
            let canned = if method == "tools/call" {
                fake.canned.lock().unwrap().pop_front()
            } else {
                None
            };
            if let Some(canned) = canned {
                if canned.delay_ms > 0 {
                    tokio::time::sleep(Duration::from_millis(canned.delay_ms)).await;
                }
                for (name, value) in canned.headers {
                    out.insert(name, HeaderValue::from_str(&value).unwrap());
                }
                let (status, body) = match canned.answer {
                    Answer::Streamed(gate) => return streamed(out, &message, gate),
                    Answer::Http(status, body) => (status, body),
                    Answer::Result(result) => (
                        200,
                        json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string(),
                    ),
                    Answer::RpcError(code, message) => (
                        200,
                        json!({ "jsonrpc": "2.0", "id": id,
                            "error": { "code": code, "message": message } })
                        .to_string(),
                    ),
                };
                out.insert("content-type", HeaderValue::from_static("application/json"));
                return (StatusCode::from_u16(status).unwrap(), out, body).into_response();
            }
            match method.as_str() {
                "tools/list" => {
                    let tools: Vec<Value> = fake
                        .tools
                        .lock()
                        .unwrap()
                        .iter()
                        .map(|name| json!({ "name": name, "inputSchema": { "type": "object" } }))
                        .collect();
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": tools } })
                }
                "tools/call" if message["params"]["name"] == "boom" => {
                    json!({ "jsonrpc": "2.0", "id": id,
                        "error": { "code": -32000, "message": "boom" } })
                }
                "tools/call" => json!({ "jsonrpc": "2.0", "id": id, "result": {
                    "content": [{ "type": "text", "text": "ok" }],
                    "structuredContent": message["params"].clone(),
                    "isError": false,
                }}),
                other => panic!("unexpected method {other}"),
            }
        };

        if fake.sse.load(Ordering::SeqCst) {
            let progress = json!({ "jsonrpc": "2.0", "method": "notifications/progress",
                "params": { "progressToken": "t", "progress": 1 } });
            let other = json!({ "jsonrpc": "2.0", "id": 9999, "result": { "decoy": true } });
            let stream = format!(
                "event: message\ndata: {progress}\n\nevent: message\ndata: {other}\n\n\
                 id: 1\nevent: message\ndata: {reply}\n\n"
            );
            out.insert(
                "content-type",
                HeaderValue::from_static("text/event-stream"),
            );
            (out, stream).into_response()
        } else {
            out.insert("content-type", HeaderValue::from_static("application/json"));
            (out, reply.to_string()).into_response()
        }
    }

    /// [`Answer::Streamed`]: the events are written as they happen, as Work IQ streams them.
    fn streamed(
        mut out: HeaderMap,
        message: &Value,
        gate: tokio::sync::oneshot::Receiver<()>,
    ) -> Response {
        let token = message["params"]["_meta"]["progressToken"].clone();
        let progress = json!({ "jsonrpc": "2.0", "method": "notifications/progress",
            "params": { "progressToken": token, "progress": 1,
                "message": "Searching your mail", "partialText": "The launch" } });
        let reply = json!({ "jsonrpc": "2.0", "id": message["id"].clone(), "result": {
            "content": [{ "type": "text", "text": "The launch moved to May." }],
            "isError": false,
        }});
        let (events, stream) = tokio::sync::mpsc::channel::<Result<String, std::io::Error>>(4);
        tokio::spawn(async move {
            let _ = events
                .send(Ok(format!("event: message\ndata: {progress}\n\n")))
                .await;
            let _ = gate.await;
            let _ = events
                .send(Ok(format!("event: message\ndata: {reply}\n\n")))
                .await;
        });
        out.insert(
            "content-type",
            HeaderValue::from_static("text/event-stream"),
        );
        let body =
            axum::body::Body::from_stream(tokio_stream::wrappers::ReceiverStream::new(stream));
        (out, body).into_response()
    }

    pub(super) async fn start() -> (Arc<Fake>, String) {
        let fake = Arc::new(Fake {
            seen: Default::default(),
            sessions: Default::default(),
            tools: std::sync::Mutex::new(
                ["retrieve", "ask", "fetch", "list_agents"]
                    .map(String::from)
                    .to_vec(),
            ),
            canned: Default::default(),
            counter: AtomicU64::new(0),
            sse: AtomicBool::new(false),
            always_404: AtomicBool::new(false),
        });
        let app = Router::new()
            .route("/mcp", post(handle))
            .with_state(fake.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (fake, url)
    }

    pub(super) fn client(url: &str) -> Client {
        Client::new(url, Arc::new(FixedToken("test-token".to_string()))).unwrap()
    }

    #[derive(Default)]
    pub(super) struct Recorder(pub(super) std::sync::Mutex<Vec<Duration>>);

    #[async_trait]
    impl Sleeper for Recorder {
        async fn sleep(&self, duration: Duration) {
            self.0.lock().unwrap().push(duration);
        }
    }

    pub(super) struct Tokens {
        pub(super) current: std::sync::Mutex<String>,
        pub(super) refreshes: AtomicUsize,
        pub(super) refresh_fails: AtomicBool,
    }

    #[async_trait]
    impl TokenSource for Tokens {
        async fn token(&self) -> Result<String> {
            Ok(self.current.lock().unwrap().clone())
        }

        async fn refresh(&self) -> Result<()> {
            self.refreshes.fetch_add(1, Ordering::SeqCst);
            if self.refresh_fails.load(Ordering::SeqCst) {
                bail!("the refresh token has expired");
            }
            *self.current.lock().unwrap() = "refreshed-token".to_string();
            Ok(())
        }
    }

    /// One `tools/call` to a fake server that answers with `canned`, then with `ok`.
    pub(super) struct Run {
        pub(super) fake: Arc<Fake>,
        pub(super) recorder: Arc<Recorder>,
        pub(super) tokens: Arc<Tokens>,
        pub(super) outcome: Result<ToolResult>,
    }

    impl Run {
        pub(super) fn error(&self) -> &WorkIqError {
            self.outcome
                .as_ref()
                .unwrap_err()
                .downcast_ref::<WorkIqError>()
                .unwrap()
        }

        pub(super) fn sent(&self) -> usize {
            self.fake.count("tools/call")
        }

        pub(super) fn slept(&self) -> Vec<Duration> {
            self.recorder.0.lock().unwrap().clone()
        }

        pub(super) fn refreshes(&self) -> usize {
            self.tokens.refreshes.load(Ordering::SeqCst)
        }

        pub(super) fn call_bearers(&self) -> Vec<String> {
            let seen = self.fake.seen.lock().unwrap();
            seen.iter()
                .filter(|s| s.method == "tools/call")
                .filter_map(|s| header_of(&s.headers, "authorization"))
                .collect()
        }
    }

    /// The request timeout of [`run_with`]'s client, and a reply delay beyond it.
    pub(super) const TEST_TIMEOUT: Duration = Duration::from_secs(5);
    pub(super) const TIMED_OUT_MS: u64 = 7_000;

    pub(super) async fn run(tool: &str, canned: Vec<Canned>) -> Run {
        run_with(tool, canned, false).await
    }

    pub(super) async fn run_with(tool: &str, canned: Vec<Canned>, refresh_fails: bool) -> Run {
        let (fake, url) = start().await;
        fake.canned.lock().unwrap().extend(canned);
        let recorder = Arc::new(Recorder::default());
        let tokens = Arc::new(Tokens {
            current: std::sync::Mutex::new("test-token".to_string()),
            refreshes: AtomicUsize::new(0),
            refresh_fails: AtomicBool::new(refresh_fails),
        });
        // Long enough that a request to the local fake server never times out under a loaded
        // test run; the timeout tests delay their reply beyond it.
        let transport = HttpTransport::with_timeout(&url, TEST_TIMEOUT).unwrap();
        let client = Client::with_transport(Arc::new(transport), tokens.clone())
            .with_sleeper(recorder.clone());
        let outcome = client.call_tool(tool, json!({})).await;
        Run {
            fake,
            recorder,
            tokens,
            outcome,
        }
    }

    pub(super) fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }
}
