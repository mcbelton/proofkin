//! What the web UI's tests of more than one area share (#4944): the fake models, the pages and
//! requests they make, and the boss, workers and GitHub they run on. A helper that only one
//! area's tests use stays with them.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use iroh::{Endpoint, endpoint::presets};
use proofkin::models::Offered;
use proofkin::peer_usage::{Caps, UsageBook};
use proofkin::shares::ShareStore;
use proofkin::ui::{self, UiInfo};
use proofkin::{
    Access, Agent, AgentConfig, Executor, LlmTask, Network, Profile, Provider, Ran, SecretKey,
    TaskContext, TrustedPeer,
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::TcpStream;
use tokio::sync::Semaphore;

use crate::common::wait;
use crate::told;

pub(crate) struct Echo;

#[async_trait]
impl Executor for Echo {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, task: &LlmTask, _ctx: &TaskContext) -> anyhow::Result<Ran> {
        let task = &told::as_written(task);
        // "hang" asked alone, or last in a conversation's context.
        if task.prompt == "hang" || task.prompt.ends_with("\n\nhang") {
            std::future::pending::<()>().await;
        }
        // The provider says which model answered (only for "hello", so peers' results
        // elsewhere keep their exact output).
        let model = (task.prompt == "hello").then(|| "echo-model-1".to_owned());
        Ok(Ran::new(format!("echo: {}", task.prompt), model))
    }

    /// Copilot offers two models: one with reasoning levels, one without.
    async fn list_models(&self, provider: Provider) -> anyhow::Result<Vec<Offered>> {
        let model = |id: &str, efforts: &[&str]| Offered {
            id: id.into(),
            name: id.into(),
            efforts: efforts.iter().map(|e| e.to_string()).collect(),
            ..Default::default()
        };
        Ok(match provider {
            Provider::Copilot => vec![
                model("echo-big", &["low", "high", "max"]),
                model("echo-small", &[]),
            ],
            Provider::Claude | Provider::Codex => Vec::new(),
        })
    }
}

pub(crate) struct Response {
    pub(crate) status: u16,
    pub(crate) headers: String,
    pub(crate) body: String,
}

impl Response {
    pub(crate) fn json(&self) -> Value {
        serde_json::from_str(&self.body).expect("JSON body")
    }
}

/// `GET path` of a state the web UI keeps and answers from at once (#3180, such as /api/ops),
/// once it was worked out again after this call began (`?refresh=1`), so it has what the test
/// changed before.
pub(crate) async fn fresh_state(port: u16, token: &str, path: &str) -> Value {
    let host = format!("127.0.0.1:{port}");
    let refresh = format!(
        "{path}{}refresh=1",
        if path.contains('?') { '&' } else { '?' }
    );
    let asked = request(port, "GET", &refresh, &host, Some(token), None).await;
    assert_eq!(asked.status, 200, "GET {refresh}: {}", asked.body);
    settled_state(port, token, path).await
}

/// `GET path` of a state the web UI keeps (#3180) once it has one and no refresh of it runs.
pub(crate) async fn settled_state(port: u16, token: &str, path: &str) -> Value {
    let host = format!("127.0.0.1:{port}");
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        let answer = request(port, "GET", path, &host, Some(token), None).await;
        assert_eq!(answer.status, 200, "GET {path}: {}", answer.body);
        let state = answer.json();
        if state["state_refreshing"] == false && !state["state_at_ms"].is_null() {
            return state;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "GET {path} never settled: {state}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

pub(crate) async fn request(
    port: u16,
    method: &str,
    path: &str,
    host: &str,
    token: Option<&str>,
    body: Option<&str>,
) -> Response {
    request_with(port, method, path, host, token, body, &[]).await
}

/// [`request`] with more headers, such as a proxy's.
pub(crate) async fn request_with(
    port: u16,
    method: &str,
    path: &str,
    host: &str,
    token: Option<&str>,
    body: Option<&str>,
    headers: &[(&str, &str)],
) -> Response {
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n");
    for (name, value) in headers {
        req += &format!("{name}: {value}\r\n");
    }
    if let Some(token) = token {
        req += &format!("Authorization: Bearer {token}\r\n");
    }
    let body = body.unwrap_or("");
    if !body.is_empty() {
        req += &format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        );
    }
    req += "\r\n";
    req += body;
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).await.unwrap();
    let (head, body) = raw.split_once("\r\n\r\n").expect("HTTP response");
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    Response {
        status,
        headers: head.to_ascii_lowercase(),
        body: body.to_owned(),
    }
}

pub(crate) struct ChatPage {
    pub(crate) agent: Agent,
    pub(crate) port: u16,
    pub(crate) host: String,
    pub(crate) token: String,
}

impl ChatPage {
    pub(crate) async fn call(&self, method: &str, path: &str, body: Option<Value>) -> Response {
        request(
            self.port,
            method,
            path,
            &self.host,
            Some(&self.token),
            body.map(|val| val.to_string()).as_deref(),
        )
        .await
    }

    pub(crate) fn id(&self) -> String {
        self.agent.id().to_string()
    }

    pub(crate) async fn private(&self, text: &str, recipients: Vec<String>) -> Response {
        self.call(
            "POST",
            "/api/private-chat",
            Some(json!({ "text": text, "recipients": recipients })),
        )
        .await
    }

    pub(crate) async fn history(&self) -> Value {
        let response = self.call("GET", "/api/private-chat", None).await;
        assert_eq!(response.status, 200, "{}", response.body);
        assert!(response.headers.contains("cache-control: no-store"));
        response.json()
    }

    pub(crate) async fn events(&self, path: &str) -> Lines<BufReader<TcpStream>> {
        ui_events(self.port, path, &self.token).await
    }
}

pub(crate) async fn ui_events(port: u16, path: &str, token: &str) -> Lines<BufReader<TcpStream>> {
    tokio::time::timeout(wait(), async {
        let mut socket = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let crlf = String::from_iter([char::from(13), char::from(10)]);
        let get = format!(
            "GET {path}?token={token} HTTP/1.1{crlf}Host: 127.0.0.1:{port}{crlf}Connection: close{crlf}{crlf}"
        );
        socket.write_all(get.as_bytes()).await.unwrap();
        let mut lines = BufReader::new(socket).lines();
        let status = lines.next_line().await.unwrap().unwrap();
        assert!(status.starts_with("HTTP/1.1 200 "), "{path}: {status}");
        while !lines.next_line().await.unwrap().unwrap().is_empty() {}
        lines
    })
    .await
    .expect("event stream opened")
}

pub(crate) async fn next_chat_event(
    events: &mut Lines<BufReader<TcpStream>>,
    public: bool,
) -> Value {
    tokio::time::timeout(wait(), async {
        let mut name = None;
        loop {
            let line = events.next_line().await.unwrap().expect("stream closed");
            if let Some(event) = line.strip_prefix("event: ") {
                name = Some(event.to_owned());
            }
            // SSE data is a JSON line; HTTP chunk lengths and keepalives are not.
            if let Some(data) = line.strip_prefix("data: ") {
                // The private chat's messages come on the activity stream under their own
                // event name (#2020), never as activity.
                let named = name.take();
                if public && named.as_deref() == Some(PRIVATE_CHAT_EVENT) {
                    continue;
                }
                let event: Value = serde_json::from_str(data).unwrap();
                if event["type"] == "keepalive" || event["type"] == "opened" {
                    continue;
                }
                if !public {
                    return event;
                }
                if event["type"] == "feed" && event["item"]["kind"] == "chat" {
                    return event["item"].clone();
                }
                assert!(
                    event["text"].is_null(),
                    "private item on the activity stream"
                );
            }
        }
    })
    .await
    .expect("chat event arrived")
}

pub(crate) async fn chat_pages<const COUNT: usize>(
    home: &std::path::Path,
    names: [&str; COUNT],
    legacy: Option<&str>,
) -> [ChatPage; COUNT] {
    let identities = names.map(|name| (name, SecretKey::generate()));
    let mut pages = Vec::new();
    for (name, key) in &identities {
        let mut config = AgentConfig::new(*name, key.clone());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config.machine_home = Some(home.to_path_buf());
        config.private_chat = legacy != Some(*name);
        if *name == "alice" {
            config.owner = Some("boss".into());
            config.owner_id = Some(identities[0].1.public());
        }
        for (alias, peer) in &identities {
            if alias != name {
                config.trust.allow(TrustedPeer {
                    name: (*alias).into(),
                    id: peer.public(),
                    addrs: Default::default(),
                    can_delegate: false,
                    can_upgrade: false,
                    can_control: false,
                    paused: false,
                    tasks_per_hour: 0,
                    access: Access::ReadOnly,
                    shares: Vec::new(),
                    m365: None,
                    own: false,
                    github: None,
                    agents: Vec::new(),
                });
            }
        }
        let profile = Profile::open_in(home, name).unwrap();
        config.trust.save(&profile.trust_path()).unwrap();
        config.chat_context_profile = Some(profile.clone());
        let (agent, events) = Agent::bind(config).await.unwrap();
        let server = ui::start(
            agent.clone(),
            events,
            UiInfo {
                profile,
                network: Network::Local,
                serving: false,
                access: Access::ReadOnly,
                workspace: home.to_path_buf(),
                providers: Vec::new(),
                accounts: Vec::new(),
                workers: None,
            },
            None,
            "127.0.0.1:0".parse().unwrap(),
        )
        .await
        .unwrap();
        let (address, token) = server.url.split_once("/#t=").unwrap();
        let port = address.rsplit_once(':').unwrap().1;
        pages.push(ChatPage {
            agent,
            port: port.parse().unwrap(),
            host: format!("127.0.0.1:{port}"),
            token: token.into(),
        });
    }
    let Ok(pages) = pages.try_into() else {
        panic!("expected {COUNT} chat pages");
    };
    pages
}

