//! A fake Copilot CLI for tests: the other end of a [`CopilotBackend`]'s JSON-RPC streams, as
//! the Copilot SDK talks to the real one. It creates sessions and answers each message as its
//! model would, naming each image the message attached (#1401).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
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

/// In a message, has the fake CLI's model never answer it nor send an event. With
/// [`FAILS_AT_LENGTH`], it runs that command first.
pub(crate) const FALLS_SILENT: &str = "(the model falls silent)";

/// In a message, freezes the fake CLI from then on: it answers nothing more.
pub(crate) const FREEZES: &str = "(the CLI freezes)";

/// In a message, has a signed-in fake CLI answer it only after [`GitHub::let_go`].
pub(crate) const HOLDS: &str = "(the model works until it is let go)";

/// In a message, or an earlier one of its session, has the fake CLI's model run a command that
/// fails with [`long_output`], which the CLI saves where its session says ([`output_folder`]). The
/// model then asks to read the file, its folder, and what is beside the folder ([`Told`]).
pub(crate) const FAILS_AT_LENGTH: &str = "(a command fails with a long output)";

/// An output too long for a model.
pub(crate) fn long_output() -> String {
    let lines: Vec<String> = (1..=20_000).map(|n| format!("line {n}")).collect();
    lines.join("\n")
}

/// A file in `folder` named as the CLI names one it saves a long output in, with `text`, and
/// what the CLI then says to the model, before how the command ended.
pub(crate) fn saved_output(folder: &Path, text: &str) -> (tempfile::NamedTempFile, String) {
    let file = tempfile::Builder::new()
        .prefix("1798556363938-copilot-tool-output-")
        .suffix(".txt")
        .tempfile_in(folder)
        .unwrap();
    std::fs::write(file.path(), text).unwrap();
    let start: String = text.chars().take(500).collect();
    let said = format!(
        "Output too large to read at once (192.3 KB). Saved to: {}\nConsider using tools \
         like grep (for searching) to examine portions of the output.\n\n\
         Preview (first 500 chars):\n{start}",
        file.path().display()
    );
    (file, said)
}

/// What a fake CLI's model got of its command's long output ([`FAILS_AT_LENGTH`]).
#[derive(Debug, Clone)]
pub(crate) struct Told {
    /// The tool's result, after the session's hooks.
    pub(crate) output: String,
    /// The file that the CLI saved the whole output in.
    pub(crate) saved: Option<PathBuf>,
    /// What the model then asked to read, and whether it may.
    pub(crate) reads: Vec<(PathBuf, bool)>,
}

/// The model that signed-in fake CLIs list, which takes images.
pub(crate) const SEES: &str = "sees";

/// Another that their CLIs list, which takes images too. Their backends don't know it at first.
pub(crate) const SEES_TOO: &str = "sees-too";

/// A message that a signed-in fake CLI got.
#[derive(Clone)]
pub(crate) struct Asked {
    /// The token its CLI started with.
    pub(crate) token: String,
    pub(crate) session: String,
    /// The session's folder.
    pub(crate) folder: Option<String>,
    pub(crate) prompt: String,
}

/// Where a request for a session has the CLI save long outputs, and what else it has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Saves {
    pub(crate) method: String,
    /// None: it saves none.
    pub(crate) folder: Option<PathBuf>,
    /// Whether the folder was there when the request came.
    pub(crate) made: bool,
    /// The sandbox of the session's shell; null if it has none.
    pub(crate) sandbox: Value,
    /// Its MCP servers by name; null if it has none.
    pub(crate) servers: Value,
}

/// GitHub, as the signed-in fake CLIs of one agent see it, with what they share: the sessions
/// they keep on disk, and what they did. Its CLIs answer whatever tokens it refuses.
#[derive(Clone, Default)]
pub(crate) struct GitHub {
    seen: Arc<Mutex<Seen>>,
    /// What the models of its CLIs got of long outputs, in order.
    pub(crate) told: Arc<Mutex<Vec<Told>>>,
    let_go: tokio::sync::watch::Sender<bool>,
}

#[derive(Default)]
struct Seen {
    /// The tokens it takes no more, for messages, for the models and for new sessions.
    refused: BTreeSet<String>,
    refused_sessions: BTreeSet<String>,
    /// Whether its models take no reasoning effort.
    refuses_efforts: bool,
    /// How many of the next requests for a session's history fail.
    failing_histories: usize,
    /// How many of the next requests to resume a session fail, though it is there.
    failing_resumes: usize,
    /// The `data` of the `session.error` that it answers each message with.
    refusal: Option<Value>,
    /// The events of each session.
    sessions: BTreeMap<String, Vec<Value>>,
    asked: Vec<Asked>,
    /// The token of each request for a session or the models, and its method.
    opened: Vec<(String, String)>,
    saves: Vec<Saves>,
    closed: BTreeSet<String>,
}

