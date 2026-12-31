//! A client for the MCP servers the owner's folders offer (see [`crate::mcp`]), for the next
//! steps Chat offers through them (#1746, see [`crate::chat_tools`]): it lists a server's
//! tools, with the annotations that say what each does, and calls one. A local server is
//! started with its command, arguments and environment in its folder, spoken to over stdio
//! (newline-delimited JSON-RPC), and stopped when the client goes; a remote one is reached over
//! streamable HTTP, with its headers. A server is told the call alone: the secrets in its
//! definition reach it as its owner set them, and are never shown or logged.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

use crate::mcp::McpServer;
use crate::workiq::client::Tool;

/// The MCP version Proofkin speaks.
pub(crate) const PROTOCOL_VERSION: &str = "2025-06-18";
/// How long a server may take to start and answer, or to list its tools.
pub const LIST_WAIT: Duration = Duration::from_secs(30);
/// How long a tool call may take.
pub const CALL_WAIT: Duration = Duration::from_secs(120);
/// The most pages of tools read.
const MAX_PAGES: usize = 10;
/// The longest message a server may answer with, in bytes.
const MAX_MESSAGE: usize = 4 * 1024 * 1024;

/// What a tool call answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answered {
    /// Its text content, joined; its structured content as JSON when it has no text.
    pub text: String,
    /// The tool said it failed (`isError`).
    pub is_error: bool,
}

/// Why a call has no answer, and whether it was sent: then it isn't known whether the tool
/// ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallError {
    pub message: String,
    pub sent: bool,
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// A session with one MCP server.
pub struct McpClient {
    session: Session,
    next_id: u64,
}

enum Session {
    Local(Box<Local>),
    Remote(Remote),
}

/// A local server, running.
struct Local {
    _child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

/// A remote server, over streamable HTTP.
struct Remote {
    http: reqwest::Client,
    url: String,
    headers: Vec<(String, String)>,
    session_id: Option<String>,
    protocol: Option<String>,
}

impl McpClient {
    /// A session with `server`, started in folder `dir` when it is local, once it answered
    /// `initialize` within `wait`.
    pub async fn connect(server: &McpServer, dir: Option<&Path>, wait: Duration) -> Result<Self> {
        if server.workiq {
            bail!("Work IQ through this agent's gateway is no server of its own");
        }
        if server.sse {
            bail!("the server speaks MCP's older HTTP and SSE transport, which Chat doesn't use");
        }
        // A built-in server's install must be there and whole before it starts.
        if let Some(preset) = &server.preset {
            preset.ready().await?;
        }
        let session = match (&server.command, &server.url) {
            (Some(command), _) => Session::Local(Box::new(Local::start(command, server, dir)?)),
            (None, Some(url)) => Session::Remote(Remote {
                http: crate::workiq::client::http_client_builder(CALL_WAIT)?
                    .redirect(same_origin())
                    .build()
                    .context("could not build the HTTP client")?,
                url: url.clone(),
                headers: server
                    .headers
                    .iter()
                    .map(|(name, value)| (name.clone(), value.clone()))
                    .collect(),
                session_id: None,
                protocol: None,
            }),
            (None, None) => bail!("the server has no command or URL"),
        };
        let mut client = Self {
            session,
            next_id: 1,
        };
        let initialized = client
            .request(
                "initialize",
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": {},
                    "clientInfo": { "name": "proofkin", "version": env!("CARGO_PKG_VERSION") },
                }),
                wait,
            )
            .await
            .map_err(|e| anyhow::anyhow!("the server didn't start: {}", e.message))?;
        if let Session::Remote(remote) = &mut client.session {
            remote.protocol = Some(
                initialized
                    .get("protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or(PROTOCOL_VERSION)
                    .to_owned(),
            );
        }
        client
            .notify("notifications/initialized", wait)
            .await
            .map_err(|e| anyhow::anyhow!("the server didn't start: {}", e.message))?;
        Ok(client)
    }