pub(crate) async fn connect_chat(left: &ChatPage, right: &ChatPage) {
    left.agent.connect(right.agent.addr()).await.unwrap();
    tokio::time::timeout(wait(), async {
        for (from, to) in [(left, right), (right, left)] {
            while !from
                .agent
                .peers()
                .iter()
                .any(|peer| peer.id == to.agent.id())
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    })
    .await
    .expect("chat peers connected");
}

pub(crate) struct ReleasePeer {
    pub(crate) signer: SecretKey,
    pub(crate) _endpoint: Endpoint,
    pub(crate) _connection: iroh::endpoint::Connection,
    pub(crate) writer: iroh::endpoint::SendStream,
    pub(crate) reader: Lines<BufReader<iroh::endpoint::RecvStream>>,
}

impl ReleasePeer {
    pub(crate) async fn connect(boss: &ChatPage, name: &str, version: Option<&str>) -> Self {
        Self::connect_with_upgrade(boss, name, version, SecretKey::generate(), false).await
    }

    pub(crate) async fn connect_with_upgrade(
        boss: &ChatPage,
        name: &str,
        version: Option<&str>,
        signer: SecretKey,
        can_upgrade: bool,
    ) -> Self {
        let endpoint = Endpoint::builder(presets::Minimal)
            .secret_key(signer.clone())
            .alpns(vec![proofkin::protocol::ALPN.to_vec()])
            .bind_addr("127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap())
            .unwrap()
            .bind()
            .await
            .unwrap();
        boss.agent.allow(signoff_peer(name, signer.public()));
        let (connection, writer, reader) = tokio::time::timeout(wait(), async {
            let addr = endpoint.addr();
            let (dial, conn) = tokio::join!(boss.agent.connect(addr.clone()), async {
                endpoint.accept().await.unwrap().await.unwrap()
            });
            dial.unwrap();
            let (mut writer, recv) = conn.accept_bi().await.unwrap();
            let mut reader = BufReader::new(recv).lines();
            let first = reader.next_line().await.unwrap().unwrap();
            let boss_hello: Value = serde_json::from_str(&first).unwrap();
            assert_eq!(boss_hello["type"], "hello");
            assert_eq!(boss_hello["version"], boss.agent.version());
            let mut hello = json!({
                "type": "hello", "name": name, "addr": addr, "capabilities": ["copilot"],
                "can_upgrade": can_upgrade,
                "shares": [{
                    "name": "app", "access": "workspace-write", "worktrees": true,
                    "pull_requests": true,
                }],
            });
            if let Some(version) = version {
                hello["version"] = json!(version);
                hello["confirms_stops"] = json!(version == env!("CARGO_PKG_VERSION"));
            }
            writer
                .write_all(hello.to_string().as_bytes())
                .await
                .unwrap();
            writer.write_all(&[10]).await.unwrap();
            (conn, writer, reader)
        })
        .await
        .expect("release peer handshake");
        wait_until("the peer's hello is listed", || {
            boss.agent
                .peers()
                .iter()
                .any(|peer| peer.id == signer.public())
        })
        .await;
        Self {
            signer,
            _endpoint: endpoint,
            _connection: connection,
            writer,
            reader,
        }
    }

    pub(crate) async fn upgrade_request(&mut self) -> (u64, String) {
        loop {
            let line = self
                .reader
                .next_line()
                .await
                .unwrap()
                .expect("boss disconnected");
            let message = serde_json::from_str(&line).unwrap();
            if let proofkin::Message::UpgradeRequest {
                request_id,
                version,
            } = message
            {
                return (request_id, version);
            }
        }
    }

    pub(crate) async fn disconnect(self, boss: &ChatPage) {
        self._endpoint.close().await;
        wait_until("the release peer disconnected", || {
            !boss
                .agent
                .peers()
                .iter()
                .any(|peer| peer.id == self.signer.public())
        })
        .await;
    }

    pub(crate) async fn task(&mut self) -> (u64, Box<LlmTask>) {
        tokio::time::timeout(wait(), async {
            loop {
                let line = self
                    .reader
                    .next_line()
                    .await
                    .unwrap()
                    .expect("boss disconnected");
                let message = serde_json::from_str(&line).unwrap();
                if let proofkin::Message::TaskRequest {
                    task_id,
                    task,
                    origin: _,
                    rank: _,
                } = message
                {
                    return (task_id, task);
                }
            }
        })
        .await
        .expect("boss sent the step to this peer")
    }

    pub(crate) async fn send(&mut self, message: proofkin::Message) {
        proofkin::protocol::write_message(&mut self.writer, &message)
            .await
            .unwrap();
    }

    pub(crate) async fn result(
        &mut self,
        task_id: u64,
        evidence: Option<proofkin::evidence::Evidence>,
    ) {
        self.send(proofkin::Message::TaskResult {
            task_id,
            ok: true,
            output: "done".into(),
            evidence: evidence.map(Box::new),
            patch: None,
            patch_too_large: false,
            patch_undone: false,
            patch_may_lack: false,
            refused: false,
            stopped: None,
            model: None,
            usage: None,
            round: None,
            model_refused: None,
            failed_sign_ins: None,
            quota: None,
            timing: None,
            answer: None,
        })
        .await;
    }
}

/// The event name of a private chat message on the page's stream, `/api/events` (#2020).
pub(crate) const PRIVATE_CHAT_EVENT: &str = "private-chat";

/// `GET path` with `headers`: the response's head as it came, status line first, and its raw
/// body.
pub(crate) async fn get_with(
    port: u16,
    path: &str,
    token: Option<&str>,
    headers: &[(&str, &str)],
) -> (String, Vec<u8>) {
    let mut req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n");
    for (name, value) in headers {
        req += &format!("{name}: {value}\r\n");
    }
    if let Some(token) = token {
        req += &format!("Authorization: Bearer {token}\r\n");
    }
    req += "\r\n";
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("HTTP response");
    let head = String::from_utf8(raw[..end].to_vec()).unwrap();
    (head, raw[end + 4..].to_vec())
}

/// The `ETag` in a response's `head`, as it came.
pub(crate) fn etag_in(head: &str) -> String {
    head.lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("etag")
                .then(|| value.trim().to_owned())
        })
        .unwrap_or_else(|| panic!("no ETag: {head}"))
}

/// Starts the web UI of profile `solo` in `home`, running its tasks with [`Echo`]:
/// its agent, port and access token.
pub(crate) async fn solo_ui(home: &std::path::Path) -> (Agent, u16, String) {
    ui_of(home, "solo").await
}

/// Starts the web UI of profile `name` in `home`, running its tasks with [`Echo`]:
/// its agent, port and access token.
pub(crate) async fn ui_of(home: &std::path::Path, name: &str) -> (Agent, u16, String) {
    ui_of_at(home, name, None).await
}

pub(crate) async fn ui_of_at(
    home: &std::path::Path,
    name: &str,
    fixture_ms: Option<u64>,
) -> (Agent, u16, String) {
    let mut config = AgentConfig::new(name, SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile: Profile::open_in(home, name).unwrap(),
        network: Network::Local,
        serving: true,
        access: Access::ReadOnly,
        workspace: home.to_path_buf(),
        providers: vec![Provider::Copilot],
        accounts: Vec::new(),
        workers: None,
    };
    let executor: Option<Arc<dyn Executor>> = Some(Arc::new(Echo));
    let server = match fixture_ms {
        Some(ms) => ui::start_for_fixture(agent.clone(), events, info, executor, ms).await,
        None => {
            let bind = "127.0.0.1:0".parse().unwrap();
            ui::start(agent.clone(), events, info, executor, bind).await
        }
    }
    .unwrap();
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    (agent, port.parse().unwrap(), token.to_owned())
}

pub(crate) async fn new_ui_session(port: u16, link: &str) -> String {
    let host = format!("127.0.0.1:{port}");
    let res = request(port, "POST", "/api/session", &host, Some(link), None).await;
    assert_eq!(res.status, 200);
    assert!(res.headers.contains("cache-control: no-store"));
    let session = res.json()["session"].as_str().unwrap().to_owned();
    assert_eq!(
        data_encoding::HEXLOWER
            .decode(session.as_bytes())
            .unwrap()
            .len(),
        32
    );
    session
}

