//! A fake Copilot CLI for tests: the other end of a [`CopilotBackend`]'s JSON-RPC streams, as
//! the Copilot SDK talks to the real one. It creates sessions and answers each message as its
//! model would, naming each image the message attached (#1401).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use copilot_sdk::Client;
use serde_json::{Value, json};

use super::{CopilotBackend, SandboxSupport};
use crate::models::Offered;
use crate::profile::CopilotCredentials;

/// What each message the fake CLI got attached: each attachment as the SDK sent it
/// (`attachment`), with the SHA-256 of what its file held while the model ran (`held`).
pub(crate) type Sent = Arc<Mutex<Vec<Vec<Value>>>>;

/// Each message's session, as the fake CLI got it, and whether the session was marked as
/// running in the backend's Copilot home then (see [`crate::housekeeping::LiveSession`]).
pub(crate) type Live = Arc<Mutex<Vec<(String, bool)>>>;

/// In a message, has the fake CLI's model never answer it nor send an event.
pub(crate) const FALLS_SILENT: &str = "(the model falls silent)";

/// In a message, freezes the fake CLI from then on: it answers nothing more.
pub(crate) const FREEZES: &str = "(the CLI freezes)";

/// What Copilot says of an expired token.
const EXPIRED: &str = "Authorization error. Your credentials may be expired or invalid.";

/// A Copilot backend talking to a fake CLI, which stops once the backend is dropped.
pub(crate) struct FakeCli {
    pub(crate) backend: CopilotBackend,
    /// What each message it got attached, in order.
    pub(crate) sent: Sent,
    /// With a Copilot home, each message's session and whether it was marked as running.
    pub(crate) live: Live,
    /// The methods called, in order.
    calls: Arc<Mutex<Vec<String>>>,
    hangs: Hangs,
}

/// When the fake CLI doesn't answer.
#[derive(Clone, Default)]
struct Hangs {
    /// It answers nothing more.
    frozen: Arc<AtomicBool>,
    /// It answers a request for a session only after the next ping.
    slow: Arc<AtomicBool>,
    /// Its token expired: Copilot refuses each message.
    expired: Arc<AtomicBool>,
}

impl FakeCli {
    /// A backend whose CLI works in `cwd` and lists the models `models` (none listed are known
    /// to it). With `notes`, its model writes `notes.md` in `cwd` before it answers.
    pub(crate) fn start(cwd: PathBuf, notes: bool, models: Vec<Offered>) -> Self {
        Self::start_in(cwd, notes, models, None)
    }

    /// [`FakeCli::start`], with `home` the backend's Copilot home (none: it marks no session as
    /// running): each message then records whether its session was marked as running.
    pub(crate) fn start_in(
        cwd: PathBuf,
        notes: bool,
        models: Vec<Offered>,
        home: Option<PathBuf>,
    ) -> Self {
        let (client_write, cli_read) = tokio::io::duplex(1 << 16);
        let (cli_write, client_read) = tokio::io::duplex(1 << 16);
        let client = Client::from_streams(
            copilot_sdk::ClientMode::CodingAgent,
            client_read,
            client_write,
            cwd.clone(),
        )
        .unwrap();
        let sent = Sent::default();
        let live = Live::default();
        let calls = Arc::<Mutex<Vec<String>>>::default();
        let hangs = Hangs::default();
        tokio::spawn(fake_copilot_cli(
            (cli_read, cli_write),
            cwd,
            notes,
            sent.clone(),
            home.clone().map(|home| (home, live.clone())),
            calls.clone(),
            hangs.clone(),
        ));
        let backend = CopilotBackend {
            client,
            login: None,
            sandbox: SandboxSupport::Unknown,
            models: tokio::sync::Mutex::new(Some(models)),
            home,
            frozen: Arc::default(),
            signed_in_with: ("token".to_owned(), "github.com".to_owned()),
            signed_out: AtomicBool::new(false),
        };
        Self {
            backend,
            sent,
            live,
            calls,
            hangs,
        }
    }

    /// Freezes it from now on, as a message with [`FREEZES`] does.
    pub(crate) fn freeze(&self) {
        self.hangs.frozen.store(true, Ordering::SeqCst);
    }

    /// Has it signed in with `creds`, whose token `expired` or didn't.
    pub(crate) fn signed_in_with(mut self, creds: CopilotCredentials, expired: bool) -> Self {
        self.backend.signed_in_with = (creds.token, creds.host);
        self.hangs.expired.store(expired, Ordering::SeqCst);
        self
    }

    /// Has it answer a request for a session only after the next ping.
    pub(crate) fn create_after_a_ping(&self) {
        self.hangs.slow.store(true, Ordering::SeqCst);
    }

    /// An executor that runs Copilot, and no other provider, with this backend; and what each
    /// message its CLI got attached.
    pub(crate) fn executor(self) -> (Arc<crate::llm::SdkExecutor>, Sent) {
        (
            crate::llm::SdkExecutor::with_copilot(self.backend),
            self.sent,
        )
    }

    /// What each message it got attached, so far.
    pub(crate) fn sent(&self) -> Vec<Vec<Value>> {
        self.sent.lock().unwrap().clone()
    }

    /// Each message's session and whether it was marked as running then, so far.
    pub(crate) fn live(&self) -> Vec<(String, bool)> {
        self.live.lock().unwrap().clone()
    }

