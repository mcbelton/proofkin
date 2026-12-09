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

/// A Copilot backend talking to a fake CLI, which stops once the backend is dropped.
pub(crate) struct FakeCli {
    pub(crate) backend: CopilotBackend,
    /// What each message it got attached, in order.
    pub(crate) sent: Sent,
}

impl FakeCli {
    /// A backend whose CLI works in `cwd` and lists the models `models` (none listed are known
    /// to it). With `notes`, its model writes `notes.md` in `cwd` before it answers.
    pub(crate) fn start(cwd: PathBuf, notes: bool, models: Vec<Offered>) -> Self {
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
        tokio::spawn(fake_copilot_cli(
            cli_read,
            cli_write,
            cwd,
            notes,
            sent.clone(),
        ));
        let backend = CopilotBackend {
            client,
            login: None,
            sandbox: SandboxSupport::Unknown,
            models: tokio::sync::Mutex::new(Some(models)),
        };
        Self { backend, sent }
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
/// writes `notes.md` in `cwd` first. Anything else it doesn't know.
async fn fake_copilot_cli(
    mut read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    cwd: PathBuf,
    notes: bool,
    sent: Sent,
) {
    while let Some(frame) = read_frame(&mut read).await {
        let (Some(id), Some(method)) = (frame.get("id"), frame["method"].as_str()) else {
            continue;
        };
        let reply = match method {
            "session.create" => json!({"result": {
                "sessionId": frame["params"]["sessionId"],
                "workspacePath": cwd,
            }}),
            "session.sendAndWait" => {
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