pub(crate) async fn wait_kept(path: &std::path::Path, want: &str) {
    let kept = || {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|file| file["tasks"].as_array().cloned())
            .unwrap_or_default()
            .iter()
            .map(|t| format!("{}:{}", t["id"], t["status"].as_str().unwrap()))
            .collect::<Vec<_>>()
            .join(" ")
    };
    tokio::time::timeout(wait(), async {
        while kept() != want {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("tasks.json keeps {:?}, not {want:?}", kept()));
}

/// The tasks of `page`'s list, by ID, with their status.
pub(crate) async fn task_statuses(page: &ChatPage) -> Vec<(u64, String)> {
    let state = page.call("GET", "/api/state", None).await.json();
    let mut all: Vec<(u64, String)> = state["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            (
                t["id"].as_u64().unwrap(),
                t["status"].as_str().unwrap().into(),
            )
        })
        .collect();
    all.sort();
    all
}

/// The IDs of the tasks in `page`'s list.
pub(crate) async fn task_ids(page: &ChatPage) -> Vec<u64> {
    task_statuses(page)
        .await
        .into_iter()
        .map(|(id, _)| id)
        .collect()
}

/// Runs `prompt` on `page`'s agent with [`Echo`]: its task ID.
pub(crate) async fn run_echo_task(page: &ChatPage, prompt: &str) -> u64 {
    let body = json!({ "provider": "copilot", "prompt": prompt, "target": "local" });
    let started = page.call("POST", "/api/tasks", Some(body)).await;
    assert_eq!(started.status, 200, "{}", started.body);
    started.json()["id"].as_u64().unwrap()
}

/// Starts plan `text` on `page` (no retrospective): its plan ID and its steps' task IDs.
pub(crate) async fn start_plan_on(page: &ChatPage, text: &str) -> Value {
    let text = format!("retro: off\n{text}");
    let started = page
        .call("POST", "/api/plans", Some(json!({ "text": text })))
        .await;
    assert_eq!(started.status, 200, "{}", started.body);
    started.json()
}

/// Approves the open sign-off `approval` of `page`.
pub(crate) async fn approve_signoff(page: &ChatPage, approval: &str) {
    let answer = page
        .call("POST", approval, Some(json!({ "approved": true })))
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
}

/// Runs the tasks it is given like [`Echo`], holding those whose prompt has a gate until
/// it opens; it notes each task as it starts and ends, and each one stopped before it ended.
pub(crate) struct Gated {
    pub(crate) gates: std::collections::HashMap<String, Arc<tokio::sync::Semaphore>>,
    pub(crate) started: std::sync::Mutex<Vec<String>>,
    pub(crate) ended: std::sync::Mutex<Vec<String>>,
    pub(crate) stopped: std::sync::Mutex<Vec<String>>,
}

/// Notes a task's prompt in `stopped` when its work is dropped before it ends.
pub(crate) struct NoteStop<'a>(
    pub(crate) &'a std::sync::Mutex<Vec<String>>,
    pub(crate) Option<String>,
);

impl Drop for NoteStop<'_> {
    fn drop(&mut self) {
        if let Some(prompt) = self.1.take() {
            self.0.lock().unwrap().push(prompt);
        }
    }
}

#[async_trait]
impl Executor for Gated {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, task: &LlmTask, _ctx: &TaskContext) -> anyhow::Result<Ran> {
        let task = &told::as_written(task);
        self.started.lock().unwrap().push(task.prompt.clone());
        let mut stop = NoteStop(&self.stopped, Some(task.prompt.clone()));
        if let Some(gate) = self.gates.get(&task.prompt) {
            gate.acquire().await.unwrap().forget();
        }
        stop.1 = None;
        self.ended.lock().unwrap().push(task.prompt.clone());
        Ok(Ran::new(format!("echo: {}", task.prompt), None))
    }
}

/// A worker running [`Gated`] tasks, and a boss with the web UI that sends it plans, for the
/// pause tests (#1035). The boss can stop and start again on the same profile. With a second
/// worker, `worker2`, steps move between them (#1309).
pub(crate) struct PauseRig {
    pub(crate) home: tempfile::TempDir,
    pub(crate) boss_key: SecretKey,
    pub(crate) worker_key: SecretKey,
    pub(crate) worker: Agent,
    pub(crate) _worker_events: tokio::sync::mpsc::UnboundedReceiver<proofkin::Event>,
    pub(crate) worked: Arc<Gated>,
    pub(crate) second: Option<SecondWorker>,
}

/// The second worker of a [`PauseRig`], `worker2`: it holds none of its tasks.
pub(crate) struct SecondWorker {
    pub(crate) key: SecretKey,
    pub(crate) agent: Agent,
    pub(crate) _events: tokio::sync::mpsc::UnboundedReceiver<proofkin::Event>,
    pub(crate) worked: Arc<Gated>,
}

/// A running boss of a [`PauseRig`].
pub(crate) struct PauseBoss {
    pub(crate) agent: Agent,
    pub(crate) port: u16,
    pub(crate) host: String,
    pub(crate) token: String,
}

pub(crate) fn pause_trust(name: &str, key: &SecretKey, delegate: bool) -> TrustedPeer {
    TrustedPeer {
        name: name.into(),
        id: key.public(),
        addrs: Default::default(),
        can_delegate: delegate,
        can_upgrade: false,
        can_control: false,
        paused: false,
        tasks_per_hour: 100,
        access: Access::ReadOnly,
        shares: vec!["data".into()],
        m365: None,
        own: false,
        github: None,
        agents: Vec::new(),
    }
}

/// A worker named `name` serving the boss of `boss_key` from `home`, running `gated`'s tasks.
async fn pause_worker(
    name: &str,
    key: &SecretKey,
    boss_key: &SecretKey,
    home: &std::path::Path,
    gated: &[&str],
) -> (
    Agent,
    tokio::sync::mpsc::UnboundedReceiver<proofkin::Event>,
    Arc<Gated>,
) {
    let worked = Arc::new(Gated {
        gates: gated
            .iter()
            .map(|prompt| ((*prompt).to_owned(), Arc::new(Semaphore::new(0))))
            .collect(),
        started: Default::default(),
        ended: Default::default(),
        stopped: Default::default(),
    });
    let mut worker = AgentConfig::new(name, key.clone());
    worker.network = Network::Local;
    worker.bind = Some("127.0.0.1:0".parse().unwrap());
    worker.trust.allow(pause_trust("boss", boss_key, true));
    worker.executor = Some(worked.clone());
    worker.shares = ShareStore::with_data(home.join(format!("{name}-data")));
    let (worker, events) = Agent::bind(worker).await.unwrap();
    (worker, events, worked)
}

impl PauseRig {
    /// The worker holds the tasks whose prompt is one of `gated` until their gate opens.
    pub(crate) async fn new(gated: &[&str]) -> Self {
        let home = tempfile::tempdir().unwrap();
        let (boss_key, worker_key) = (SecretKey::generate(), SecretKey::generate());
        let worked = Arc::new(Gated {
            gates: gated
                .iter()
                .map(|prompt| ((*prompt).to_owned(), Arc::new(Semaphore::new(0))))
                .collect(),
            started: Default::default(),
            ended: Default::default(),
            stopped: Default::default(),
        });
        let mut worker = AgentConfig::new("worker", worker_key.clone());
        worker.network = Network::Local;
        worker.bind = Some("127.0.0.1:0".parse().unwrap());
        worker.trust.allow(pause_trust("boss", &boss_key, true));
        worker.executor = Some(worked.clone());
        worker.shares = ShareStore::with_data(home.path().join("data"));
        let (worker, worker_events) = Agent::bind(worker).await.unwrap();
        Self {
            home,
            boss_key,
            worker_key,
            worker,
            _worker_events: worker_events,
            worked,
            second: None,
        }
    }

    /// As [`PauseRig::new`], with a second worker, `worker2`, that holds none of its tasks.
    pub(crate) async fn with_second(gated: &[&str]) -> Self {
        let mut rig = Self::new(gated).await;
        let key = SecretKey::generate();
        let (agent, events, worked) =
            pause_worker("worker2", &key, &rig.boss_key, rig.home.path(), &[]).await;
        rig.second = Some(SecondWorker {
            key,
            agent,
            _events: events,
            worked,
        });
        rig
    }

    /// Opens the gate of the tasks whose prompt is `prompt`, for `n` of them.
    pub(crate) fn open(&self, prompt: &str, n: usize) {
        self.worked.gates[prompt].add_permits(n);
    }

    /// How many times the worker started a task whose own one-line prompt is `prompt`.
    /// Any context from earlier steps comes before that line.
    pub(crate) fn started(&self, prompt: &str) -> usize {
        let started = self.worked.started.lock().unwrap();
        started
            .iter()
            .filter(|p| p.lines().last() == Some(prompt))
            .count()
    }