impl GitHub {
    /// `token` has expired: its CLI gets the authorization error for each message, and for the
    /// models once let go.
    pub(crate) fn refuse(&self, token: &str) {
        self.seen.lock().unwrap().refused.insert(token.to_owned());
    }

    /// Requests for a session with a reasoning effort fail from now on.
    pub(crate) fn refuse_efforts(&self) {
        self.seen.lock().unwrap().refuses_efforts = true;
    }

    /// The next `times` requests for a session's history fail.
    pub(crate) fn fail_histories(&self, times: usize) {
        self.seen.lock().unwrap().failing_histories = times;
    }

    /// The next `times` requests to resume a session fail, though it is there.
    pub(crate) fn fail_resumes(&self, times: usize) {
        self.seen.lock().unwrap().failing_resumes = times;
    }

    /// Requests of the CLI with `token` for a session get the authorization error, once let go.
    pub(crate) fn refuse_sessions(&self, token: &str) {
        let mut seen = self.seen.lock().unwrap();
        seen.refused_sessions.insert(token.to_owned());
    }

    /// Each message fails with a `session.error` of this `data` from now on.
    pub(crate) fn refuse_all(&self, data: Value) {
        self.seen.lock().unwrap().refusal = Some(data);
    }

    /// No session so far can be resumed.
    pub(crate) fn lose_sessions(&self) {
        self.seen.lock().unwrap().sessions.clear();
    }

    /// Lets go what is held, now and from now on.
    pub(crate) fn let_go(&self) {
        self.let_go.send_replace(true);
    }

    /// The messages so far, in order.
    pub(crate) fn asked(&self) -> Vec<Asked> {
        self.seen.lock().unwrap().asked.clone()
    }

    /// The methods that asked the CLIs with `token` for a session or the models, in order.
    pub(crate) fn opened(&self, token: &str) -> Vec<String> {
        let seen = self.seen.lock().unwrap();
        let opened = seen.opened.iter().filter(|(by, _)| by == token);
        opened.map(|(_, method)| method.clone()).collect()
    }

    /// Where each request for a session had the CLI save long outputs, in order.
    pub(crate) fn saves(&self) -> Vec<Saves> {
        self.seen.lock().unwrap().saves.clone()
    }

    /// Whether a message in `session` had `text`.
    fn was_asked(&self, session: &Value, text: &str) -> bool {
        let seen = self.seen.lock().unwrap();
        let events = session.as_str().and_then(|id| seen.sessions.get(id));
        events.is_some_and(|events| {
            let mut messages = events.iter().map(|event| event["data"]["content"].as_str());
            messages.any(|said| said.is_some_and(|said| said.contains(text)))
        })
    }

    /// The tokens of the CLIs that ended.
    pub(crate) fn closed(&self) -> BTreeSet<String> {
        self.seen.lock().unwrap().closed.clone()
    }

    async fn held(&self) {
        let _ = self.let_go.subscribe().wait_for(|gone| *gone).await;
    }

    /// The authorization error, as `session.error` has it.
    fn authorization_error() -> Value {
        json!({
            "errorType": "authentication",
            "message": "Authorization error. Your credentials may be expired or invalid.",
            "statusCode": 401,
        })
    }

