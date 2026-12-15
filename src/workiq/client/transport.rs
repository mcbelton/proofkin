//! Carrying MCP messages to Work IQ: the [`Transport`] trait, and [`HttpTransport`] for the
//! hosted endpoint (streamable HTTP, answered with JSON or Server-Sent Events).

use super::*;

/// One message to send.
pub struct Outgoing {
    pub message: Value,
    /// The JSON-RPC id of the response to wait for; `None` for a notification.
    pub expect_id: Option<u64>,
    pub session_id: Option<String>,
    /// Sent as `MCP-Protocol-Version` once the session is initialized.
    pub protocol_version: Option<String>,
    pub bearer: String,
    pub client_request_id: String,
    /// Gets the progress Work IQ reports for this request (`notifications/progress` with the
    /// request's `_meta.progressToken`) while it waits for the response.
    pub progress: Option<ProgressSink>,
    /// How long to wait for the response, when not the transport's usual limit.
    pub timeout: Option<Duration>,
    /// Told whether the message waits for one of the transport's slots, when it has one and
    /// is being sent, and when it is sent again after the process that had it stopped.
    pub slot: Option<SlotSink>,
}

/// Where a message is in its transport. The CLI runs a few reads at once and everything else
/// alone, so a message may wait; the hosted service takes each at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    /// Waiting for a slot: the transport has as many messages in flight as it runs at once.
    Waiting,
    /// It has a slot and is being sent, or waits for its response.
    Running,
    /// It is being sent again, keeping its slot, after the process that had it stopped.
    Retrying,
}

/// Where a message's [`Slot`] changes go.
pub type SlotSink = Arc<dyn Fn(Slot) + Send + Sync>;

/// What Work IQ reported while it works on a request.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Progress {
    /// The step it is on (the notification's `message`), such as "Searching your mail".
    pub step: Option<String>,
    /// The answer so far, when it sends one (`partialText`, in `params` or its `_meta`).
    pub partial_text: Option<String>,
}

/// Where a request's [`Progress`] goes.
pub type ProgressSink = Arc<dyn Fn(Progress) + Send + Sync>;

/// The progress in `message` when it is a `notifications/progress` for the request `sent`,
/// which asked for progress with `_meta.progressToken`.
pub(crate) fn progress_for(message: &Value, sent: &Value) -> Option<Progress> {
    let token = sent.pointer("/params/_meta/progressToken")?;
    if message.get("method").and_then(Value::as_str) != Some("notifications/progress") {
        return None;
    }
    let params = message.get("params")?;
    if params.get("progressToken") != Some(token) {
        return None;
    }
    let text = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
    };
    let progress = Progress {
        step: text(params.get("message")),
        partial_text: text(
            params
                .get("partialText")
                .or_else(|| params.pointer("/_meta/partialText")),
        ),
    };
    (progress != Progress::default()).then_some(progress)
}

/// What came back.
pub struct Incoming {
    /// The JSON-RPC response with the expected id; `None` for a notification.
    pub body: Option<Value>,
    pub session_id: Option<String>,
    pub ids: RequestIds,
}

/// Carries MCP messages to Work IQ (streamable HTTP, or the CLI over stdio).
#[async_trait]
pub trait Transport: Send + Sync {
    /// Whether this transport connects through Microsoft's Work IQ CLI.
    fn is_cli(&self) -> bool {
        false
    }

    async fn send(&self, outgoing: Outgoing) -> Result<Incoming, WorkIqError>;
}

/// Streamable HTTP: a POST per message, answered with JSON or a Server-Sent Events stream.
pub struct HttpTransport {
    http: reqwest::Client,
    url: String,
}

impl HttpTransport {
    pub fn new(url: &str) -> Result<Self> {
        Self::with_timeout(url, REQUEST_TIMEOUT)
    }

    /// A transport that gives up on a request after `timeout`.
    pub fn with_timeout(url: &str, timeout: Duration) -> Result<Self> {
        Ok(HttpTransport {
            http: http_client(timeout)?,
            url: url.to_string(),
        })
    }
}