    pub(crate) async fn until_started(&self, prompt: &str, times: usize) {
        tokio::time::timeout(wait(), async {
            while self.started(prompt) < times {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{prompt} didn't start {times} time(s)"));
    }

    /// Starts the boss (again), connected to the worker.
    pub(crate) async fn boss(&self) -> PauseBoss {
        let profile = Profile::open_in(self.home.path(), "boss").unwrap();
        self.boss_with_profile(profile).await
    }

    pub(crate) async fn boss_with_profile(&self, profile: Profile) -> PauseBoss {
        let mut config = AgentConfig::new("boss", self.boss_key.clone());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config
            .trust
            .allow(pause_trust("worker", &self.worker_key, false));
        if let Some(second) = &self.second {
            config
                .trust
                .allow(pause_trust("worker2", &second.key, false));
        }
        config.task_ids = Some(profile.task_ids_path());
        config.task_grace = Duration::from_secs(3600);
        let (agent, events) = Agent::bind(config).await.unwrap();
        let info = UiInfo {
            profile,
            network: Network::Local,
            serving: false,
            access: Access::ReadOnly,
            workspace: self.home.path().to_owned(),
            providers: Vec::new(),
            accounts: Vec::new(),
            workers: None,
        };
        let server = ui::start(
            agent.clone(),
            events,
            info,
            None,
            "127.0.0.1:0".parse().unwrap(),
        )
        .await
        .unwrap();
        agent.connect(self.worker.addr()).await.unwrap();
        if let Some(second) = &self.second {
            agent.connect(second.agent.addr()).await.unwrap();
        }
        let peers = 1 + usize::from(self.second.is_some());
        while agent.peers().len() < peers {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
        let (port, token) = rest.split_once("/#t=").unwrap();
        PauseBoss {
            agent,
            port: port.parse().unwrap(),
            host: format!("127.0.0.1:{port}"),
            token: token.to_owned(),
        }
    }

    /// The plan runs the boss keeps for a restart.
    pub(crate) fn kept(&self) -> Vec<Value> {
        let profile = Profile::open_in(self.home.path(), "boss").unwrap();
        std::fs::read_dir(profile.runs_in_progress_dir())
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| std::fs::read(e.path()).ok())
            .filter_map(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .collect()
    }
}

impl PauseBoss {
    pub(crate) async fn call(&self, method: &str, path: &str) -> Response {
        let body = (method == "POST").then_some("{}");
        request(self.port, method, path, &self.host, Some(&self.token), body).await
    }

    /// Starts plan `text`: its id.
    pub(crate) async fn plan(&self, text: &str) -> u64 {
        let body = json!({ "text": text }).to_string();
        let started = request(
            self.port,
            "POST",
            "/api/plans",
            &self.host,
            Some(&self.token),
            Some(&body),
        )
        .await;
        assert_eq!(started.status, 200, "{}", started.body);
        started.json()["plan"].as_u64().unwrap()
    }

    pub(crate) async fn steps(&self) -> Vec<Value> {
        let state = self.call("GET", "/api/state").await.json();
        state["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| t["step"].is_string())
            .cloned()
            .collect()
    }

    /// Waits until the plan's steps are as `done` says: them then.
    pub(crate) async fn until(&self, what: &str, done: impl Fn(&[Value]) -> bool) -> Vec<Value> {
        let waited = tokio::time::timeout(wait(), async {
            loop {
                let steps = self.steps().await;
                if done(&steps) {
                    return steps;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await;
        match waited {
            Ok(steps) => steps,
            Err(_) => panic!("{what}: {:#?}", self.steps().await),
        }
    }
}

/// Step `step` of `steps`.
pub(crate) fn step_of<'a>(steps: &'a [Value], step: &str) -> &'a Value {
    steps
        .iter()
        .rfind(|t| t["step"] == step)
        .unwrap_or_else(|| panic!("no step {step} in {steps:#?}"))
}

/// Waits until plan step `step`, as `page`'s state has it, is as `done` says (`what`): it then.
pub(crate) async fn until_step(
    page: &ChatPage,
    step: &str,
    what: &str,
    done: impl Fn(&Value) -> bool,
) -> Value {
    let waited = tokio::time::timeout(wait(), async {
        loop {
            let state = page.call("GET", "/api/state", None).await.json();
            let task = state["tasks"]
                .as_array()
                .and_then(|tasks| tasks.iter().rfind(|t| t["step"] == step))
                .cloned();
            if let Some(task) = task.filter(|task| done(task)) {
                return task;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    waited.unwrap_or_else(|_| panic!("timed out waiting until {what}"))
}

impl PauseRig {
    /// Waits until worker stopped the model of each step whose prompt is in `prompts`.
    pub(crate) async fn until_stopped(&self, prompts: &[&str]) {
        tokio::time::timeout(wait(), async {
            loop {
                let stopped = last_lines(&self.worked.stopped);
                if prompts.iter().all(|p| stopped.iter().any(|s| s == p)) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("worker didn't stop {prompts:?}"));
    }
}

/// The own one-line prompts of the tasks in `prompts`, without the context from earlier
/// steps before them.
pub(crate) fn last_lines(prompts: &std::sync::Mutex<Vec<String>>) -> Vec<String> {
    prompts
        .lock()
        .unwrap()
        .iter()
        .map(|p| p.lines().last().unwrap_or_default().to_owned())
        .collect()
}

impl PauseBoss {
    /// Saves squad `name` of `members` in the boss's profile.
    pub(crate) async fn squad(&self, name: &str, members: &[&str]) {
        let made = self
            .send(
                "POST",
                "/api/squads",
                json!({ "name": name, "members": members }),
            )
            .await;
        assert_eq!(made.status, 200, "{}", made.body);
    }
}

impl PauseBoss {
    /// Sends `body` to `path` with `method`.
    pub(crate) async fn send(&self, method: &str, path: &str, body: Value) -> Response {
        let body = body.to_string();
        request(
            self.port,
            method,
            path,
            &self.host,
            Some(&self.token),
            Some(&body),
        )
        .await
    }

    /// The plan check of `text`: its problems.
    pub(crate) async fn check(&self, text: &str) -> Vec<Value> {
        let checked = self
            .send("POST", "/api/plans/check", json!({ "text": text }))
            .await;
        assert_eq!(checked.status, 200, "{}", checked.body);
        checked.json()["problems"].as_array().unwrap().clone()
    }
}

/// The problems of `problems` with code `code`.
pub(crate) fn problems_coded<'a>(problems: &'a [Value], code: &str) -> Vec<&'a Value> {
    problems.iter().filter(|p| p["code"] == code).collect()
}

/// Runs git `args` in repository `dir`.
pub(crate) fn git(dir: &std::path::Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A git repository with one commit.
pub(crate) fn git_repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("README.md"), "demo\n").unwrap();
    git(dir.path(), &["init", "-q"]);
    git(dir.path(), &["config", "core.autocrlf", "false"]);
    git(dir.path(), &["add", "-A"]);
    git(
        dir.path(),
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "-m",
            "init",
        ],
    );
    dir
}

/// The evidence runs the web UI lists, once it lists `count`.
pub(crate) async fn runs_listed(port: u16, token: &str, count: usize) -> Vec<Value> {
    let host = format!("127.0.0.1:{port}");
    tokio::time::timeout(wait(), async {
        loop {
            let runs = request(port, "GET", "/api/runs", &host, Some(token), None)
                .await
                .json();
            let runs = runs["runs"].as_array().cloned().unwrap_or_default();
            if runs.len() >= count {
                return runs;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the web UI didn't list {count} runs"))
}

/// Works in its task's folder: "build it" writes the feature; a step done again writes a
/// changelog once its gate opens; anything else reviews the work, and fails while the work
/// has no changelog.
pub(crate) struct Builder(pub(crate) Arc<Semaphore>);

#[async_trait]
impl Executor for Builder {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> anyhow::Result<Ran> {
        let task = &told::as_written(task);
        if task.prompt.contains("## Changes asked for\n\n") {
            self.0.acquire().await.unwrap().forget();
            let line = task
                .prompt
                .lines()
                .find_map(|line| line.strip_prefix("In changes.txt write: "))
                .unwrap_or("a changelog line");
            std::fs::write(ctx.workspace.join("changes.txt"), format!("{line}\n"))?;
            return Ok(Ran::new("changed it", None));
        }
        if task.prompt.ends_with("build oversized patch") {
            std::fs::write(
                ctx.workspace.join("big.txt"),
                "A line added by the worker.\n".repeat(150_000),
            )?;
            return Ok(Ran::new("built the large file", None));
        }
        if task.prompt.ends_with("build it") {
            std::fs::write(ctx.workspace.join("feature.txt"), "built\n")?;
            return Ok(Ran::new("built it", None));
        }
        anyhow::ensure!(
            ctx.workspace.join("changes.txt").is_file(),
            "the review found no changelog"
        );
        Ok(Ran::new("reviewed it", None))
    }
}

pub(crate) fn signoff_peer(name: &str, id: iroh::EndpointId) -> TrustedPeer {
    signoff_peer_with(name, id, Access::WorkspaceWrite)
}

pub(crate) fn signoff_peer_with(name: &str, id: iroh::EndpointId, access: Access) -> TrustedPeer {
    TrustedPeer {
        name: name.into(),
        id,
        addrs: Default::default(),
        can_delegate: true,
        can_upgrade: false,
        can_control: false,
        paused: false,
        tasks_per_hour: 100,
        access,
        shares: vec!["app".into()],
        m365: None,
        own: false,
        github: None,
        agents: Vec::new(),
    }
}

pub(crate) async fn signoff_page(
    profile: Profile,
    worker: Option<&Agent>,
) -> (ChatPage, ui::UiServer) {
    signoff_page_with_executor(profile, worker, None).await
}

pub(crate) async fn signoff_page_with_executor(
    profile: Profile,
    worker: Option<&Agent>,
    executor: Option<Arc<dyn Executor>>,
) -> (ChatPage, ui::UiServer) {
    signoff_page_with_config(profile, worker, executor, |_| {}).await
}

pub(crate) async fn signoff_page_with_config(
    profile: Profile,
    worker: Option<&Agent>,
    executor: Option<Arc<dyn Executor>>,
    configure: impl FnOnce(&mut AgentConfig),
) -> (ChatPage, ui::UiServer) {
    let mut config = AgentConfig::new("boss", profile.identity().unwrap());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.task_ids = Some(profile.task_ids_path());
    config.executor = executor.clone();
    if let Some(worker) = worker {
        config.trust.allow(signoff_peer("worker", worker.id()));
    }
    configure(&mut config);
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        workspace: profile.dir.clone(),
        profile,
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        providers: Vec::new(),
        accounts: Vec::new(),
        workers: None,
    };
    let server = ui::start(
        agent.clone(),
        events,
        info,
        executor,
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    if let Some(worker) = worker {
        agent.connect(worker.addr()).await.unwrap();
        tokio::time::timeout(wait(), async {
            while agent.peers().is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
    }
    let (address, token) = server.url.split_once("/#t=").unwrap();
    let port = address.rsplit_once(':').unwrap().1;
    let page = ChatPage {
        agent,
        port: port.parse().unwrap(),
        host: format!("127.0.0.1:{port}"),
        token: token.to_owned(),
    };
    (page, server)
}

pub(crate) async fn open_signoff(page: &ChatPage) -> String {
    tokio::time::timeout(wait(), async {
        loop {
            let state = page.call("GET", "/api/state", None).await.json();
            if let Some(a) = state["approvals"].as_array().and_then(|a| a.first()) {
                assert_eq!(a["plan_signoff"], true, "{a}");
                assert!(a["patch"].is_null(), "state does not carry patches: {a}");
                return format!("/api/approvals/{}", a["id"]);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("an open owner sign-off")
}

pub(crate) fn signoff_profile(home: &std::path::Path) -> Profile {
    let mut profile = Profile::open_in(home, "boss").unwrap();
    profile.config.copilot = Some(proofkin::profile::CopilotAuth::Token {
        host: "github.com".into(),
    });
    profile
        .config
        .models
        .entry(Provider::Copilot)
        .or_default()
        .default = Some("boss-reviewer".into());
    profile.save().unwrap();
    profile
}

/// Runs one section of the node test file `file` (relative to the crate), each case of which
/// names its section; the page is from ui/index.html, with app.js's own functions
/// (tests/app-loader.cjs).
pub(crate) fn plan_editor_case(file: &str, section: &str) {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(file);
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the plan editor's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert_eq!(stdout.trim(), format!("ok: {section}"));
}

pub(crate) async fn auto_resume_worker(
    profile: &Profile,
    name: &str,
    key: SecretKey,
    executor: impl Executor + 'static,
) -> (Agent, tokio::sync::mpsc::UnboundedReceiver<proofkin::Event>) {
    let mut config = AgentConfig::new(name, key);
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.trust.allow(signoff_peer_with(
        "boss",
        profile.identity().unwrap().public(),
        Access::Full,
    ));
    config.executor = Some(Arc::new(executor));
    let folder = profile.dir.join(format!("app-{name}"));
    std::fs::create_dir_all(&folder).unwrap();
    config
        .shares
        .add_with(
            "app",
            &folder,
            Access::Full,
            [("broken".into(), "exit 1".into())].into(),
            false,
        )
        .unwrap();
    Agent::bind(config).await.unwrap()
}

pub(crate) async fn connect_resume_worker(page: &ChatPage, name: &str, worker: &Agent) {
    page.agent
        .allow(signoff_peer_with(name, worker.id(), Access::Full));
    page.agent.connect(worker.addr()).await.unwrap();
    wait_until("the worker is connected", || {
        page.agent.peers().iter().any(|peer| {
            peer.id == worker.id() && peer.shares.iter().any(|share| share.name == "app")
        })
    })
    .await;
}

pub(crate) async fn resume_feed(page: &ChatPage) -> Vec<String> {
    page.call("GET", "/api/state", None).await.json()["feed"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|line| line["text"].as_str().map(str::to_owned))
        .collect()
}

/// The page of agent "boss" with squad `devs` of two connected members that run tasks with
/// [`Echo`], m1 and m2, and the members. m1 lets the boss delegate `m1_per_hour` tasks an hour
/// and, with `m1_caps`, caps what the boss may use of its accounts (#1212); m2 lets it delegate
/// 100.
pub(crate) async fn squad_page(
    home: &std::path::Path,
    m1_per_hour: u32,
    m1_caps: Option<Caps>,
) -> (
    ChatPage,
    Vec<(Agent, tokio::sync::mpsc::UnboundedReceiver<proofkin::Event>)>,
) {
    let boss_key = SecretKey::generate();
    let grant = |name: &str, id: iroh::EndpointId, delegate: bool, per_hour: u32| TrustedPeer {
        name: name.into(),
        id,
        addrs: Default::default(),
        can_delegate: delegate,
        can_upgrade: false,
        can_control: false,
        paused: false,
        tasks_per_hour: per_hour,
        access: Access::ReadOnly,
        shares: vec!["data".into()],
        m365: None,
        own: false,
        github: None,
        agents: Vec::new(),
    };
    let mut config = AgentConfig::new("boss", boss_key.clone());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let mut members = Vec::new();
    for (name, per_hour) in [("m1", m1_per_hour), ("m2", 100)] {
        let key = SecretKey::generate();
        let mut member = AgentConfig::new(name, key.clone());
        member.network = Network::Local;
        member.bind = Some("127.0.0.1:0".parse().unwrap());
        member
            .trust
            .allow(grant("boss", boss_key.public(), true, per_hour));
        member.executor = Some(Arc::new(Echo));
        member.shares = ShareStore::with_data(home.join(name));
        if let Some(caps) = m1_caps.filter(|_| name == "m1") {
            let usage = home.join("m1-usage.json");
            proofkin::peer_usage::set_caps(&usage, &boss_key.public(), "boss", caps).unwrap();
            member.peer_usage = Some(Arc::new(UsageBook::new(usage)));
        }
        config.trust.allow(grant(name, key.public(), false, 100));
        members.push(Agent::bind(member).await.unwrap());
    }
    let (boss, events) = Agent::bind(config).await.unwrap();
    for (member, _) in &members {
        boss.connect(member.addr()).await.unwrap();
    }
    wait_until("the boss is connected to both members", || {
        boss.peers().len() >= 2
    })
    .await;
    let info = UiInfo {
        profile: Profile::open_in(home, "boss").unwrap(),
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        workspace: home.to_path_buf(),
        providers: Vec::new(),
        accounts: Vec::new(),
        workers: None,
    };
    let server = ui::start(
        boss.clone(),
        events,
        info,
        None,
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();
    let page = ChatPage {
        agent: boss,
        port,
        host: format!("127.0.0.1:{port}"),
        token: token.to_owned(),
    };
    let made = page
        .call(
            "POST",
            "/api/squads",
            Some(json!({ "name": "devs", "members": ["m1", "m2"] })),
        )
        .await;
    assert_eq!(made.status, 200, "{}", made.body);
    (page, members)
}

pub(crate) async fn wait_until(what: &str, done: impl Fn() -> bool) {
    tokio::time::timeout(wait(), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting until {what}"));
}

pub(crate) struct TrackerFixture {
    pub(crate) home: tempfile::TempDir,
    pub(crate) profile: Profile,
    pub(crate) gh: std::path::PathBuf,
}

impl TrackerFixture {
    pub(crate) fn new() -> Self {
        use proofkin::profile::GithubAuth;

        let home = tempfile::tempdir().unwrap();
        let mut profile = Profile::open_in(&home.path().join("profiles"), "boss").unwrap();
        profile.config.github = Some(GithubAuth::Gh {
            user: "alice".into(),
            host: "github.com".into(),
        });
        profile.save().unwrap();
        let script = home.path().join("fake-gh.cjs");
        std::fs::write(&script, include_str!("../fixtures/tracker_gh.cjs")).unwrap();
        let gh = home
            .path()
            .join(if cfg!(windows) { "gh.cmd" } else { "gh" });
        let script = script.display();
        let launcher = if cfg!(windows) {
            format!("@node \"{script}\" %*\r\n")
        } else {
            format!("#!/bin/sh\nexec node '{script}' \"$@\"\n")
        };
        std::fs::write(&gh, launcher).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        Self { home, profile, gh }
    }

    pub(crate) fn command(&self, args: &[&str]) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_proofkin"));
        command
            .args(args)
            .env("PROOFKIN_HOME", self.home.path())
            .env("PROOFKIN_SECRET_STORE", "file")
            .env("PROOFKIN_GH", &self.gh)
            .env("PROOFKIN_TEST_GH_LOCKS", self.home.path().join("gh-locks"))
            .env_remove(proofkin::service::SERVICE_ENV)
            // The checks that run these tests set it.
            .env_remove(proofkin::profile::MODEL_SHELL_VAR)
            .current_dir(self.home.path())
            .kill_on_drop(true);
        command
    }

    pub(crate) async fn tracker(&self, args: &[&str]) -> String {
        let out = self
            .command(&[&["tracker"], args, &["--profile", "boss"]].concat())
            .output()
            .await
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    pub(crate) fn seed_open_runs(&self) {
        use proofkin::tracker::{Slot, TrackerConfig};

        for (slot, repo, number) in [
            (Slot::Main, "acme/app", 10),
            (Slot::Tasks, "acme/tasks", 20),
        ] {
            TrackerConfig {
                repo: repo.into(),
                host: "github.com".into(),
                project: None,
                open_runs: vec![number],
                accepted_reopens: Default::default(),
                hide_plan_details: false,
                new_issues: Default::default(),
            }
            .save(&slot.path(&self.profile))
            .unwrap();
        }
    }

    pub(crate) fn seed_unlinked_run(&self) {
        std::fs::write(
            self.profile.tracker_runs_path(),
            r#"[{"repo":"acme/docs","host":"github.com","open_runs":[30]}]"#,
        )
        .unwrap();
    }

    pub(crate) fn unlinked_run_settled(&self) -> bool {
        let saved = std::fs::read_to_string(self.profile.tracker_runs_path()).unwrap();
        serde_json::from_str::<Value>(&saved).unwrap() == serde_json::json!([])
    }

    pub(crate) fn all_runs_settled(&self) -> bool {
        use proofkin::tracker::{Slot, TrackerConfig};

        [Slot::Main, Slot::Tasks].into_iter().all(|slot| {
            TrackerConfig::load(&slot.path(&self.profile))
                .unwrap()
                .unwrap()
                .open_runs
                .is_empty()
        })
    }

    pub(crate) async fn start_ui(&self, settle_secs: &str) -> (tokio::process::Child, u16, String) {
        let (child, port, token, _) = self
            .start_ui_with(&[("PROOFKIN_TRACKER_SETTLE_SECS", settle_secs)])
            .await;
        (child, port, token)
    }

    /// The agent with its web UI, started with `env`, and all it prints as it prints it.
    pub(crate) async fn start_ui_with(
        &self,
        env: &[(&str, &str)],
    ) -> (tokio::process::Child, u16, String, Arc<Mutex<String>>) {
        self.start_ui_args(&[], env).await
    }

    /// [`Self::start_ui_with`], with more arguments for the agent.
    pub(crate) async fn start_ui_args(
        &self,
        args: &[&str],
        env: &[(&str, &str)],
    ) -> (tokio::process::Child, u16, String, Arc<Mutex<String>>) {
        use std::process::Stdio;

        let mut child = self
            .command(
                &[
                    &[
                        "--name",
                        "boss",
                        "--network",
                        "local",
                        "--listen",
                        "127.0.0.1:0",
                        "--ui",
                        "--no-open",
                    ],
                    args,
                ]
                .concat(),
            )
            .envs(env.iter().copied())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let printed = Arc::new(Mutex::new(web_ui_ready(&mut lines).await));
        let link = std::fs::read_to_string(self.profile.ui_link_path()).unwrap();
        let (port, token) = link
            .strip_prefix("http://127.0.0.1:")
            .unwrap()
            .split_once("/#t=")
            .unwrap();
        let errors = BufReader::new(child.stderr.take().unwrap()).lines();
        let out = printed.clone();
        tokio::spawn(async move {
            while let Ok(Some(line)) = lines.next_line().await {
                out.lock().unwrap().push_str(&format!("{line}\n"));
            }
        });
        let out = printed.clone();
        tokio::spawn(async move {
            let mut errors = errors;
            while let Ok(Some(line)) = errors.next_line().await {
                out.lock().unwrap().push_str(&format!("{line}\n"));
            }
        });
        (child, port.parse().unwrap(), token.to_owned(), printed)
    }
}

pub(crate) async fn web_ui_ready(
    lines: &mut Lines<BufReader<tokio::process::ChildStdout>>,
) -> String {
    tokio::time::timeout(wait(), async {
        let mut startup = String::new();
        while let Some(line) = lines.next_line().await.unwrap() {
            startup.push_str(&line);
            startup.push(' ');
            if line == "Press Ctrl+C to stop the agent." {
                return startup;
            }
        }
        panic!("the agent exited before the web UI started");
    })
    .await
    .expect("the web UI started")
}

/// A fake GitHub: its OAuth device flow and its API's `/user`. Each code signs in as the
/// account `next_login` named when it was asked for. Its first poll is pending, its second
/// slows the polls down to 2 seconds, and its third gets a token.
#[derive(Default)]
pub(crate) struct FakeGithub {
    next_login: Mutex<String>,
    pub(crate) client_ids: Mutex<Vec<String>>,
    /// By device code: the login it signs in as, and when each poll came.
    pub(crate) codes: Mutex<std::collections::HashMap<String, (String, Vec<std::time::Instant>)>>,
    /// The tokens it gave, and the login of each.
    pub(crate) tokens: Mutex<Vec<(String, String)>>,
    /// The `Authorization` of each request for `/user`.
    pub(crate) user_auth: Mutex<Vec<String>>,
}

impl FakeGithub {
    pub(crate) async fn start() -> (Arc<Self>, String) {
        use axum::routing::{get, post};

        let fake = Arc::new(Self::default());
        let app = axum::Router::new()
            .route("/login/device/code", post(Self::device_code))
            .route("/login/oauth/access_token", post(Self::access_token))
            .route("/user", get(Self::user))
            .with_state(fake.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (fake, url)
    }

    fn form(body: &str) -> std::collections::HashMap<String, String> {
        body.split('&')
            .filter_map(|pair| pair.split_once('='))
            .map(|(name, value)| (name.to_owned(), value.replace("%3A", ":")))
            .collect()
    }

    async fn device_code(
        axum::extract::State(fake): axum::extract::State<Arc<Self>>,
        body: String,
    ) -> axum::Json<Value> {
        let form = Self::form(&body);
        fake.client_ids
            .lock()
            .unwrap()
            .push(form["client_id"].clone());
        let mut codes = fake.codes.lock().unwrap();
        let n = codes.len() + 1;
        let login = fake.next_login.lock().unwrap().clone();
        codes.insert(format!("device-{n}"), (login, Vec::new()));
        axum::Json(json!({
            "device_code": format!("device-{n}"),
            "user_code": format!("ABCD-000{n}"),
            "verification_uri": "https://github.com/login/device",
            "expires_in": 900,
            "interval": 1,
        }))
    }

    async fn access_token(
        axum::extract::State(fake): axum::extract::State<Arc<Self>>,
        body: String,
    ) -> axum::Json<Value> {
        let form = Self::form(&body);
        assert_eq!(
            form["grant_type"],
            "urn:ietf:params:oauth:grant-type:device_code"
        );
        let mut codes = fake.codes.lock().unwrap();
        let Some((login, polls)) = codes.get_mut(&form["device_code"]) else {
            return axum::Json(json!({ "error": "incorrect_device_code" }));
        };
        polls.push(std::time::Instant::now());
        axum::Json(match polls.len() {
            1 => json!({ "error": "authorization_pending" }),
            2 => json!({ "error": "slow_down", "interval": 2 }),
            _ => {
                let mut tokens = fake.tokens.lock().unwrap();
                let token = format!("gho_FakeToken{}Never2Keep", tokens.len() + 1);
                tokens.push((token.clone(), login.clone()));
                json!({ "access_token": token, "token_type": "bearer", "scope": "" })
            }
        })
    }

    async fn user(
        axum::extract::State(fake): axum::extract::State<Arc<Self>>,
        headers: axum::http::HeaderMap,
    ) -> (axum::http::StatusCode, axum::Json<Value>) {
        let auth = headers
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        fake.user_auth.lock().unwrap().push(auth.clone());
        let tokens = fake.tokens.lock().unwrap();
        match tokens
            .iter()
            .find(|(token, _)| auth == format!("Bearer {token}"))
        {
            Some((_, login)) => (
                axum::http::StatusCode::OK,
                axum::Json(json!({ "login": login, "id": 1 })),
            ),
            None => (
                axum::http::StatusCode::UNAUTHORIZED,
                axum::Json(json!({ "message": "Bad credentials" })),
            ),
        }
    }
}

/// A GitHub sign-in at `host` as `login`, which a tab at another host can't follow: how it
/// started, and how it ended.
pub(crate) async fn sign_in_with_github(
    port: u16,
    host: &str,
    github: &FakeGithub,
    login: &str,
) -> (Value, Response) {
    login.clone_into(&mut github.next_login.lock().unwrap());
    let started = request(port, "POST", "/api/sign-in/github", host, None, None).await;
    assert_eq!(started.status, 200, "{}", started.body);
    let started = started.json();
    let path = format!("/api/sign-in/github/{}", started["flow"].as_str().unwrap());
    let local = format!("127.0.0.1:{port}");
    let elsewhere = request(port, "GET", &path, &local, None, None).await;
    assert_eq!(elsewhere.status, 404, "{}", elsewhere.body);
    let ended = tokio::time::timeout(wait(), async {
        loop {
            let res = request(port, "GET", &path, host, None, None).await;
            if res.status != 200 || res.json()["state"] != "waiting" {
                return res;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await
    .expect("the sign-in ended");
    (started, ended)
}

/// `GET path` with `auth` once `done` says its answer is the one `what` names.
pub(crate) async fn answer_until(
    port: u16,
    auth: &str,
    path: &str,
    what: &str,
    done: impl Fn(&Value) -> bool,
) -> Value {
    let deadline = std::time::Instant::now() + wait();
    loop {
        let answer = call_ui(port, Some(auth), "GET", path, Value::Null).await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        let answer = answer.json();
        if done(&answer) {
            return answer;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "waiting for {what}: {answer:#}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// `GET path` with `auth`, which answers within [`FAST_ANSWER`].
pub(crate) async fn fast_answer(port: u16, auth: &str, path: &str) -> Value {
    let asked = std::time::Instant::now();
    let answer = call_ui(port, Some(auth), "GET", path, Value::Null).await;
    let took = asked.elapsed();
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert!(took < FAST_ANSWER, "{path} took {took:?}");
    answer.json()
}

impl TrackerFixture {
    /// Makes each call of the fake GitHub CLI take `ms` before it answers.
    pub(crate) fn slow_gh(&self, ms: u64) {
        std::fs::write(self.home.path().join("slow-gh"), ms.to_string()).unwrap();
    }

    /// How many calls of the fake GitHub CLI had exactly `args`.
    pub(crate) fn gh_calls(&self, args: &str) -> usize {
        std::fs::read_to_string(self.home.path().join("calls.log"))
            .unwrap_or_default()
            .lines()
            .filter(|line| *line == args)
            .count()
    }
}

/// Runs one section of the Needs you strip's cases (tests/needs_you.test.cjs, #2619) in node,
/// on ui/index.html's strip, approvals and Inbox panels, with app.js's functions, ui/layout.js
/// and ui/inbox.js.
pub(crate) fn needs_you_cases(section: &str) {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/needs_you.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the Needs you strip's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Runs one section of the cases for the places that draw the plan view
/// (tests/plan_view_places.test.cjs, #1399) in node: each place's own code (app.js's parts,
/// loaded through tests/app-loader.cjs, and ui/plan-builder.js) with the plan view's scripts, on
/// the small fake page of tests/fake-page.cjs, in the parts of ui/index.html they draw in.
pub(crate) fn plan_view_places_cases(section: &str) {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_view_places.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the plan view's places' tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Runs one part of the Settings page's cases (tests/settings.test.cjs) in node, on
/// ui/index.html, ui/settings.js and the parts of ui/app.js and the other scripts it shows.
pub(crate) fn settings_cases(part: &str) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("settings.test.cjs"))
        .arg(part)
        .output()
        .expect("node must be installed to run the Settings page tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

pub(crate) fn early_events_case(case: &str) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("early_events.test.cjs"))
        .arg(root.join("ui").join("app.js"))
        .arg(case)
        .output()
        .expect("node must be installed to run the web UI early event tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

pub(crate) async fn plan_draft_ui(
    home: &std::path::Path,
    planner: Arc<dyn Executor>,
) -> (Profile, Agent, u16, String) {
    let dir = home.join("owner");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("profile.json"),
        r#"{
            "copilot": {"source": "token", "host": "github.com"},
            "models": {"copilot": {
                "allowed": ["claude-opus-5.5", "planner-1"],
                "effort": "medium", "efforts": ["low", "medium"]
            }}
        }"#,
    )
    .unwrap();
    let profile = Profile::open_in(home, "owner").unwrap();
    let mut config = AgentConfig::new("owner", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.models = profile.models();
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile: profile.clone(),
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        workspace: home.to_path_buf(),
        providers: Vec::new(),
        accounts: Vec::new(),
        workers: None,
    };
    let server = ui::start(
        agent.clone(),
        events,
        info,
        Some(planner),
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    (profile, agent, port.parse().unwrap(), token.into())
}

/// A Work IQ that answers every search with `results` (the `structuredContent` of `retrieve`).
#[derive(Debug)]
pub(crate) struct SearchResults(Vec<Value>);

#[async_trait]
impl proofkin::workiq::context::WorkContext for SearchResults {
    async fn retrieve(
        &self,
        _context: &proofkin::workiq::audit::CallContext,
        _query: &str,
        _strategy: &str,
        _capabilities: &[&str],
    ) -> anyhow::Result<proofkin::workiq::ToolResult> {
        Ok(proofkin::workiq::ToolResult {
            content: Vec::new(),
            structured_content: Some(serde_json::json!({
                "application/vnd.ms-workiq.retrieval": {
                    "results": self.0,
                    "stoppedReason": "completed",
                }
            })),
            is_error: false,
            ids: proofkin::workiq::RequestIds::default(),
        })
    }
}

/// A UI whose Work IQ answers with `results`: its profile, agent, port and token.
pub(crate) async fn ui_with_work_results(
    home: &std::path::Path,
    results: Vec<Value>,
) -> (Profile, Agent, u16, String) {
    ui_with_work(home, Arc::new(SearchResults(results))).await
}

/// A UI whose Work IQ is `work`: its profile, agent, port and token.
pub(crate) async fn ui_with_work(
    home: &std::path::Path,
    work: Arc<dyn proofkin::workiq::context::WorkContext>,
) -> (Profile, Agent, u16, String) {
    let profile = Profile::open_in(home, "owner").unwrap();
    let mut config = AgentConfig::new("owner", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile: profile.clone(),
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        workspace: home.to_path_buf(),
        providers: Vec::new(),
        accounts: Vec::new(),
        workers: None,
    };
    let server = ui::start_with_work(
        agent.clone(),
        events,
        info,
        None,
        "127.0.0.1:0".parse().unwrap(),
        Some(work),
    )
    .await
    .unwrap();
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    (profile, agent, port.parse().unwrap(), token.to_owned())
}

/// The fake Work IQ CLI (`workiq mcp` over stdio) of tests/workiq_cli.rs.
const FAKE_WORKIQ_CLI: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/workiq_cli_mcp.py"
);

/// A Work IQ CLI at a path of its own (not on the PATH), started as the real one is:
/// `workiq.cmd` on Windows, `workiq` elsewhere, in one of the fake's modes (`ok` offers
/// retrieve, send_mail and inspect; `full` retrieve, ask and list_agents). It logs what it
/// was asked in `state`.
pub(crate) fn fake_workiq_cli_at(
    dir: &std::path::Path,
    state: &std::path::Path,
    mode: &str,
) -> std::path::PathBuf {
    let (script, state) = (FAKE_WORKIQ_CLI, state.display());
    if cfg!(windows) {
        let path = dir.join("workiq.cmd");
        let text = format!("@python \"{script}\" \"{state}\" {mode} %*\r\n");
        std::fs::write(&path, text).unwrap();
        path
    } else {
        let path = dir.join("workiq");
        let text = format!("#!/bin/sh\nexec python3 '{script}' '{state}' {mode} \"$@\"\n");
        std::fs::write(&path, text).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }
}

/// Asks the web UI at `port`, with its access `token` unless it is `None`, sending `body`
/// unless it is null.
pub(crate) async fn call_ui(
    port: u16,
    token: Option<&str>,
    method: &str,
    path: &str,
    body: Value,
) -> Response {
    let host = format!("127.0.0.1:{port}");
    let body = (!body.is_null()).then(|| body.to_string());
    request(port, method, path, &host, token, body.as_deref()).await
}

pub(crate) fn sign_in_to_fake_workiq(profile: &mut Profile, cli: std::path::PathBuf) {
    use proofkin::profile::{WorkIqAccount, WorkIqConnection};

    profile.config.workiq = Some(WorkIqAccount {
        connection: WorkIqConnection::Cli {
            account: Some("ada@contoso.example".into()),
            program: Some(cli),
        },
        upn: "ada@contoso.example".into(),
        display_name: "Ada Example".into(),
        tenant_id: "contoso".into(),
        added: 0,
    });
    profile.save().unwrap();
}

pub(crate) async fn task_detail(port: u16, token: &str, id: &Value) -> Value {
    let path = format!("/api/tasks/{id}");
    let reply = call_ui(port, Some(token), "GET", &path, Value::Null).await;
    assert_eq!(reply.status, 200, "{path}: {}", reply.body);
    let task = reply.json();
    assert_eq!(task["id"], *id);
    task
}

/// Task `id`'s details once `settled` holds for it.
pub(crate) async fn task_when(
    port: u16,
    token: &str,
    id: &Value,
    settled: impl Fn(&Value) -> bool,
) -> Value {
    tokio::time::timeout(wait(), async {
        loop {
            let task = task_detail(port, token, id).await;
            if settled(&task) {
                return task;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("task {id} never got there"))
}

pub(crate) fn ended(task: &Value) -> bool {
    task["status"] != "running"
}

/// [`ui_of`]'s web UI, as a page to call.
pub(crate) async fn page_of(home: &std::path::Path, name: &str) -> ChatPage {
    let (agent, port, token) = ui_of(home, name).await;
    ChatPage {
        agent,
        port,
        host: format!("127.0.0.1:{port}"),
        token,
    }
}

/// The next event on the page's stream `events` that `wanted` picks.
pub(crate) async fn event_where(
    events: &mut Lines<BufReader<TcpStream>>,
    wanted: impl Fn(&Value) -> bool,
) -> Value {
    loop {
        let event = next_chat_event(events, false).await;
        if wanted(&event) {
            return event;
        }
    }
}

/// The stand-in's model in the web UI's tests: topic routing picks the topic payments-release,
/// the answer comes from its knowledge, with a source and the excerpt it cites, and the
/// grounding check finds it grounded. It drafts the owner's answer to a queued question from
/// the first three items of its material, unless the owner's note asks to break the draft
/// (then its answer isn't JSON), and rewrites one as "Yes, by Friday.". With `writes`, it also
/// writes each reply, greeting the asker by the first name it is given and putting the day in
/// bold, and the reply check passes it; without, the writing step gets no reply it can use,
/// and the template replies go. It keeps the prompts it gets. Copilot offers two models,
/// standin-big and standin-small.
#[derive(Default)]
pub(crate) struct StandinModel {
    pub(crate) prompts: Mutex<Vec<String>>,
    pub(crate) images: Mutex<Vec<Vec<proofkin::images::NewImage>>>,
    pub(crate) writes: bool,
}

#[async_trait]
impl Executor for StandinModel {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn list_models(&self, provider: Provider) -> anyhow::Result<Vec<Offered>> {
        let model = |id: &str| Offered {
            id: id.into(),
            name: id.into(),
            vision: Some(id == "standin-big"),
            ..Default::default()
        };
        Ok(match provider {
            Provider::Copilot => vec![model("standin-big"), model("standin-small")],
            Provider::Claude | Provider::Codex => Vec::new(),
        })
    }

    async fn execute(&self, task: &LlmTask, _ctx: &TaskContext) -> anyhow::Result<Ran> {
        self.prompts.lock().unwrap().push(task.prompt.clone());
        self.images.lock().unwrap().push(task.images.clone());
        if self.writes && task.prompt.contains("You write the reply") {
            let fact = |name: &str| {
                task.prompt
                    .lines()
                    .find_map(|line| line.strip_prefix(name))
                    .unwrap_or_default()
            };
            let first = task
                .prompt
                .split_once("greet the asker by their first name, ")
                .and_then(|(_, rest)| rest.split_once(','))
                .map_or("there", |(first, _)| first);
            let said = match fact("The answer: ") {
                "" => fact("What to say about the question: "),
                answer => answer,
            };
            let written = json!({
                "greeting": format!("Hi {first},"),
                "body": format!("<p>{}</p>", said.replace("Friday", "<b>Friday</b>")),
                "closing": fact("The closing line: "),
            });
            return Ok(Ran::new(
                format!("```json\n{written}\n```"),
                task.model.clone(),
            ));
        }
        let output = if task.prompt.contains("You route a question") {
            "```json\n{\"topic\": \"payments-release\"}\n```"
        } else if task.prompt.contains("You draft the answer") {
            // A note asking to break the draft gets no JSON: the draft fails.
            if task.prompt.contains("break the draft") {
                "I can't draft that."
            } else {
                "```json\n{\"answer\": \"Yes, I'll review it by Friday.\", \"sources\": [1, 2, \
                 3]}\n```"
            }
        } else if task.prompt.contains("You rewrite the answer") {
            "```json\n{\"answer\": \"Yes, by Friday.\"}\n```"
        } else if task.prompt.contains("You check an answer") {
            "```json\n{\"claims\": [{\"claim\": \"it ships on Friday\", \"in_excerpts\": true, \
             \"on_subject\": true}]}\n```"
        } else if task.prompt.contains("You check a reply") {
            "```json\n{\"claims\": [{\"claim\": \"it ships on Friday\", \"in_facts\": true, \
             \"on_subject\": true}], \"left_out\": [], \"as_owner\": false, \"why\": \"It says \
             only what the facts do.\"}\n```"
        } else {
            "```json\n{\"answer\": \"The payments release ships on Friday.\", \"sources\": \
             [{\"title\": \"Payments release plan\", \"section\": \"Dates\", \"excerpt\": \
             \"The payments release ships on Friday.\"}], \"covered\": true}\n```"
        };
        Ok(Ran::new(output.to_owned(), task.model.clone()))
    }
}

/// Starts the web UI of alice, signed in to Copilot and to Work IQ as Alice Smith
/// (alice@contoso.com, of contoso.com), running the stand-in's model with `model`. She has
/// what topics answer from: the knowledge base topics payments-release and onboarding, the
/// skill release-notes, and the shared folder app, whose MCP servers are team-wiki (with all
/// of its tools), tickets (with only get_ticket and search_tickets) and workiq. Her profile,
/// agent, port and access token.
pub(crate) async fn standin_ui(
    home: &std::path::Path,
    model: Arc<StandinModel>,
) -> (Profile, Agent, u16, String) {
    use proofkin::mcp::McpServer;

    let dir = home.join("alice");
    std::fs::create_dir_all(&dir).unwrap();
    let config = json!({
        "copilot": {"source": "token", "host": "github.com"},
        "workiq": {
            "connection": {
                "kind": "hosted", "tenant": "contoso.onmicrosoft.com", "client_id": "app"
            },
            "upn": "alice@contoso.com",
            "display_name": "Alice Smith",
            "tenant_id": "tenant",
            "added": 0
        }
    });
    std::fs::write(dir.join("profile.json"), config.to_string()).unwrap();
    let profile = Profile::open_in(home, "alice").unwrap();
    let kb = profile.knowledge();
    let release = "The payments release ships on Friday.";
    kb.write("payments-release", release, "").unwrap();
    kb.write("onboarding", "How new people join the team.", "")
        .unwrap();
    let notes = "---\ndescription: Write release notes\n---\nKeep them short.\n";
    profile.skills().add("release-notes", notes).unwrap();
    let folder = home.join("app");
    std::fs::create_dir_all(&folder).unwrap();
    profile
        .update_shares(|shares| {
            shares.add("app", &folder, Access::ReadOnly)?;
            let wiki = McpServer::remote("https://wiki.contoso.com/mcp", false);
            shares.add_mcp("app", "team-wiki", wiki)?;
            let mut tickets = McpServer::local("tickets-mcp", Vec::new());
            tickets.tools = vec!["get_ticket".into(), "search_tickets".into()];
            shares.add_mcp("app", "tickets", tickets)?;
            shares.add_mcp("app", "workiq", McpServer::workiq(Vec::new()))
        })
        .unwrap();
    let mut config = AgentConfig::new("alice", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile: profile.clone(),
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        workspace: home.to_path_buf(),
        providers: vec![Provider::Copilot],
        accounts: Vec::new(),
        workers: None,
    };
    let server = ui::start(
        agent.clone(),
        events,
        info,
        Some(model),
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    (profile, agent, port.parse().unwrap(), token.into())
}

/// Asks alice's web UI at `port` with its access `token`, which must answer `status`: what it
/// answers.
pub(crate) async fn standin_call(
    port: u16,
    token: &str,
    method: &str,
    path: &str,
    body: Value,
    status: u16,
) -> Value {
    let response = call_ui(port, Some(token), method, path, body).await;
    assert_eq!(
        response.status, status,
        "{method} {path}: {}",
        response.body
    );
    response.json()
}

/// A page of agent "boss" and a worker sharing `folder` as "app" with `checks`, connected to
/// it (#1038).
pub(crate) async fn check_run_page(
    home: &std::path::Path,
    folder: &std::path::Path,
    checks: std::collections::BTreeMap<String, String>,
) -> (
    ChatPage,
    Agent,
    tokio::sync::mpsc::UnboundedReceiver<proofkin::Event>,
) {
    let profile = Profile::open_in(home, "boss").unwrap();
    let mut config = AgentConfig::new("worker", SecretKey::generate());
    config.serve_checks = true;
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.trust.allow(signoff_peer_with(
        "boss",
        profile.identity().unwrap().public(),
        Access::Full,
    ));
    config
        .shares
        .add_with("app", folder, Access::Full, checks, false)
        .unwrap();
    let (worker, worker_events) = Agent::bind(config).await.unwrap();

    let mut config = AgentConfig::new("boss", profile.identity().unwrap());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config
        .trust
        .allow(signoff_peer_with("worker", worker.id(), Access::Full));
    let (agent, events) = Agent::bind(config).await.unwrap();
    let server = ui::start(
        agent.clone(),
        events,
        UiInfo {
            profile,
            network: Network::Local,
            serving: false,
            access: Access::Full,
            workspace: home.to_path_buf(),
            providers: Vec::new(),
            accounts: Vec::new(),
            workers: None,
        },
        None,
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let (address, token) = server.url.split_once("/#t=").unwrap();
    let port = address.rsplit_once(':').unwrap().1.parse().unwrap();
    let page = ChatPage {
        agent,
        port,
        host: format!("127.0.0.1:{port}"),
        token: token.to_owned(),
    };
    page.agent.connect(worker.addr()).await.unwrap();
    wait_until("the worker's folder is seen", || {
        page.agent.peers().iter().any(|peer| {
            peer.id == worker.id() && peer.shares.iter().any(|share| share.name == "app")
        })
    })
    .await;
    (page, worker, worker_events)
}

/// How long a request the page sends may take while a slow endpoint's refresh runs (#3180).
pub(crate) const FAST_ANSWER: Duration = Duration::from_millis(100);

/// Held by each test that times answers against [`FAST_ANSWER`] for all its run, so one such
/// test's heavy work (1,000 runs saved, 50 requests at once, slow fake CLIs) doesn't slow
/// another's timed answers on a busy test machine (#3180).
pub(crate) static TIMED: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