    /// The methods called so far, in order.
    pub(crate) fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

/// How the fake CLI's model answers a message with `attached` (see [`Sent`]): "done", then
/// each image it was given by its name and the SHA-256 of what its file held.
pub(crate) fn answer(attached: &[Value]) -> String {
    let images: Vec<String> = attached
        .iter()
        .map(|file| {
            format!(
                "{} (sha256 {})",
                file["attachment"]["displayName"].as_str().unwrap_or("?"),
                file["held"].as_str().unwrap_or("none")
            )
        })
        .collect();
    if images.is_empty() {
        "done".to_owned()
    } else {
        format!("done: I was given {}", images.join(", "))
    }
}

/// A frame of the Copilot CLI's JSON-RPC, as its SDK writes them; none once it closes.
async fn read_frame(reader: &mut tokio::io::DuplexStream) -> Option<Value> {
    use tokio::io::AsyncReadExt;
    let mut header = Vec::new();
    while !header.ends_with(b"\r\n\r\n") {
        header.push(reader.read_u8().await.ok()?);
    }
    let header = String::from_utf8(header).ok()?;
    let length: usize = header
        .lines()
        .find_map(|line| line.strip_prefix("Content-Length: "))?
        .trim()
        .parse()
        .ok()?;
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await.ok()?;
    serde_json::from_slice(&body).ok()
}

async fn write_frame(writer: &mut tokio::io::DuplexStream, value: &Value) {
    use tokio::io::AsyncWriteExt;
    let body = serde_json::to_vec(value).unwrap();
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    writer.write_all(header.as_bytes()).await.unwrap();
    writer.write_all(&body).await.unwrap();
    writer.flush().await.unwrap();
}

/// The fake CLI on the other end of a client's streams. It creates sessions and answers each
/// message as its model would (see [`answer`]), after recording in `sent` the message's
/// attachments, each with the SHA-256 of what its file held then; with `notes`, its model
/// writes `notes.md` in `cwd` first; with `live`, it records in it whether the message's
/// session was marked as running in that Copilot home. Anything else it doesn't know. It keeps
/// each method called in `calls`, and leaves a message with [`FALLS_SILENT`] unanswered, and
/// all after one with [`FREEZES`] or as `hangs` says.
async fn fake_copilot_cli(
    (mut read, mut write): (tokio::io::DuplexStream, tokio::io::DuplexStream),
    cwd: PathBuf,
    notes: bool,
    sent: Sent,
    live: Option<(PathBuf, Live)>,
    calls: Arc<Mutex<Vec<String>>>,
    hangs: Hangs,
) {
    let mut created: Option<String> = None;
    let mut creating: Option<Value> = None;
    while let Some(frame) = read_frame(&mut read).await {
        let (Some(id), Some(method)) = (frame.get("id"), frame["method"].as_str()) else {
            continue;
        };
        calls.lock().unwrap().push(method.to_owned());
        if method == "session.sendAndWait" {
            let message = frame.to_string();
            if message.contains(FREEZES) {
                hangs.frozen.store(true, Ordering::SeqCst);
            }
            if message.contains(FALLS_SILENT) {
                continue;
            }
        }
        if hangs.frozen.load(Ordering::SeqCst) {
            continue;
        }
        let reply = match method {
            "session.create" => {
                created = frame["params"]["sessionId"].as_str().map(str::to_owned);
                json!({"result": {
                    "sessionId": frame["params"]["sessionId"],
                    "workspacePath": cwd,
                }})
            }
            "session.sendAndWait" if hangs.expired.load(Ordering::SeqCst) => {
                json!({"error": {"code": -32601, "message": "Method not found"}})
            }
            // The SDK sends so instead to a CLI without the method above, and takes how the
            // turn ended from the session's events.
            "session.send" if hangs.expired.load(Ordering::SeqCst) => {
                let failed = json!({
                    "id": "failed", "timestamp": "2026-01-01T00:00:00Z", "parentId": null,
                    "type": "session.error",
                    "data": {"errorType": "authentication", "message": EXPIRED},
                });
                let event = json!({"jsonrpc": "2.0", "method": "session.event", "params": {
                    "sessionId": frame["params"]["sessionId"], "event": failed,
                }});
                write_frame(&mut write, &event).await;
                json!({"result": {"messageId": "asked"}})
            }
            "session.sendAndWait" => {
                let session = frame["params"]["sessionId"].as_str().or(created.as_deref());
                if let (Some((home, live)), Some(session)) = (&live, session) {
                    let running = crate::housekeeping::is_live(home, session);
                    live.lock().unwrap().push((session.to_owned(), running));
                }
                let attachments = frame["params"]["attachments"].as_array();
                let held: Vec<Value> = attachments
                    .into_iter()
                    .flatten()
                    .map(|attachment| {
                        let data = attachment["path"]
                            .as_str()
                            .and_then(|p| std::fs::read(p).ok());
                        json!({
                            "attachment": attachment,
                            "held": data.map(|d| crate::evidence::sha256_hex(&d)),
                        })
                    })
                    .collect();
                let content = answer(&held);
                sent.lock().unwrap().push(held);
                if notes {
                    std::fs::write(cwd.join("notes.md"), "the model's notes\n").unwrap();
                }
                let answer = json!({
                    "id": "answer", "timestamp": "2026-01-01T00:00:00Z",
                    "type": "assistant.message",
                    "data": {"messageId": "answer", "content": content},
                });
                json!({"result": {"messageId": "asked", "response": answer, "aborted": false}})
            }
            _ => json!({"error": {"code": -32601, "message": "Method not found"}}),
        };
        let mut response = json!({"jsonrpc": "2.0", "id": id});
        let fields = reply.as_object().unwrap().clone();
        response.as_object_mut().unwrap().extend(fields);
        if method == "session.create" && hangs.slow.load(Ordering::SeqCst) {
            creating = Some(response);
            continue;
        }
        write_frame(&mut write, &response).await;
        if method == "ping"
            && let Some(session) = creating.take()
        {
            write_frame(&mut write, &session).await;
        }
    }
}