pub(crate) fn http_client(timeout: Duration) -> Result<reqwest::Client> {
    http_client_builder(timeout)?
        .build()
        .context("could not build the HTTP client")
}

pub(crate) fn http_client_builder(timeout: Duration) -> Result<reqwest::ClientBuilder> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .context("could not set up TLS")?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .timeout(timeout))
}

#[async_trait]
impl Transport for HttpTransport {
    async fn send(&self, outgoing: Outgoing) -> Result<Incoming, WorkIqError> {
        if let Some(slot) = &outgoing.slot {
            slot(Slot::Running);
        }
        let sent_ids = RequestIds {
            client_request_id: Some(outgoing.client_request_id.clone()),
            ..RequestIds::default()
        };
        let transport_error = |e: reqwest::Error| {
            let what = if e.is_timeout() {
                "the request timed out".to_string()
            } else {
                format!("the request failed: {}", e.without_url())
            };
            WorkIqError::transport(what, sent_ids.clone())
        };
        let body = serde_json::to_vec(&outgoing.message)
            .map_err(|e| WorkIqError::protocol(e.to_string(), sent_ids.clone()))?;
        let mut request = self
            .http
            .post(&self.url)
            .bearer_auth(&outgoing.bearer)
            .header("Accept", "application/json, text/event-stream")
            .header("Content-Type", "application/json")
            .header("client-request-id", &outgoing.client_request_id)
            .body(body);
        if let Some(version) = &outgoing.protocol_version {
            request = request.header("MCP-Protocol-Version", version);
        }
        if let Some(session) = &outgoing.session_id {
            request = request.header("Mcp-Session-Id", session);
        }
        if let Some(timeout) = outgoing.timeout {
            request = request.timeout(timeout);
        }
        let mut response = request.send().await.map_err(transport_error)?;
        let status = response.status();
        let ids = RequestIds::from_headers(response.headers(), &outgoing.client_request_id);
        let session_id = response
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        let header_text = |name: &str| {
            response
                .headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
        };
        let www_authenticate = header_text("www-authenticate");
        let retry_after = header_text("retry-after");
        let streamed = status.is_success() && content_type.contains("text/event-stream");
        if let (true, Some(expect_id)) = (streamed, outgoing.expect_id) {
            // Read as it arrives, so progress is passed on while the answer is being written.
            let mut events = SseEvents::default();
            loop {
                let chunk = response.chunk().await.map_err(transport_error)?;
                let data = match &chunk {
                    Some(bytes) => events.push(bytes),
                    None => events.finish(),
                };
                for data in data {
                    let progress = outgoing.progress.as_ref();
                    if let Some(body) = sse_message(&data, expect_id, &outgoing.message, progress) {
                        return Ok(Incoming {
                            body: Some(body),
                            session_id,
                            ids,
                        });
                    }
                }
                if chunk.is_none() {
                    return Err(WorkIqError::protocol(
                        format!("the event stream has no response to request {expect_id}"),
                        ids,
                    ));
                }
            }
        }
        let bytes = response.bytes().await.map_err(transport_error)?;
        if !status.is_success() {
            return Err(WorkIqError::http(
                status,
                www_authenticate.as_deref(),
                retry_after.as_deref(),
                &String::from_utf8_lossy(&bytes),
                ids,
            ));
        }
        let Some(expect_id) = outgoing.expect_id else {
            return Ok(Incoming {
                body: None,
                session_id,
                ids,
            });
        };
        let protocol_error = |message: String| WorkIqError::protocol(message, ids.clone());
        let text = std::str::from_utf8(&bytes)
            .map_err(|_| protocol_error("the reply is not UTF-8 text".to_string()))?;
        let body = if content_type.contains("text/event-stream") {
            find_sse_response(text, expect_id).map_err(protocol_error)?
        } else if content_type.contains("application/json") {
            serde_json::from_str(text)
                .map_err(|e| protocol_error(format!("the reply is not JSON: {e}")))?
        } else {
            return Err(protocol_error(format!(
                "unexpected content type {content_type:?}"
            )));
        };
        Ok(Incoming {
            body: Some(body),
            session_id,
            ids,
        })
    }
}

