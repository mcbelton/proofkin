//! A fake Copilot CLI for tests: the other end of a [`CopilotBackend`]'s JSON-RPC streams, as
//! the Copilot SDK talks to the real one. It creates sessions and answers each message as its
//! model would, naming each image the message attached (#1401).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use copilot_sdk::Client;
use serde_json::{Value, json};

use super::{CopilotBackend, SandboxSupport};
use crate::models::Offered;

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

/// A Copilot backend talking to a fake CLI, which stops once the backend is dropped.
pub(crate) struct FakeCli {
    pub(crate) backend: CopilotBackend,
    /// What each message it got attached, in order.
    pub(crate) sent: Sent,
    /// With a Copilot home, each message's session and whether it was marked as running.
    pub(crate) live: Live,
    /// The methods called, in order.
    calls: Arc<Mutex<Vec<String>>>,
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
        tokio::spawn(fake_copilot_cli(
            cli_read,
            cli_write,
            cwd,
            notes,
            sent.clone(),
            home.clone().map(|home| (home, live.clone())),
            calls.clone(),
        ));
        let backend = CopilotBackend {
            client,
            login: None,
            sandbox: SandboxSupport::Unknown,
            models: tokio::sync::Mutex::new(Some(models)),
            home,
            frozen: Arc::default(),
        };
        Self {
            backend,
            sent,
            live,
            calls,
        }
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
/// all after one with [`FREEZES`].
async fn fake_copilot_cli(
    mut read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    cwd: PathBuf,
    notes: bool,
    sent: Sent,
    live: Option<(PathBuf, Live)>,
    calls: Arc<Mutex<Vec<String>>>,
) {
    let mut created: Option<String> = None;
    let mut frozen = false;
    while let Some(frame) = read_frame(&mut read).await {
        let (Some(id), Some(method)) = (frame.get("id"), frame["method"].as_str()) else {
            continue;
        };
        calls.lock().unwrap().push(method.to_owned());
        if method == "session.sendAndWait" {
            let message = frame.to_string();
            frozen |= message.contains(FREEZES);
            if message.contains(FALLS_SILENT) {
                continue;
            }
        }
        if frozen {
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
        write_frame(&mut write, &response).await;
    }
}