    /// The server's tools, each page of them, within `wait` each.
    pub async fn tools(&mut self, wait: Duration) -> Result<Vec<Tool>> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let params = match &cursor {
                Some(cursor) => json!({ "cursor": cursor }),
                None => json!({}),
            };
            let page = self
                .request("tools/list", params, wait)
                .await
                .map_err(|e| anyhow::anyhow!("listing its tools: {}", e.message))?;
            let listed: Vec<Tool> =
                serde_json::from_value(page.get("tools").cloned().unwrap_or(json!([])))
                    .context("the server's list of tools doesn't parse")?;
            tools.extend(listed);
            cursor = page
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        Ok(tools)
    }

    /// Calls `tool` with `arguments` once, within `wait`.
    pub async fn call(
        &mut self,
        tool: &str,
        arguments: Value,
        wait: Duration,
    ) -> Result<Answered, CallError> {
        let result = self
            .request(
                "tools/call",
                json!({ "name": tool, "arguments": arguments }),
                wait,
            )
            .await?;
        let mut text: Vec<&str> = result
            .get("content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect();
        let structured = result
            .get("structuredContent")
            .filter(|value| !value.is_null())
            .map(Value::to_string);
        if text.is_empty()
            && let Some(structured) = &structured
        {
            text.push(structured);
        }
        Ok(Answered {
            text: text.join("\n"),
            is_error: result.get("isError").and_then(Value::as_bool) == Some(true),
        })
    }

    /// Sends request `method` with `params`, and waits up to `wait` for its result.
    async fn request(
        &mut self,
        method: &str,
        params: Value,
        wait: Duration,
    ) -> Result<Value, CallError> {
        let id = self.next_id;
        self.next_id += 1;
        let message = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let mut sent = false;
        let answer = match &mut self.session {
            Session::Local(local) => {
                tokio::time::timeout(wait, local.exchange(&message, id, &mut sent)).await
            }
            Session::Remote(remote) => {
                tokio::time::timeout(wait, remote.exchange(&message, Some(id), &mut sent)).await
            }
        };
        let reply = match answer {
            Ok(Ok(Some(reply))) => reply,
            Ok(Ok(None)) => {
                return Err(CallError {
                    message: "the server answered nothing".into(),
                    sent,
                });
            }
            Ok(Err(e)) => {
                return Err(CallError {
                    message: crate::redact::redact(&format!("{e:#}")).0,
                    sent,
                });
            }
            Err(_) => {
                return Err(CallError {
                    message: format!("the server didn't answer in {} seconds", wait.as_secs()),
                    sent,
                });
            }
        };
        if let Some(error) = reply.get("error") {
            let said = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("an error");
            return Err(CallError {
                message: crate::workiq::notice::clean_to(&format!("the server said: {said}"), 600),
                sent: true,
            });
        }
        Ok(reply.get("result").cloned().unwrap_or(Value::Null))
    }

    /// Sends notification `method`.
    async fn notify(&mut self, method: &str, wait: Duration) -> Result<(), CallError> {
        let message = json!({ "jsonrpc": "2.0", "method": method });
        let mut sent = false;
        let done = match &mut self.session {
            Session::Local(local) => tokio::time::timeout(wait, local.write(&message))
                .await
                .map(|written| written.map(|()| None)),
            Session::Remote(remote) => {
                tokio::time::timeout(wait, remote.exchange(&message, None, &mut sent)).await
            }
        };
        match done {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(e)) => Err(CallError {
                message: format!("{e:#}"),
                sent,
            }),
            Err(_) => Err(CallError {
                message: format!("the server didn't answer in {} seconds", wait.as_secs()),
                sent,
            }),
        }
    }
}

impl Local {
    /// `program` with `server`'s arguments and environment, in `dir`, without the credentials
    /// this process inherited and marked as run for a model.
    fn command(program: &str, server: &McpServer, dir: Option<&Path>) -> Command {
        let mut cmd = Command::new(program);
        cmd.args(&server.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        for var in crate::profile::INHERITED_CREDENTIAL_VARS {
            cmd.env_remove(var);
        }
        cmd.envs(&server.env);
        // Last, so that the server's own settings can't clear it.
        cmd.env(crate::profile::MODEL_SHELL_VAR, "1");
        if let Some(dir) = dir {
            cmd.current_dir(dir);
        }
        cmd
    }

    /// Starts `command` as [`Self::command`] sets it up.
    fn start(command: &str, server: &McpServer, dir: Option<&Path>) -> Result<Self> {
        let spawn = |program: &str| Self::command(program, server, dir).spawn();
        let mut child = match spawn(command) {
            // On Windows, npx and the like are batch files, found only by their extension.
            Err(e)
                if cfg!(windows)
                    && e.kind() == std::io::ErrorKind::NotFound
                    && Path::new(command).extension().is_none() =>
            {
                spawn(&format!("{command}.cmd"))
            }
            spawned => spawned,
        }
        .with_context(|| format!("starting {command}"))?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            bail!("couldn't connect to {command}");
        };
        Ok(Self {
            _child: child,
            stdin,
            stdout: BufReader::new(stdout),
        })
    }

    async fn write(&mut self, message: &Value) -> Result<()> {
        let mut line = serde_json::to_vec(message)?;
        line.push(b'\n');
        self.stdin.write_all(&line).await?;
        self.stdin.flush().await?;
        Ok(())
    }

    /// Writes `message`, then reads up to its response, with `id`: lines that aren't JSON and
    /// notifications are skipped, and a request from the server is told it isn't served.
    async fn exchange(
        &mut self,
        message: &Value,
        id: u64,
        sent: &mut bool,
    ) -> Result<Option<Value>> {
        self.write(message).await?;
        *sent = true;
        loop {
            let line = self.line().await?;
            let Ok(reply) = serde_json::from_slice::<Value>(&line) else {
                continue;
            };
            if reply.get("method").is_some() {
                if let Some(asked) = reply.get("id").filter(|asked| !asked.is_null()) {
                    let answer = if reply.get("method").and_then(Value::as_str) == Some("ping") {
                        json!({ "jsonrpc": "2.0", "id": asked, "result": {} })
                    } else {
                        json!({ "jsonrpc": "2.0", "id": asked,
                                "error": { "code": -32601, "message": "not served" } })
                    };
                    self.write(&answer).await?;
                }
                continue;
            }
            if reply.get("id").and_then(Value::as_u64) == Some(id) {
                return Ok(Some(reply));
            }
        }
    }