    /// What the CLI with `token` replies to `method`, if it isn't what each fake CLI does; and
    /// the event it sends before.
    async fn reply(&self, token: &str, method: &str, params: &Value) -> Option<Reply> {
        let session = params["sessionId"].as_str().unwrap_or_default().to_owned();
        let result = |result: Value| Some((json!({ "result": result }), None));
        let failed = |message: &str| {
            let error = json!({"code": -32603, "message": message});
            Some((json!({ "error": error }), None))
        };
        let unauthorized = || {
            let data = Self::authorization_error();
            let error = json!({"code": -32603, "message": data["message"], "data": data});
            Some((json!({ "error": error }), None))
        };
        match method {
            "auth.getStatus" => result(json!({
                "isAuthenticated": true, "host": "https://github.com", "login": "octo",
            })),
            "models.list" => {
                let refused = {
                    let mut seen = self.seen.lock().unwrap();
                    seen.opened.push((token.to_owned(), method.to_owned()));
                    seen.refused.contains(token)
                };
                if refused {
                    self.held().await;
                    return unauthorized();
                }
                let models = [SEES, SEES_TOO].map(|id| {
                    json!({
                        "id": id, "name": id,
                        "capabilities": {
                            "supports": {"vision": true, "reasoningEffort": false},
                            "limits": {"max_context_window_tokens": 100_000},
                        },
                        "billing": {"multiplier": 1, "tokenPrices": {
                            "maxPromptTokens": 100_000,
                            "longContext": {"maxPromptTokens": 1_000_000},
                        }},
                    })
                });
                result(json!({ "models": models }))
            }
            "session.create" | "session.resume" => {
                let refused = {
                    let mut seen = self.seen.lock().unwrap();
                    seen.opened.push((token.to_owned(), method.to_owned()));
                    let folder = output_folder(params);
                    seen.saves.push(Saves {
                        method: method.to_owned(),
                        made: folder.as_ref().is_some_and(|folder| folder.is_dir()),
                        folder,
                        sandbox: params["permissions"]["sandbox"].clone(),
                        servers: params["mcp"]["servers"].clone(),
                    });
                    let effort = &params["inference"]["reasoningEffort"];
                    if seen.refuses_efforts && !effort.is_null() {
                        return failed("the model takes no reasoning effort");
                    }
                    seen.refused_sessions.contains(token)
                };
                if refused {
                    self.held().await;
                    return unauthorized();
                }
                let mut seen = self.seen.lock().unwrap();
                if method == "session.create" {
                    let start = json!({
                        "id": "start", "timestamp": "2026-01-01T00:00:00Z",
                        "type": "session.start", "data": {},
                        "folder": params["workingDirectory"],
                    });
                    seen.sessions.insert(session, vec![start]);
                    return None;
                }
                if seen.failing_resumes > 0 {
                    seen.failing_resumes -= 1;
                    return failed("the session can't be read for now");
                }
                if !seen.sessions.contains_key(&session) {
                    return failed(&format!("Session not found: {session}"));
                }
                result(json!({
                    "sessionId": session, "workspacePath": params["workingDirectory"],
                }))
            }
            "session.getMessages" => {
                let mut seen = self.seen.lock().unwrap();
                if seen.failing_histories > 0 {
                    seen.failing_histories -= 1;
                    return failed("the session's events can't be read");
                }
                result(json!({"events": seen.sessions.get(&session)}))
            }
            "session.sendAndWait" => {
                let prompt = params["prompt"].as_str().unwrap_or_default().to_owned();
                let holds = prompt.contains(HOLDS);
                {
                    let mut seen = self.seen.lock().unwrap();
                    let events = seen.sessions.get_mut(&session).unwrap();
                    let folder = events[0]["folder"].as_str().map(str::to_owned);
                    events.push(json!({
                        "id": "asked", "timestamp": "2026-01-01T00:00:00Z",
                        "type": "user.message", "data": {"content": prompt},
                    }));
                    seen.asked.push(Asked {
                        token: token.to_owned(),
                        session: session.clone(),
                        folder,
                        prompt,
                    });
                }
                if holds {
                    self.held().await;
                }
                let seen = self.seen.lock().unwrap();
                let refused = seen.refused.contains(token).then(Self::authorization_error);
                let data = seen.refusal.clone().or(refused)?;
                // As the CLI ends a failed message: with the event, and an error that names it.
                let id = format!("failed-{}", seen.asked.len());
                let mut fields = data.clone();
                fields["completionEventId"] = json!(id);
                let error = json!({"code": -32603, "message": data["message"], "data": fields});
                let event = json!({
                    "jsonrpc": "2.0", "method": "session.event",
                    "params": {"sessionId": session, "event": {
                        "id": id, "timestamp": "2026-01-01T00:00:00Z",
                        "type": "session.error", "data": data,
                    }},
                });
                Some((json!({ "error": error }), Some(event)))
            }
            _ => None,
        }
    }
}

/// The folder that the CLI saves long outputs in for a session with these `params` of its
/// request, as the real one does: the machine's temp folder unless told another. None: it was
/// told to save none.
fn output_folder(params: &Value) -> Option<PathBuf> {
    let config = &params["tools"]["largeOutput"];
    let folder = config["outputDir"].as_str().map(PathBuf::from);
    (config["enabled"] != false).then(|| folder.unwrap_or_else(std::env::temp_dir))
}