/// The JSON-RPC response with `id` in a Server-Sent Events body. Events are split by a blank
/// line and their `data:` lines joined; notifications and other messages are skipped.
fn find_sse_response(text: &str, id: u64) -> Result<Value, String> {
    let mut events = SseEvents::default();
    let mut data = events.push(text.as_bytes());
    data.extend(events.finish());
    data.iter()
        .find_map(|data| sse_message(data, id, &Value::Null, None))
        .ok_or_else(|| format!("the event stream has no response to request {id}"))
}

/// The response with `id` when an event's `data` is one. Progress Work IQ reports for the
/// request `sent` goes to `progress`; other notifications and messages are skipped.
fn sse_message(
    data: &str,
    id: u64,
    sent: &Value,
    progress: Option<&ProgressSink>,
) -> Option<Value> {
    let message = serde_json::from_str::<Value>(data).ok()?;
    let answers = message.get("id") == Some(&json!(id));
    if answers && (message.get("result").is_some() || message.get("error").is_some()) {
        return Some(message);
    }
    if let (Some(sink), Some(update)) = (progress, progress_for(&message, sent)) {
        sink(update);
    }
    None
}

/// Splits a Server-Sent Events stream into its events' data as the bytes arrive. An event
/// ends at a blank line; its `data:` lines are joined with newlines.
#[derive(Default)]
struct SseEvents {
    /// The start of a line that hasn't ended yet.
    partial: Vec<u8>,
    data: Vec<String>,
}