    /// The server's next line, at most [`MAX_MESSAGE`] bytes.
    async fn line(&mut self) -> Result<Vec<u8>> {
        let mut line = Vec::new();
        loop {
            let available = self.stdout.fill_buf().await?;
            if available.is_empty() {
                bail!("the server stopped");
            }
            let (taken, ends) = match available.iter().position(|b| *b == b'\n') {
                Some(at) => (at + 1, true),
                None => (available.len(), false),
            };
            line.extend_from_slice(&available[..taken]);
            self.stdout.consume(taken);
            if line.len() > MAX_MESSAGE {
                bail!("the server answered with more than {MAX_MESSAGE} bytes");
            }
            if ends {
                return Ok(line);
            }
        }
    }
}

/// The redirects a remote server's requests follow: within its own origin only, a few at most.
/// Its headers can hold secrets, and a redirect elsewhere would carry them there.
fn same_origin() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        let to = attempt.url();
        let home = attempt.previous().first().is_some_and(|from| {
            from.scheme() == to.scheme()
                && from.host_str() == to.host_str()
                && from.port_or_known_default() == to.port_or_known_default()
        });
        if home && attempt.previous().len() <= 5 {
            attempt.follow()
        } else {
            attempt.stop()
        }
    })
}

impl Remote {
    /// Posts `message` and reads its response, with `id` (none for a notification), from the
    /// JSON or the event stream the server answers with.
    async fn exchange(
        &mut self,
        message: &Value,
        id: Option<u64>,
        sent: &mut bool,
    ) -> Result<Option<Value>> {
        let mut request = self
            .http
            .post(&self.url)
            .header("Accept", "application/json, text/event-stream")
            .header("Content-Type", "application/json")
            .body(serde_json::to_vec(message)?);
        for (name, value) in &self.headers {
            request = request.header(name, value);
        }
        if let Some(protocol) = &self.protocol {
            request = request.header("MCP-Protocol-Version", protocol);
        }
        if let Some(session) = &self.session_id {
            request = request.header("Mcp-Session-Id", session);
        }
        *sent = true;
        let mut response = request
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("the request failed: {}", e.without_url()))?;
        let status = response.status();
        if let Some(session) = response
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
        {
            self.session_id = Some(session.to_owned());
        }
        let streamed = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|kind| kind.to_ascii_lowercase().contains("text/event-stream"));
        // Read as it comes, and no further than MAX_MESSAGE: a server can't make this agent
        // hold more.
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| anyhow::anyhow!("reading the answer failed: {}", e.without_url()))?
        {
            if bytes.len() + chunk.len() > MAX_MESSAGE {
                bail!("the server answered with more than {MAX_MESSAGE} bytes");
            }
            bytes.extend_from_slice(&chunk);
        }
        if !status.is_success() {
            bail!("the server answered {status}");
        }
        let Some(id) = id else {
            return Ok(None);
        };
        let text = String::from_utf8_lossy(&bytes);
        if !streamed {
            return serde_json::from_str(&text)
                .map(Some)
                .context("the server's answer isn't JSON");
        }
        // Server-sent events: each event's data lines, joined, until the response with `id`.
        for event in text.replace("\r\n", "\n").split("\n\n") {
            let data: Vec<&str> = event
                .lines()
                .filter_map(|line| line.strip_prefix("data:"))
                .map(str::trim_start)
                .collect();
            if let Ok(reply) = serde_json::from_str::<Value>(&data.join("\n"))
                && reply.get("id").and_then(Value::as_u64) == Some(id)
            {
                return Ok(Some(reply));
            }
        }
        bail!("the server's event stream has no answer to request {id}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp_preset::McpPreset;

    #[tokio::test]
    async fn chat_doesnt_start_a_devbox_server_that_cant_be_made_ready() {
        let mut server = McpServer::local("no-such-program-for-proofkin", Vec::new());
        // Its version changed by hand to one that can't be installed: no install is touched.
        server.preset = Some(McpPreset::DevBox {
            version: "latest".into(),
        });
        let Err(err) = McpClient::connect(&server, None, LIST_WAIT).await else {
            panic!("it started");
        };
        let err = err.to_string();
        assert!(err.contains("--version \"latest\" isn't an exact"), "{err}");
    }

    #[test]
    fn a_local_server_is_marked_as_a_models_whatever_its_own_settings_say() {
        let marker = crate::profile::MODEL_SHELL_VAR;
        let mut server = McpServer::local("server", Vec::new());
        server.env.insert(marker.into(), String::new());
        server.env.insert("KEPT".into(), "yes".into());
        let command = Local::command("server", &server, None);
        let set = |name: &str| {
            let found = command.as_std().get_envs().find(|(key, _)| *key == name);
            found.and_then(|(_, value)| value?.to_str())
        };
        assert_eq!(set(marker), Some("1"));
        assert_eq!(set("KEPT"), Some("yes"));
    }
}