/// Sends `frame` to the client, and gives the frame it answers with, which `is` tells.
async fn answered(
    (read, write): (&mut tokio::io::DuplexStream, &mut tokio::io::DuplexStream),
    frame: Value,
    is: impl Fn(&Value) -> bool,
) -> Value {
    write_frame(write, &frame).await;
    loop {
        let frame = read_frame(read).await.expect("the client answers");
        if is(&frame) {
            return frame;
        }
    }
}

/// Has the model of `session` run a command that prints [`long_output`], whose result goes
/// through the session's hooks if it is `hooked`, and gives what the model got.
async fn long_command(
    read: &mut tokio::io::DuplexStream,
    write: &mut tokio::io::DuplexStream,
    session: &Value,
    outputs: Option<&Path>,
    hooked: bool,
) -> Told {
    let (saved, output) = match outputs {
        Some(folder) => {
            let (file, said) = saved_output(folder, &long_output());
            (Some(file.into_temp_path().keep().unwrap()), said)
        }
        None => (None, long_output()),
    };
    let mut told = Told {
        output: format!("{output}\n<exited with exit code 1>"),
        saved,
        reads: Vec::new(),
    };
    if hooked {
        let call = json!({"jsonrpc": "2.0", "id": 4836, "method": "hooks.invoke", "params": {
            "sessionId": session, "hookType": "postToolUse", "input": {
                "sessionId": session, "timestamp": 1, "cwd": "", "toolName": "bash",
                "toolArgs": {"command": "cargo test"},
                "toolResult": {"textResultForLlm": told.output, "resultType": "success"},
            },
        }});
        let is = |frame: &Value| frame["id"] == 4836 && frame.get("method").is_none();
        let answer = answered((read, write), call, is).await;
        let changed = &answer["result"]["output"]["modifiedResult"]["textResultForLlm"];
        if let Some(changed) = changed.as_str() {
            told.output = changed.to_owned();
        }
    }
    let Some((file, folder)) = told.saved.clone().zip(outputs) else {
        return told;
    };
    let all = folder.parent().unwrap();
    for path in [
        file,
        folder.to_owned(),
        all.to_owned(),
        all.join("outputs-other").join("saved.txt"),
        folder.join("..").join("beside.txt"),
    ] {
        let event = json!({
            "id": "asks", "timestamp": "2026-01-01T00:00:00Z", "parentId": null,
            "type": "permission.requested", "data": {
                "requestId": format!("read-{}", told.reads.len()),
                "permissionRequest": {"kind": "read", "path": path},
            },
        });
        let event = json!({"jsonrpc": "2.0", "method": "session.event",
                           "params": {"sessionId": session, "event": event}});
        let is =
            |frame: &Value| frame["method"] == "session.permissions.handlePendingPermissionRequest";
        let answer = answered((&mut *read, &mut *write), event, is).await;
        let taken = json!({"jsonrpc": "2.0", "id": answer["id"], "result": {"success": true}});
        write_frame(write, &taken).await;
        let may = answer["params"]["result"]["kind"] == "approve-once";
        told.reads.push((path, may));
    }
    told
}

/// A response's fields, and the notification sent before it.
type Reply = (Value, Option<Value>);

/// What Copilot says of an expired token.
const EXPIRED: &str = "Authorization error. Your credentials may be expired or invalid.";