impl SseEvents {
    /// The data of the events that `bytes` completes.
    fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        self.partial.extend_from_slice(bytes);
        let mut events = Vec::new();
        let (mut start, mut at) = (0, 0);
        while at < self.partial.len() {
            let next = match self.partial[at] {
                b'\n' => at + 1,
                // A `\r` at the end may be the first half of `\r\n`.
                b'\r' if at + 1 == self.partial.len() => break,
                b'\r' if self.partial[at + 1] == b'\n' => at + 2,
                b'\r' => at + 1,
                _ => {
                    at += 1;
                    continue;
                }
            };
            let line = String::from_utf8_lossy(&self.partial[start..at]).into_owned();
            self.line(&line, &mut events);
            (start, at) = (next, next);
        }
        self.partial.drain(..start);
        events
    }

    /// The data of the last event, when the stream ends without a blank line after it.
    fn finish(&mut self) -> Vec<String> {
        let mut events = Vec::new();
        let rest = String::from_utf8_lossy(&std::mem::take(&mut self.partial)).into_owned();
        let rest = rest.trim_end_matches('\r');
        if !rest.is_empty() {
            self.line(rest, &mut events);
        }
        self.line("", &mut events);
        events
    }

    fn line(&mut self, line: &str, events: &mut Vec<String>) {
        if line.is_empty() {
            if !self.data.is_empty() {
                events.push(std::mem::take(&mut self.data).join("\n"));
            }
        } else if let Some(data) = line.strip_prefix("data:") {
            self.data
                .push(data.strip_prefix(' ').unwrap_or(data).to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::super::tests::{Answer, Canned, client, secs, start};
    use super::*;

    #[tokio::test]
    async fn every_request_sends_the_bearer_and_content_headers_with_a_fresh_client_request_id() {
        let (fake, url) = start().await;
        let client = client(&url);
        client.list_tools().await.unwrap();
        client.call_tool("retrieve", json!({})).await.unwrap();

        assert_eq!(fake.seen.lock().unwrap().len(), 4);
        let mut ids = HashSet::new();
        for index in 0..4 {
            let header = |name: &str| fake.header(index, name);
            assert_eq!(
                header("authorization").as_deref(),
                Some("Bearer test-token")
            );
            assert_eq!(
                header("accept").as_deref(),
                Some("application/json, text/event-stream")
            );
            assert_eq!(header("content-type").as_deref(), Some("application/json"));
            let id = header("client-request-id").unwrap();
            let parsed = uuid::Uuid::parse_str(&id).unwrap();
            assert_eq!((id.len(), parsed.get_version_num()), (36, 4));
            assert!(ids.insert(id), "client-request-id repeated");
        }
    }

    #[tokio::test]
    async fn json_replies_are_read_as_one_response() {
        let (_fake, url) = start().await;
        let client = client(&url);
        let result = client
            .retrieve(
                "budget",
                Some("grounding"),
                &["Email", "OneDriveAndSharePoint"],
            )
            .await
            .unwrap();

        assert!(!result.is_error);
        assert_eq!(result.content[0]["text"], "ok");
        let call = result.structured_content.unwrap();
        assert_eq!(call["name"], "retrieve");
        assert_eq!(call["arguments"]["query"], "budget");
        assert_eq!(call["arguments"]["strategy"], "grounding");
        assert_eq!(
            call["arguments"]["capabilities"],
            json!([{ "name": "Email" }, { "name": "OneDriveAndSharePoint" }])
        );

        let plain = client.retrieve("budget", None, &[]).await.unwrap();
        assert_eq!(
            plain.structured_content.unwrap()["arguments"],
            json!({ "query": "budget" })
        );
        let fetched = client.fetch(&["/me/events"]).await.unwrap();
        assert_eq!(
            fetched.structured_content.unwrap()["arguments"],
            json!({ "entityUrls": ["/me/events"] })
        );
    }

    #[tokio::test]
    async fn sse_replies_skip_notifications_and_find_the_matching_response() {
        let (fake, url) = start().await;
        fake.sse.store(true, Ordering::SeqCst);
        let client = client(&url);
        let result = client
            .ask("what did we decide?", Some("agent-1"), Some("conv-1"))
            .await
            .unwrap();

        let call = result.structured_content.unwrap();
        assert_eq!(call["name"], "ask");
        assert_eq!(call["arguments"]["question"], "what did we decide?");
        assert_eq!(call["arguments"]["agentId"], "agent-1");
        assert_eq!(call["arguments"]["conversationId"], "conv-1");
        assert!(result.ids.request_id.is_some());
    }

    #[test]
    fn sse_events_split_on_blank_lines_and_join_data_lines() {
        let stream = "id: 0\r\ndata:\r\n\r\n\
                      : keep-alive\r\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\r\n\r\n\
                      data: {\"jsonrpc\":\"2.0\",\"id\":8,\"result\":{}}\r\n\r\n\
                      data: {\"jsonrpc\":\"2.0\",\r\ndata: \"id\":7,\"result\":{\"ok\":true}}\r\n\r\n";
        let found = find_sse_response(stream, 7).unwrap();
        assert_eq!(found["result"]["ok"], true);
        assert!(find_sse_response(stream, 6).is_err());
    }

    #[tokio::test]
    async fn an_ask_passes_on_work_iq_progress_while_it_streams_the_answer() {
        let (fake, url) = start().await;
        let (go_on, gate) = tokio::sync::oneshot::channel();
        fake.canned
            .lock()
            .unwrap()
            .push_back(Canned::new(Answer::Streamed(gate)));
        let (reported, mut reports) = tokio::sync::mpsc::unbounded_channel();
        let sink: ProgressSink = Arc::new(move |progress| {
            let _ = reported.send(progress);
        });
        let client = client(&url).with_progress(sink);
        let ask = client.call_tool("ask", json!({ "question": "When is the launch?" }));
        tokio::pin!(ask);

        // The progress arrives while the answer is still being written.
        let progress = tokio::select! {
            _ = &mut ask => panic!("the ask ended before Work IQ answered"),
            progress = reports.recv() => progress.unwrap(),
        };
        assert_eq!(
            progress,
            Progress {
                step: Some("Searching your mail".into()),
                partial_text: Some("The launch".into()),
            }
        );
        go_on.send(()).unwrap();
        let answer = tokio::time::timeout(secs(10), ask).await.unwrap().unwrap();

        assert_eq!(answer.content[0]["text"], "The launch moved to May.");
        assert_eq!(fake.count("tools/call"), 1);
        let seen = fake.seen.lock().unwrap();
        let call = seen.iter().find(|s| s.method == "tools/call").unwrap();
        assert!(
            !call.params["_meta"]["progressToken"].is_null(),
            "{}",
            call.params
        );
    }
}