/// A Copilot backend talking to a fake CLI, which stops once the backend is dropped.
pub(crate) struct FakeCli {
    pub(crate) backend: CopilotBackend,
    /// What each message it got attached, in order.
    pub(crate) sent: Sent,
    /// With a Copilot home, each message's session and whether it was marked as running.
    pub(crate) live: Live,
    /// What its model got of long outputs, in order.
    pub(crate) told: Arc<Mutex<Vec<Told>>>,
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
        Self::start_as(cwd, notes, models, home, None)
    }

    /// A backend whose CLI is signed in to `github` with `token`, works in `cwd` and lists the
    /// model [`SEES`].
    pub(crate) fn signed_in(cwd: PathBuf, token: &str, github: &GitHub) -> Self {
        let sees = Offered {
            id: SEES.to_owned(),
            vision: Some(true),
            ..Default::default()
        };
        let account = Some((token.to_owned(), github.clone()));
        Self::start_as(cwd, false, vec![sees], None, account)
    }

    fn start_as(
        cwd: PathBuf,
        notes: bool,
        models: Vec<Offered>,
        home: Option<PathBuf>,
        account: Option<(String, GitHub)>,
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
        let token = account.as_ref().map(|(token, _)| token.clone());
        let told = account.as_ref().map(|(_, github)| github.told.clone());
        let told = told.unwrap_or_default();
        tokio::spawn(fake_copilot_cli(
            (cli_read, cli_write),
            cwd,
            notes,
            sent.clone(),
            home.clone().map(|home| (home, live.clone())),
            calls.clone(),
            hangs.clone(),
            account,
            told.clone(),
        ));
        let backend = CopilotBackend {
            client,
            login: None,
            sandbox: SandboxSupport::Unknown,
            models: tokio::sync::Mutex::new(Some(models)),
            home,
            profile: None,
            frozen: Arc::default(),
            signed_in_with: (
                token.unwrap_or_else(|| "token".to_owned()),
                "github.com".to_owned(),
            ),
            signed_out: AtomicBool::new(false),
            tools: Default::default(),
            on_path: Vec::new(),
            servers_env: Vec::new(),
            powershell: None,
            needs_powershell: false,
            _held: Vec::new(),
        };
        Self {
            backend,
            sent,
            live,
            told,
            calls,
            hangs,
        }
    }

    /// With `home` its backend's Copilot home.
    pub(crate) fn in_home(mut self, home: PathBuf) -> Self {
        self.backend.home = Some(home);
        self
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
pub(super) async fn read_frame(reader: &mut tokio::io::DuplexStream) -> Option<Value> {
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

pub(super) async fn write_frame(writer: &mut tokio::io::DuplexStream, value: &Value) {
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
/// each method called in `calls`, runs a command for a message with [`FAILS_AT_LENGTH`], after
/// which it keeps in `told` what the model got, and leaves a message with [`FALLS_SILENT`]
/// unanswered, and all after one with [`FREEZES`] or as `hangs` says. With `account`, its token
/// and GitHub, it is signed in, and keeps its sessions there ([`GitHub::reply`]).
#[allow(clippy::too_many_arguments)]
async fn fake_copilot_cli(
    (mut read, mut write): (tokio::io::DuplexStream, tokio::io::DuplexStream),
    cwd: PathBuf,
    notes: bool,
    sent: Sent,
    live: Option<(PathBuf, Live)>,
    calls: Arc<Mutex<Vec<String>>>,
    hangs: Hangs,
    account: Option<(String, GitHub)>,
    told: Arc<Mutex<Vec<Told>>>,
) {
    let mut created: Option<String> = None;
    let mut creating: Option<Value> = None;
    let (mut outputs, mut hooked) = (Some(std::env::temp_dir()), false);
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
            if message.contains(FALLS_SILENT) && !message.contains(FAILS_AT_LENGTH) {
                continue;
            }
        }
        if hangs.frozen.load(Ordering::SeqCst) {
            continue;
        }
        if matches!(method, "session.create" | "session.resume") {
            outputs = output_folder(&frame["params"]);
            hooked = frame["params"]["hooks"]["hasHandlers"] == true;
        }
        let signed_in = match &account {
            Some((token, github)) => github.reply(token, method, &frame["params"]).await,
            None => None,
        };
        let reply = match method {
            _ if signed_in.is_some() => {
                let (reply, event) = signed_in.unwrap();
                if let Some(event) = event {
                    write_frame(&mut write, &event).await;
                }
                reply
            }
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
                let fails = frame.to_string().contains(FAILS_AT_LENGTH)
                    || account.as_ref().is_some_and(|(_, github)| {
                        github.was_asked(&frame["params"]["sessionId"], FAILS_AT_LENGTH)
                    });
                if fails {
                    let id = &frame["params"]["sessionId"];
                    let got =
                        long_command(&mut read, &mut write, id, outputs.as_deref(), hooked).await;
                    let said = got.output.clone();
                    told.lock().unwrap().push(got);
                    if frame.to_string().contains(FALLS_SILENT) {
                        continue;
                    }
                    let start = json!({"toolCallId": "c", "toolName": "bash",
                                       "arguments": {"command": "cargo test"}});
                    let end = json!({"toolCallId": "c", "success": true,
                                     "result": {"content": said}});
                    for (kind, data) in [
                        ("tool.execution_start", start),
                        ("tool.execution_complete", end),
                    ] {
                        let event = json!({
                            "id": kind, "timestamp": "2026-01-01T00:00:00Z", "parentId": null,
                            "type": kind, "data": data,
                        });
                        let event = json!({"jsonrpc": "2.0", "method": "session.event", "params": {
                            "sessionId": frame["params"]["sessionId"], "event": event,
                        }});
                        write_frame(&mut write, &event).await;
                    }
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
    if let Some((token, github)) = account {
        github.seen.lock().unwrap().closed.insert(token);
    }
}
