//! Web UI server: access token, Host check, security headers and the task API.

mod common;
#[path = "common/factory.rs"]
mod factory_fixture;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use common::wait;
use iroh::{Endpoint, endpoint::presets};
use proofkin::audit::{AuditEntry, AuditLog};
use proofkin::invite::{self, Invite};
use proofkin::models::Offered;
use proofkin::repo_access::{Own, Permissions, RepoAccess, RepoPermission};
use proofkin::shares::ShareStore;
use proofkin::trust::GithubAccount;
use proofkin::ui::{self, UiInfo};
use proofkin::{
    Access, Agent, AgentConfig, Executor, LlmTask, Network, Profile, Provider, Ran, SecretKey,
    TaskContext, TrustedPeer,
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::TcpStream;
use tokio::sync::Semaphore;

struct Echo;

#[async_trait]
impl Executor for Echo {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, task: &LlmTask, _ctx: &TaskContext) -> anyhow::Result<Ran> {
        if task.prompt == "hang" {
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

struct Response {
    status: u16,
    headers: String,
    body: String,
}

impl Response {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).expect("JSON body")
    }
}

async fn request(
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
async fn request_with(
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

struct ChatPage {
    agent: Agent,
    port: u16,
    host: String,
    token: String,
}

impl ChatPage {
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> Response {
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

    fn id(&self) -> String {
        self.agent.id().to_string()
    }

    async fn private(&self, text: &str, recipients: Vec<String>) -> Response {
        self.call(
            "POST",
            "/api/private-chat",
            Some(json!({ "text": text, "recipients": recipients })),
        )
        .await
    }

    async fn history(&self) -> Value {
        let response = self.call("GET", "/api/private-chat", None).await;
        assert_eq!(response.status, 200, "{}", response.body);
        assert!(response.headers.contains("cache-control: no-store"));
        response.json()
    }

    async fn events(&self, path: &str) -> Lines<BufReader<TcpStream>> {
        ui_events(self.port, path, &self.token).await
    }
}

async fn ui_events(port: u16, path: &str, token: &str) -> Lines<BufReader<TcpStream>> {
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

async fn next_chat_event(events: &mut Lines<BufReader<TcpStream>>, public: bool) -> Value {
    tokio::time::timeout(wait(), async {
        loop {
            let line = events.next_line().await.unwrap().expect("stream closed");
            // SSE data is a JSON line; HTTP chunk lengths and keepalives are not.
            if let Some(data) = line.strip_prefix("data: ") {
                let event: Value = serde_json::from_str(data).unwrap();
                if event["type"] == "keepalive" {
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

async fn chat_pages<const COUNT: usize>(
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

async fn connect_chat(left: &ChatPage, right: &ChatPage) {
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

#[tokio::test]
async fn peers_api_shows_which_peers_share_a_machine_and_its_load() {
    let home = tempfile::tempdir().unwrap();
    let [boss, alice, bob] = chat_pages(home.path(), ["boss", "alice", "bob"], None).await;
    connect_chat(&boss, &alice).await;
    connect_chat(&boss, &bob).await;
    wait_until("the peers announce their machine", || {
        let peers = boss.agent.peers();
        peers.len() == 2 && peers.iter().all(|p| p.machine.is_some())
    })
    .await;
    let response = boss.call("GET", "/api/state", None).await;
    assert_eq!(response.status, 200);
    let state = response.json();
    let peers = state["peers"].as_array().unwrap();
    assert_eq!(peers[0]["name"], "alice");
    assert_eq!(peers[1]["name"], "bob");
    let machine = &peers[0]["machine"];
    // Each agent reports its own worktrees, so only the machine's id is the same.
    assert_eq!(machine["id"], peers[1]["machine"]["id"]);
    assert!(machine["id"].as_str().is_some_and(|id| id.len() == 36));
    assert_eq!(machine["tasks_running"], 0);
    assert_eq!(machine["checks_running"], 0);
    assert_eq!(machine["checks_waiting"], 0);
    assert!(
        machine["resources"]["processors"]
            .as_u64()
            .is_some_and(|count| count > 0),
        "{machine}"
    );
}

const OLD_RELEASE: &str = "0.34.0";
const OLD_CI_WARNING: &str =
    "belton-devbox runs v0.34.0: its pull request step won't fix CI (v0.35.0 does)";

struct ReleasePeer {
    signer: SecretKey,
    _endpoint: Endpoint,
    _connection: iroh::endpoint::Connection,
    writer: iroh::endpoint::SendStream,
    reader: Lines<BufReader<iroh::endpoint::RecvStream>>,
}

impl ReleasePeer {
    async fn connect(boss: &ChatPage, name: &str, version: Option<&str>) -> Self {
        Self::connect_with_upgrade(boss, name, version, SecretKey::generate(), false).await
    }

    async fn connect_with_upgrade(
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

    async fn upgrade_request(&mut self) -> (u64, String) {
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

    async fn disconnect(self, boss: &ChatPage) {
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

    async fn task(&mut self) -> (u64, Box<LlmTask>) {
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
                } = message
                {
                    return (task_id, task);
                }
            }
        })
        .await
        .expect("boss sent the step to this peer")
    }

    async fn send(&mut self, message: proofkin::Message) {
        proofkin::protocol::write_message(&mut self.writer, &message)
            .await
            .unwrap();
    }

    async fn result(&mut self, task_id: u64, evidence: Option<proofkin::evidence::Evidence>) {
        self.send(proofkin::Message::TaskResult {
            task_id,
            ok: true,
            output: "done".into(),
            evidence: evidence.map(Box::new),
            patch: None,
            refused: false,
            stopped: None,
            model: None,
            usage: None,
        })
        .await;
    }
}

async fn release_plan_card(boss: &ChatPage, ready: impl Fn(&Value) -> bool) -> Value {
    tokio::time::timeout(wait(), async {
        loop {
            let state = boss.call("GET", "/api/state", None).await.json();
            if let Some(card) = state["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|card| card["step"] == "ship" && ready(card))
            {
                return card.clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the pull request step's card was updated")
}

async fn run_release_plan(boss: &ChatPage, peer: &mut ReleasePeer, target: &str, note: &str) {
    use proofkin::evidence::{Evidence, EvidenceKind, GitCommit};
    use proofkin::protocol::{Phase, Progress};
    let body = json!({ "text": format!("retro: off
build {target}:app Build it
ship after build pr {target}:app reviewers=none") });
    let checked = boss
        .call("POST", "/api/plans/check", Some(body.clone()))
        .await;
    assert_eq!(checked.status, 200, "{}", checked.body);
    let checked = checked.json();
    assert_eq!(checked["ok"], true, "{checked}");
    assert!(
        checked["problems"]
            .as_array()
            .unwrap()
            .iter()
            .any(|problem| {
                problem["step"] == "ship"
                    && problem["error"] == false
                    && problem["message"]
                        .as_str()
                        .is_some_and(|s| s.contains(note))
            }),
        "{checked}"
    );
    let started = boss.call("POST", "/api/plans", Some(body)).await;
    assert_eq!(started.status, 200, "{}", started.body);
    let (task_id, task) = peer.task().await;
    assert!(task.pull_request.is_none());
    let mut evidence = Evidence::new(
        EvidenceKind::Task,
        "worker",
        peer.signer.public(),
        boss.agent.id(),
        task_id,
    );
    evidence.share = Some("app".into());
    let commit = "abcd".repeat(10);
    evidence.git = Some(GitCommit {
        branch: "signed-work".into(),
        base: "base".into(),
        commit: Some(commit.clone()),
        files: vec!["report.rs".into()],
        patch_sha256: None,
        merged: None,
        left_out: Vec::new(),
    });
    let evidence = evidence.sign("done", &peer.signer);
    peer.result(task_id, Some(evidence)).await;
    let (task_id, task) = peer.task().await;
    let ask = task
        .pull_request
        .expect("the pull request goes to the branch's signer");
    assert_eq!(
        (ask.branch.as_str(), ask.commit.as_str()),
        ("signed-work", commit.as_str())
    );
    let waiting = "waiting for the pull request to be merged";
    peer.send(proofkin::Message::TaskProgress {
        task_id,
        progress: Progress::new(Phase::PullRequest, waiting),
    })
    .await;
    let card = release_plan_card(boss, |task| {
        task["progress"]["text"]
            .as_str()
            .is_some_and(|text| text.starts_with(waiting))
    })
    .await;
    assert!(
        card["progress"]["text"].as_str().unwrap().contains(note),
        "{card}"
    );
    peer.result(task_id, None).await;
    let card = release_plan_card(boss, |task| task["status"] == "done").await;
    assert!(card["note"].as_str().unwrap().contains(note), "{card}");
}

#[tokio::test]
async fn peers_show_announced_versions_and_route_without_a_version_as_current() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (boss, _server) = signoff_page(profile, None).await;
    let _old = ReleasePeer::connect(&boss, "belton-devbox", Some(OLD_RELEASE)).await;
    let mut silent = ReleasePeer::connect(&boss, "silent", None).await;
    let state = boss.call("GET", "/api/state", None).await.json();
    let peers = state["peers"].as_array().unwrap();
    assert_eq!(peers[0]["version"], OLD_RELEASE);
    assert_eq!(peers[0]["older_than_boss"], true);
    assert!(peers[1]["version"].is_null());
    assert_eq!(peers[1]["older_than_boss"], false);
    assert_eq!(peers[1]["upgrade_requests"], false);
    let app = boss.call("GET", "/app.js", None).await.body;
    assert!(app.contains("older than this boss") && app.contains("proofkin --upgrade"));
    run_release_plan(&boss, &mut silent, "#any", OLD_CI_WARNING).await;
    boss.agent.shutdown().await;
}

#[tokio::test]
async fn peers_state_reports_upgrade_version_support_and_advertised_permission() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (boss, server) = signoff_page(profile, None).await;
    let cases = [
        ("legacy", "0.38.0", false, false),
        ("no-consent", "0.39.0", false, true),
        ("opted-in", "0.39.0", true, true),
    ];
    let mut connections = Vec::new();
    for (name, version, can_upgrade, _) in cases {
        connections.push(
            ReleasePeer::connect_with_upgrade(
                &boss,
                name,
                Some(version),
                SecretKey::generate(),
                can_upgrade,
            )
            .await,
        );
    }
    let response = boss.call("GET", "/api/state", None).await;
    assert_eq!(response.status, 200);
    let state = response.json();
    let peers = state["peers"].as_array().unwrap();
    assert_eq!(peers.len(), cases.len());
    for (peer, (name, version, can_upgrade, upgrade_requests)) in peers.iter().zip(cases) {
        assert_eq!(peer["name"], name);
        assert_eq!(peer["version"], version);
        assert_eq!(peer["can_upgrade"], can_upgrade, "{peer}");
        assert_eq!(peer["upgrade_requests"], upgrade_requests, "{peer}");
    }
    boss.agent.shutdown().await;
    server.stopped().await.unwrap();
}

#[tokio::test]
async fn the_allowlist_grants_and_withdraws_upgrade_and_control_while_connected() {
    use proofkin::protocol::ControlStatus;

    let home = tempfile::tempdir().unwrap();
    let boss_profile = Profile::open_in(home.path(), "boss").unwrap();
    let worker_profile = Profile::open_in(home.path(), "worker").unwrap();
    // Like turning control on in the CLI, granting it while explicitly online lets the boss
    // choose again.
    worker_profile.set_paused(false).unwrap();
    let (boss, boss_server) =
        signoff_page_with_config(boss_profile.clone(), None, None, |config| {
            config.version = "0.40.0".into();
            config.upgrade_profile = Some(boss_profile.clone());
        })
        .await;
    let (worker, worker_server) =
        signoff_page_with_config(worker_profile.clone(), None, None, |config| {
            config.name = "worker".into();
            config.version = "0.39.0".into();
            config.upgrade_profile = Some(worker_profile.clone());
            config.pause_profile = Some(worker_profile.clone());
        })
        .await;
    for (page, peer) in [(&worker, &boss), (&boss, &worker)] {
        let ticket = proofkin::Ticket {
            name: peer.agent.name().into(),
            addr: peer.agent.addr(),
        }
        .encode();
        let added = page
            .call("POST", "/api/trust", Some(json!({ "ticket": ticket })))
            .await;
        assert_eq!(added.status, 200, "{}", added.body);
    }
    connect_chat(&boss, &worker).await;

    let path = format!("/api/trust/{}", boss.id());
    let worker_id = worker.id();
    let assert_grants = async |upgrade, control| {
        let saved = worker_profile.trust().unwrap();
        let peer = saved.get(&boss.agent.id()).unwrap();
        assert_eq!((peer.can_upgrade, peer.can_control), (upgrade, control));
        let state = worker.call("GET", "/api/state", None).await.json();
        let entry = &state["trusted"][0];
        assert_eq!(entry["can_upgrade"], upgrade, "{entry}");
        assert_eq!(entry["can_control"], control, "{entry}");
        assert_eq!(entry["connected"], true, "{entry}");
    };
    assert_grants(false, false).await;
    let state = boss.call("GET", "/api/state", None).await.json();
    let card = &state["peers"][0];
    assert_eq!(card["older_than_boss"], true, "{card}");
    assert_eq!(card["upgrade_requests"], true, "{card}");
    assert_eq!(card["can_upgrade"], false, "{card}");
    assert_eq!(card["can_control"], false, "{card}");
    let mut events = boss.events("/api/events").await;
    let change = async |events: &mut Lines<BufReader<TcpStream>>, body, upgrade, control| {
        let changed = worker.call("PUT", &path, Some(body)).await;
        assert_eq!(changed.status, 200, "{}", changed.body);
        assert_grants(upgrade, control).await;
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let event = next_chat_event(events, false).await;
                let card = &event["peers"][0];
                if event["type"] == "peers"
                    && card["id"] == worker_id
                    && card["can_upgrade"] == upgrade
                    && card["can_control"] == control
                {
                    assert_eq!(card["upgrade_to"], "0.40.0", "{card}");
                    break;
                }
            }
        })
        .await
        .expect("the boss's open page learns about the updated permission");
    };
    // Test the card updates with automatic upgrades off, so an upgrade request can't be
    // what refreshed the card. Leaving the other setting out preserves it.
    change(&mut events, json!({ "can_upgrade": true }), true, false).await;
    change(&mut events, json!({ "can_control": true }), true, true).await;
    let control = boss
        .call(
            "POST",
            &format!("/api/peers/{worker_id}/control"),
            Some(json!({ "state": "paused" })),
        )
        .await;
    assert_eq!(control.status, 200, "{}", control.body);
    assert_eq!(
        serde_json::from_value::<ControlStatus>(control.json()).unwrap(),
        ControlStatus::Applied
    );
    assert!(worker.agent.paused());
    change(&mut events, json!({ "can_upgrade": false }), false, true).await;
    change(&mut events, json!({ "can_control": false }), false, false).await;

    boss_profile.set_upgrade_peers(true).unwrap();
    change(&mut events, json!({ "can_upgrade": true }), true, false).await;
    tokio::time::timeout(Duration::from_secs(8), async {
        while !boss
            .agent
            .upgrade_activity()
            .iter()
            .any(|note| note.text == "Asked worker to upgrade to v0.40.0")
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the boss asks to upgrade right after permission is granted");

    // The CLI changes the on-disk grant without changing the agent's live allowlist.
    worker_profile
        .update_trust(|trust| {
            trust.peers[0].can_upgrade = false;
            trust.peers[0].can_control = true;
            Ok(())
        })
        .unwrap();
    assert_grants(false, true).await;

    drop(events);
    boss.agent.shutdown().await;
    worker.agent.shutdown().await;
    boss_server.stopped().await.unwrap();
    worker_server.stopped().await.unwrap();
}

#[tokio::test]
async fn a_service_agent_reports_to_controllers_and_exits_75_for_a_local_upgrade() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("profiles");
    let profile = Profile::open_in(&root, "worker").unwrap();
    let (boss, server) = signoff_page(Profile::open_in(&root, "boss").unwrap(), None).await;
    let mut grant = signoff_peer("boss", boss.agent.id());
    grant.can_control = true;
    profile
        .update_trust(|trust| {
            trust.allow(grant);
            Ok(())
        })
        .unwrap();
    boss.agent
        .allow(signoff_peer("worker", profile.identity().unwrap().public()));
    let ticket = proofkin::Ticket {
        name: "boss".into(),
        addr: boss.agent.addr(),
    }
    .encode();
    std::fs::write(
        profile.dir.join("service.json"),
        serde_json::to_vec(&json!({"args": [], "working_dir": home.path()})).unwrap(),
    )
    .unwrap();

    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_proofkin"));
    tokio::process::Command::env(&mut cmd, "PROOFKIN_HOME", home.path());
    tokio::process::Command::env(&mut cmd, "PROOFKIN_SECRET_STORE", "file");
    tokio::process::Command::env(&mut cmd, "PROOFKIN_SERVICE", "1");
    let mut child = cmd
        .args([
            "--profile",
            "worker",
            "--network",
            "local",
            "--listen",
            "127.0.0.1:0",
            "--ui",
            "--ui-port",
            "0",
            "--peer",
        ])
        .arg(ticket)
        .kill_on_drop(true)
        .spawn()
        .unwrap();

    let await_peer = async |standby: bool| {
        tokio::time::timeout(wait(), async {
            loop {
                let state = boss.call("GET", "/api/state", None).await.json();
                let peer = &state["peers"][0];
                if peer["availability"]["service"] == true
                    && peer["availability"]["standby"] == standby
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("controller hears the service agent's state");
    };
    await_peer(false).await;
    boss.agent
        .request_peer_control("worker", proofkin::protocol::ControlState::Offline, true)
        .await
        .unwrap();
    await_peer(true).await;
    assert!(
        child.try_wait().unwrap().is_none(),
        "Offline leaves the process running"
    );
    boss.agent
        .request_peer_control("worker", proofkin::protocol::ControlState::Online, false)
        .await
        .unwrap();
    await_peer(false).await;

    let link = tokio::time::timeout(wait(), async {
        loop {
            if let Some(link) = ui::running_link(&profile).await.unwrap() {
                break link;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    let (address, token) = link.split_once("/#t=").unwrap();
    let host = address.rsplit('/').next().unwrap();
    let port = host.rsplit_once(':').unwrap().1.parse().unwrap();
    let own = request(port, "GET", "/api/state", host, Some(token), None)
        .await
        .json();
    assert_eq!(own["me"]["service"], true);

    // This is the version request that --upgrade writes after replacing the executable.
    proofkin::store::write_atomic(&profile.dir.join("service-restart"), b"999.0.0").unwrap();
    assert_eq!(
        tokio::time::timeout(wait(), child.wait())
            .await
            .unwrap()
            .unwrap()
            .code(),
        Some(75)
    );
    assert!(!profile.dir.join("service-restart").exists());
    boss.agent.shutdown().await;
    server.stopped().await.unwrap();
}

#[tokio::test]
async fn manual_upgrade_requests_refuse_unsupported_or_disallowed_peers_without_sending() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (boss, server) = signoff_page_with_config(profile, None, None, |config| {
        config.version = "0.40.0".into();
        config.name = "release-boss".into();
    })
    .await;
    let mut peers = Vec::new();
    for (name, release, can_upgrade, reason) in [
        (
            "legacy",
            "0.38.0",
            true,
            "Run `proofkin --upgrade` on this peer, then restart its agent.",
        ),
        (
            "no-consent",
            "0.39.0",
            false,
            "To let this boss upgrade it, run `proofkin peers upgrades release-boss on` on it.",
        ),
    ] {
        let peer = ReleasePeer::connect_with_upgrade(
            &boss,
            name,
            Some(release),
            SecretKey::generate(),
            can_upgrade,
        )
        .await;
        let reply = boss
            .call(
                "POST",
                "/api/peers/upgrade",
                Some(json!({"peer": peer.signer.public().to_string()})),
            )
            .await;
        assert_eq!(reply.status, 400, "{}", reply.body);
        assert_eq!(reply.json(), json!({"error": reason}));
        peers.push(peer);
    }
    // Chat goes through the same writer, so anything sent by a request would precede it.
    assert_eq!(boss.agent.broadcast("after the refusals"), peers.len());
    for peer in &mut peers {
        tokio::time::timeout(wait(), async {
            loop {
                let line = peer.reader.next_line().await.unwrap().unwrap();
                match serde_json::from_str::<proofkin::Message>(&line).unwrap() {
                    proofkin::Message::UpgradeRequest {
                        request_id,
                        version,
                    } => {
                        panic!("sent upgrade request {request_id} for {version}")
                    }
                    proofkin::Message::Chat { text, from: _ } if text == "after the refusals" => {
                        break;
                    }
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
    }
    assert!(boss.agent.upgrade_activity().is_empty());
    boss.agent.shutdown().await;
    server.stopped().await.unwrap();
}

#[tokio::test]
async fn an_unanswered_upgrade_request_warns_once_in_the_feed_after_ten_seconds() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (boss, server) = signoff_page_with_config(profile, None, None, |config| {
        config.version = "0.40.0".into();
    })
    .await;
    let mut answering = ReleasePeer::connect_with_upgrade(
        &boss,
        "answering",
        Some("0.39.0"),
        SecretKey::generate(),
        true,
    )
    .await;
    let _silent = ReleasePeer::connect_with_upgrade(
        &boss,
        "silent",
        Some("0.39.0"),
        SecretKey::generate(),
        true,
    )
    .await;
    let reply = boss
        .call(
            "POST",
            "/api/peers/upgrade",
            Some(json!({"peer": "answering"})),
        )
        .await;
    assert_eq!(reply.status, 204, "{}", reply.body);
    let (request_id, version) = tokio::time::timeout(wait(), answering.upgrade_request())
        .await
        .unwrap();
    assert_eq!(version, boss.agent.version());
    answering
        .send(proofkin::Message::UpgradeStatus {
            request_id,
            status: proofkin::protocol::UpgradeStatus::Waiting {
                instead_of: None,
                now: false,
            },
        })
        .await;
    wait_until("answering accepted the request", || {
        boss.agent.peer_upgrade_status(answering.signer.public()) == Some("waiting")
    })
    .await;

    let warning = "silent didn't answer the upgrade request: run `proofkin --upgrade` on it";
    tokio::time::pause();
    boss.agent.request_peer_upgrade("silent").unwrap();
    tokio::time::sleep(Duration::from_millis(9900)).await;
    assert!(!boss.agent.upgrade_activity().iter().any(|note| note.warn));
    tokio::time::timeout(Duration::from_millis(200), async {
        while !boss
            .agent
            .upgrade_activity()
            .iter()
            .any(|note| note.text == warning)
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the unanswered request expires at 10 seconds");
    tokio::time::sleep(Duration::from_secs(11)).await;
    tokio::time::resume();

    let state = boss.call("GET", "/api/state", None).await.json();
    let warnings: Vec<_> = state["feed"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| {
            item["text"]
                .as_str()
                .is_some_and(|text| text.contains("didn't answer the upgrade request"))
        })
        .collect();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(warnings[0]["text"], warning);
    assert_eq!(warnings[0]["level"], "warn");
    boss.agent.shutdown().await;
    server.stopped().await.unwrap();
}

#[tokio::test]
async fn plans_idle_release_setting_is_opt_in_and_source_builds_explain_why_they_cannot_update() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (page, server) = signoff_page_with_config(profile.clone(), None, None, |config| {
        config.upgrade_profile = Some(profile.clone());
    })
    .await;
    let html = page.call("GET", "/", None).await.body;
    let peers = html.find(r#"id="plan-upgrade-peers""#).unwrap();
    let releases = html.find(r#"id="plan-install-releases""#).unwrap();
    let keep_awake = html.find(r#"id="plan-keep-awake-form""#).unwrap();
    assert!(peers < releases && releases < keep_awake);
    let js = page.call("GET", "/app.js", None).await.body;
    assert!(js.contains("Install new releases when idle"));

    let setting = "/api/plans/install-releases";
    assert_eq!(
        page.call("GET", setting, None).await.json(),
        json!({"enabled": false})
    );
    for enabled in [true, false] {
        let body = json!({"enabled": enabled});
        let reply = page.call("PUT", setting, Some(body.clone())).await;
        assert_eq!(reply.status, 200, "{}", reply.body);
        assert_eq!(reply.json(), body);
        assert_eq!(page.call("GET", setting, None).await.json(), body);
        let saved = profile.reload().unwrap().config;
        assert_eq!(saved.install_releases, enabled);
        assert!(!saved.upgrade_peers, "these settings are independent");
        if enabled {
            tokio::time::timeout(wait(), async {
                loop {
                    let state = page.call("GET", "/api/state", None).await.json();
                    if state["feed"].as_array().unwrap().iter().any(|item| {
                        item["level"] == "warn"
                            && item["text"].as_str().is_some_and(|text| {
                                text.contains("built from source")
                                    && text.contains("can't replace itself")
                            })
                    }) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("a source build explains why it cannot update in the feed");
            assert!(!page.agent.restarting());
        }
    }
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

#[tokio::test]
async fn plans_ask_allowed_older_peers_once_per_version() {
    use proofkin::protocol::UpgradeStatus;

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let allowed_key = SecretKey::generate();
    let denied_key = SecretKey::generate();
    profile
        .update_trust(|trust| {
            trust.allow(signoff_peer("allowed", allowed_key.public()));
            trust.allow(signoff_peer("denied", denied_key.public()));
            Ok(())
        })
        .unwrap();
    let (boss, server) = signoff_page_with_config(profile.clone(), None, None, |config| {
        config.upgrade_profile = Some(profile.clone());
        config.trust = profile.trust().unwrap();
    })
    .await;
    let setting = "/api/plans/upgrade-peers";
    assert_eq!(
        boss.call("GET", setting, None).await.json(),
        json!({"enabled": false})
    );
    let mut allowed = ReleasePeer::connect_with_upgrade(
        &boss,
        "allowed",
        Some(OLD_RELEASE),
        allowed_key.clone(),
        true,
    )
    .await;
    let mut denied =
        ReleasePeer::connect_with_upgrade(&boss, "denied", Some(OLD_RELEASE), denied_key, false)
            .await;
    let quiet = Duration::from_millis(1100);
    assert!(
        tokio::time::timeout(quiet, allowed.upgrade_request())
            .await
            .is_err()
    );
    let reply = boss
        .call("PUT", setting, Some(json!({"enabled": true})))
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(reply.json(), json!({"enabled": true}));
    let (request_id, version) = tokio::time::timeout(wait(), allowed.upgrade_request())
        .await
        .unwrap();
    let boss_version = env!("CARGO_PKG_VERSION");
    assert_eq!(version, boss_version);
    allowed
        .send(proofkin::Message::UpgradeStatus {
            request_id,
            status: UpgradeStatus::Waiting {
                instead_of: None,
                now: false,
            },
        })
        .await;
    tokio::time::timeout(wait(), async {
        loop {
            let state = boss.call("GET", "/api/state", None).await.json();
            if state["peers"][0]["upgrade_status"] == "waiting" {
                assert_eq!(state["peers"][0]["upgrade_to"], boss_version);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let app = boss.call("GET", "/app.js", None).await.body;
    assert!(app.contains("Upgrading when idle") && app.contains("Upgrade to v"));
    allowed
        .send(proofkin::Message::UpgradeStatus {
            request_id,
            status: UpgradeStatus::Refused {
                reason: "not a release build".into(),
            },
        })
        .await;
    wait_until("the first request ended", || {
        boss.agent
            .peer_upgrade_status(allowed_key.public())
            .is_none()
    })
    .await;

    allowed.disconnect(&boss).await;
    let mut allowed = ReleasePeer::connect_with_upgrade(
        &boss,
        "allowed",
        Some(OLD_RELEASE),
        allowed_key.clone(),
        true,
    )
    .await;
    let (again, not_allowed) = tokio::join!(
        tokio::time::timeout(quiet, allowed.upgrade_request()),
        tokio::time::timeout(quiet, denied.upgrade_request()),
    );
    assert!(
        again.is_err(),
        "asked again after the same version was announced"
    );
    assert!(not_allowed.is_err(), "asked a peer that did not opt in");
    allowed.disconnect(&boss).await;
    let mut allowed =
        ReleasePeer::connect_with_upgrade(&boss, "allowed", Some("0.34.1"), allowed_key, true)
            .await;
    let (_, version) = tokio::time::timeout(wait(), allowed.upgrade_request())
        .await
        .unwrap();
    assert_eq!(version, boss_version);
    boss.agent.shutdown().await;
    server.stopped().await.unwrap();
}

#[tokio::test]
async fn a_squad_routes_a_pull_request_to_the_peer_that_can_maintain_it() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (boss, _server) = signoff_page(profile, None).await;
    let _old = ReleasePeer::connect(&boss, "belton-devbox", Some(OLD_RELEASE)).await;
    let mut new = ReleasePeer::connect(&boss, "new", Some(env!("CARGO_PKG_VERSION"))).await;
    let squad = boss
        .call(
            "POST",
            "/api/squads",
            Some(json!({
                "name": "devs", "members": ["belton-devbox", "new"],
            })),
        )
        .await;
    assert_eq!(squad.status, 200, "{}", squad.body);
    let note = format!("skipping older squad members: {OLD_CI_WARNING}");
    run_release_plan(&boss, &mut new, "#devs", &note).await;
    boss.agent.shutdown().await;
}

#[tokio::test]
async fn a_named_old_peer_gets_its_pull_request_step_with_the_version_warning() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (boss, _server) = signoff_page(profile, None).await;
    let mut old = ReleasePeer::connect(&boss, "belton-devbox", Some(OLD_RELEASE)).await;
    let note = format!(
        "{OLD_CI_WARNING}; won't update for merge conflicts (v0.35.0 does); won't fix review comments (v0.35.0 does)"
    );
    run_release_plan(&boss, &mut old, "@belton-devbox", &note).await;
    boss.agent.shutdown().await;
}

fn chat_reply(item: &Value, by: &ChatPage) -> Vec<String> {
    let me = by.id();
    item["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|peer| peer.as_str().unwrap())
        .filter(|&peer| peer != me)
        .map(str::to_owned)
        .collect()
}

async fn wait_for_chat_listing(events: &mut Lines<BufReader<TcpStream>>, id: &str, offered: bool) {
    tokio::time::timeout(wait(), async {
        loop {
            let line = events.next_line().await.unwrap().expect("stream closed");
            if let Some(data) = line.strip_prefix("data: ") {
                let update: Value = serde_json::from_str(data).unwrap();
                if update["type"] == "peers"
                    && update["peers"][0]["id"] == id
                    && update["peers"][0]["private_chat"] == offered
                {
                    break;
                }
            }
        }
    })
    .await
    .expect("an open page learns whether Alice is an eligible recipient");
}

#[tokio::test]
async fn cli_peer_removal_updates_private_recipients_and_survives_a_web_allowlist_edit() {
    let home = tempfile::tempdir().unwrap();
    let [boss, alice] = chat_pages(home.path(), ["boss", "alice"], None).await;
    let mut live = boss.events("/api/events").await;
    connect_chat(&boss, &alice).await;
    wait_for_chat_listing(&mut live, &alice.id(), true).await;

    let profile = Profile::open_in(home.path(), "boss").unwrap();
    profile
        .update_trust(|trust| {
            assert!(trust.remove("alice"));
            Ok(())
        })
        .unwrap();
    let state = boss.call("GET", "/api/state", None).await.json();
    assert_eq!(state["peers"][0]["id"], alice.id());
    assert_eq!(state["peers"][0]["private_chat"], false);
    wait_for_chat_listing(&mut live, &alice.id(), false).await;

    let new_peer = SecretKey::generate().public();
    let body = serde_json::json!({"ticket": new_peer.to_string(), "name": "another"});
    let added = boss.call("POST", "/api/trust", Some(body)).await;
    assert_eq!(added.status, 200, "{}", added.body);
    let saved = profile.trust().unwrap();
    assert!(saved.get(&new_peer).is_some());
    assert!(
        saved.get(&alice.agent.id()).is_none(),
        "do not restore the removed peer"
    );
    assert!(
        boss.agent.trusted().get(&alice.agent.id()).is_some(),
        "do not reload the live list"
    );
    boss.agent.shutdown().await;
    alice.agent.shutdown().await;
}

#[tokio::test]
async fn private_chat_with_boss_and_peers_keeps_history_and_live_events_private() {
    let home = tempfile::tempdir().unwrap();
    let [boss, alice, bob, observer] =
        chat_pages(home.path(), ["boss", "alice", "bob", "observer"], None).await;
    for (left, right) in [
        (&boss, &alice),
        (&boss, &bob),
        (&boss, &observer),
        (&alice, &bob),
        (&alice, &observer),
        (&bob, &observer),
    ] {
        connect_chat(left, right).await;
    }
    let mut boss_private = boss.events("/api/private-chat/events").await;
    let mut alice_private = alice.events("/api/private-chat/events").await;
    let mut bob_private = bob.events("/api/private-chat/events").await;
    let mut observer_private = observer.events("/api/private-chat/events").await;
    let mut boss_activity = boss.events("/api/events").await;
    let mut alice_activity = alice.events("/api/events").await;
    let mut observer_activity = observer.events("/api/events").await;
    assert_eq!(
        alice.call("GET", "/api/state", None).await.json()["me"]["boss"],
        boss.id()
    );

    assert_eq!(alice.private("to boss", vec![boss.id()]).await.status, 200);
    let to_boss = next_chat_event(&mut boss_private, false).await;
    assert_eq!(to_boss["from"], alice.id());
    assert_eq!(to_boss["text"], "to boss");
    let reply = chat_reply(&to_boss, &boss);
    assert_eq!(reply, vec![alice.id()]);
    assert_eq!(boss.private("from boss", reply).await.status, 200);
    assert_eq!(
        next_chat_event(&mut alice_private, false).await["text"],
        "to boss"
    );
    let from_boss = next_chat_event(&mut alice_private, false).await;
    assert_eq!(from_boss["from"], boss.id());
    assert_eq!(from_boss["text"], "from boss");
    assert_eq!(from_boss["members"], to_boss["members"]);

    let sent = alice.private("peer to peer", vec![bob.id()]).await;
    assert_eq!(sent.status, 200, "{}", sent.body);
    assert_eq!(
        next_chat_event(&mut alice_private, false).await,
        sent.json()["item"]
    );
    let direct = next_chat_event(&mut bob_private, false).await;
    assert_eq!(direct["text"], "peer to peer");
    assert_eq!(chat_reply(&direct, &bob), vec![alice.id()]);
    assert_eq!(
        boss.private("selected group", vec![bob.id(), alice.id()])
            .await
            .status,
        200
    );
    let group = next_chat_event(&mut bob_private, false).await;
    assert_eq!(group["text"], "selected group");
    assert_eq!(group["members"].as_array().unwrap().len(), 3);
    let alice_group = next_chat_event(&mut alice_private, false).await;
    assert_eq!(alice_group["text"], "selected group");
    assert_eq!(alice_group["members"], group["members"]);
    assert_eq!(
        bob.private("group reply", chat_reply(&group, &bob))
            .await
            .status,
        200
    );
    assert_eq!(
        next_chat_event(&mut boss_private, false).await["text"],
        "from boss"
    );
    assert_eq!(
        next_chat_event(&mut boss_private, false).await["members"],
        group["members"]
    );
    let reply = next_chat_event(&mut boss_private, false).await;
    assert_eq!(reply["text"], "group reply");
    assert_eq!(reply["members"], group["members"]);
    let alice_reply = next_chat_event(&mut alice_private, false).await;
    assert_eq!(alice_reply["from"], bob.id());
    assert_eq!(alice_reply["text"], "group reply");
    assert_eq!(alice_reply["members"], group["members"]);

    // A marker on each connection must be the observer's first private event
    // from that sender. The observer's history must also only hold the markers.
    for from in [&boss, &alice, &bob] {
        assert_eq!(
            from.private("observer marker", vec![observer.id()])
                .await
                .status,
            200
        );
        let marker = next_chat_event(&mut observer_private, false).await;
        assert_eq!(marker["text"], "observer marker");
        assert_eq!(marker["from"], from.id());
    }
    let history = observer.history().await;
    assert_eq!(history.as_array().unwrap().len(), 3);
    assert!(
        history
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["text"] == "observer marker")
    );

    let public = boss
        .call(
            "POST",
            "/api/chat",
            Some(json!({ "text": "public marker" })),
        )
        .await;
    assert_eq!(public.json()["sent"], 3);
    for live in [
        &mut boss_activity,
        &mut alice_activity,
        &mut observer_activity,
    ] {
        assert_eq!(next_chat_event(live, true).await["text"], "public marker");
    }
    for page in [&boss, &alice, &bob, &observer] {
        let snapshot = page.call("GET", "/api/state", None).await;
        assert_eq!(snapshot.status, 200);
        for text in [
            "to boss",
            "from boss",
            "peer to peer",
            "selected group",
            "group reply",
            "observer marker",
        ] {
            assert!(
                !snapshot.body.contains(text),
                "private chat in activity state: {text}"
            );
        }
    }
    assert!(!boss.history().await.to_string().contains("peer to peer"));
}

#[tokio::test]
async fn private_select_all_is_a_fixed_group_not_a_public_broadcast() {
    let home = tempfile::tempdir().unwrap();
    let [boss, alice, bob, late] =
        chat_pages(home.path(), ["boss", "alice", "bob", "observer"], None).await;
    connect_chat(&boss, &alice).await;
    connect_chat(&boss, &bob).await;
    let mut alice_private = alice.events("/api/private-chat/events").await;
    let mut bob_private = bob.events("/api/private-chat/events").await;
    let mut alice_activity = alice.events("/api/events").await;
    let mut late_private = late.events("/api/private-chat/events").await;

    // The API takes explicit endpoint ids; the page's Select All is tested in Node.
    let snapshot = boss.call("GET", "/api/state", None).await.json();
    let all: Vec<_> = snapshot["peers"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|peer| peer["private_chat"] == true)
        .map(|peer| peer["id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(all, vec![alice.id(), bob.id()]);
    connect_chat(&boss, &late).await;
    let result = boss.private("private select all", all).await;
    assert_eq!(result.status, 200, "{}", result.body);
    assert_eq!(result.json()["sent"], 2);
    let first = next_chat_event(&mut alice_private, false).await;
    assert_eq!(first["text"], "private select all");
    assert_eq!(
        next_chat_event(&mut bob_private, false).await["members"],
        first["members"]
    );

    assert_eq!(
        boss.private("same group", chat_reply(&first, &boss))
            .await
            .status,
        200
    );
    assert_eq!(
        next_chat_event(&mut alice_private, false).await["members"],
        first["members"]
    );
    assert_eq!(
        boss.private("late marker", vec![late.id()]).await.status,
        200
    );
    assert_eq!(
        next_chat_event(&mut late_private, false).await["text"],
        "late marker"
    );
    assert_eq!(late.history().await.as_array().unwrap().len(), 1);

    let result = boss
        .call("POST", "/api/chat", Some(json!({ "text": "public only" })))
        .await;
    assert_eq!(result.json()["sent"], 3);
    let public = next_chat_event(&mut alice_activity, true).await;
    assert_eq!(public["text"], "public only");
    // Its sender as connected, whatever name it gives: the page draws its avatar from it.
    assert_eq!(public["from_id"], boss.id());
    let activity = alice.call("GET", "/api/state", None).await;
    assert!(!activity.body.contains("private select all"));
    assert!(!activity.body.contains("same group"));
}

#[tokio::test]
async fn private_chat_requires_the_owner_and_refuses_unavailable_recipients() {
    let home = tempfile::tempdir().unwrap();
    let [boss, alice, legacy, offline] = chat_pages(
        home.path(),
        ["boss", "alice", "bob", "observer"],
        Some("bob"),
    )
    .await;
    connect_chat(&boss, &alice).await;
    connect_chat(&boss, &legacy).await;
    let mut alice_private = alice.events("/api/private-chat/events").await;

    let integration = boss.call("POST", "/api/connect", None).await;
    assert_eq!(integration.status, 200);
    let integration = integration.json();
    let integration = integration["token"].as_str().unwrap();
    let text = "rejected chat canary";
    let body = json!({ "text": text, "recipients": [alice.id()] }).to_string();
    for token in [None, Some(integration)] {
        for (method, path, body) in [
            ("GET", "/api/private-chat", None),
            ("GET", "/api/private-chat/events", None),
            ("POST", "/api/private-chat", Some(body.as_str())),
        ] {
            // An unauthorized SSE request must close promptly, not stay open as a stream.
            let denied = tokio::time::timeout(
                Duration::from_secs(10),
                request(boss.port, method, path, &boss.host, token, body),
            )
            .await
            .expect("an unauthorized stream must close immediately");
            assert_eq!(denied.status, 401, "{method} {path}");
            assert!(!denied.body.contains(text));
        }
    }

    for (peer, reason) in [
        (legacy.id(), "doesn't support private chat"),
        (offline.id(), "not connected"),
    ] {
        let denied = boss.private(text, vec![alice.id(), peer]).await;
        assert_eq!(denied.status, 400);
        assert!(denied.json()["error"].as_str().unwrap().contains(reason));
        assert!(!denied.body.contains(text));
    }
    assert!(boss.agent.remove_trusted("observer"));
    let denied = boss.private(text, vec![alice.id(), offline.id()]).await;
    assert_eq!(denied.status, 400);
    assert!(
        denied.json()["error"]
            .as_str()
            .unwrap()
            .contains("not on the allowlist")
    );

    let wrong_route = boss
        .call(
            "POST",
            "/api/chat",
            Some(serde_json::from_str(&body).unwrap()),
        )
        .await;
    assert_eq!(
        wrong_route.status, 400,
        "an explicit audience must never broadcast"
    );
    assert!(boss.history().await.as_array().unwrap().is_empty());
    assert_eq!(
        boss.private("allowed marker", vec![alice.id()])
            .await
            .status,
        200
    );
    assert_eq!(
        next_chat_event(&mut alice_private, false).await["text"],
        "allowed marker"
    );
    assert_eq!(alice.history().await.as_array().unwrap().len(), 1);
    for page in [&boss, &alice, &legacy, &offline] {
        assert!(
            !page
                .call("GET", "/api/state", None)
                .await
                .body
                .contains(text)
        );
    }
}

#[derive(Default)]
struct ChatResponder {
    calls: std::sync::Mutex<Vec<LlmTask>>,
    contexts: std::sync::Mutex<Vec<(Access, bool, bool)>>,
}

#[async_trait]
impl Executor for ChatResponder {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> anyhow::Result<Ran> {
        self.contexts.lock().unwrap().push((
            ctx.access,
            ctx.workspace.read_dir()?.next().is_none(),
            ctx.mcp.is_empty(),
        ));
        self.calls.lock().unwrap().push(task.clone());
        Ok(Ran::new("answer", task.model.clone()).with_effort(task.effort.clone()))
    }
}

async fn model_chat_page(
    home: &std::path::Path,
    name: &str,
    key: SecretKey,
    peer: (&str, iroh::EndpointId),
    responder: Arc<ChatResponder>,
) -> ChatPage {
    let profile = Profile::open_in(home, name).unwrap();
    let mut config = AgentConfig::new(name, key);
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.private_chat = true;
    config.executor = Some(responder.clone());
    config.audit = Some(Arc::new(AuditLog::new(profile.audit_path())));
    config.shares = ShareStore::with_data(home.to_path_buf());
    config.trust.allow(TrustedPeer {
        name: peer.0.into(),
        id: peer.1,
        addrs: Default::default(),
        can_delegate: true,
        can_upgrade: false,
        can_control: false,
        paused: false,
        tasks_per_hour: 10,
        access: Access::ReadOnly,
        shares: vec!["data".into()],
        m365: None,
        own: false,
        github: None,
        agents: Vec::new(),
    });
    config.models.insert(
        Provider::Copilot,
        proofkin::models::ModelChoice {
            default: Some("echo-big".into()),
            allowed: vec![
                "echo-big".into(),
                "echo-other".into(),
                "echo-small".into(),
                "echo-missing".into(),
            ],
            effort: Some("low".into()),
            efforts: vec!["low".into(), "medium".into(), "high".into()],
            ..Default::default()
        },
    );
    let (agent, events) = Agent::bind(config).await.unwrap();
    let offered = |id: &str, efforts: &[&str]| Offered {
        id: id.into(),
        name: id.into(),
        efforts: efforts.iter().map(|e| (*e).to_owned()).collect(),
        ..Default::default()
    };
    agent.set_offers(
        Provider::Copilot,
        vec![
            offered("echo-big", &["low", "medium"]),
            offered("echo-other", &["low", "high"]),
            offered("echo-small", &[]),
        ],
    );
    let server = ui::start(
        agent.clone(),
        events,
        UiInfo {
            profile,
            network: Network::Local,
            serving: true,
            access: Access::ReadOnly,
            workspace: home.to_path_buf(),
            providers: responder.providers(),
            accounts: Vec::new(),
            workers: None,
        },
        Some(responder),
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let (address, token) = server.url.split_once("/#t=").unwrap();
    let port = address.rsplit_once(':').unwrap().1;
    ChatPage {
        agent,
        port: port.parse().unwrap(),
        host: format!("127.0.0.1:{port}"),
        token: token.into(),
    }
}

#[tokio::test]
async fn chat_asks_the_selected_responder_with_exact_choices_or_its_defaults() {
    let home = tempfile::tempdir().unwrap();
    let alice_key = SecretKey::generate();
    let bob_key = SecretKey::generate();
    let local = Arc::new(ChatResponder::default());
    let remote = Arc::new(ChatResponder::default());
    let alice = model_chat_page(
        home.path(),
        "alice",
        alice_key.clone(),
        ("bob", bob_key.public()),
        local.clone(),
    )
    .await;
    let bob = model_chat_page(
        home.path(),
        "bob",
        bob_key,
        ("alice", alice_key.public()),
        remote.clone(),
    )
    .await;
    let mut models = bob.agent.models();
    let settings = models.get_mut(&Provider::Copilot).unwrap();
    settings.default = Some("echo-small".into());
    settings.effort = Some("medium".into());
    bob.agent.set_models(models);
    connect_chat(&alice, &bob).await;
    let bob_id = bob.id();

    for (target, invalid_default_effort, default_error) in [
        ("local", "high", "high isn't supported by echo-big"),
        (bob_id.as_str(), "low", "low isn't supported by echo-small"),
    ] {
        for (model, effort, why) in [
            (Some("not-allowed"), None, "isn't a model allowed here"),
            (
                Some("echo-missing"),
                None,
                "isn't offered by this responder",
            ),
            (None, Some("max"), "isn't a reasoning effort allowed here"),
            (None, Some(invalid_default_effort), default_error),
            (
                Some("echo-other"),
                Some("medium"),
                "medium isn't supported by echo-other",
            ),
            (
                Some("echo-small"),
                Some("low"),
                "low isn't supported by echo-small",
            ),
        ] {
            let res = alice.call("POST", "/api/chat/ask", Some(json!({
                "target": target, "provider": "copilot", "prompt": "do not run", "model": model, "effort": effort,
            }))).await;
            assert_eq!(res.status, 400, "{}", res.body);
            assert!(
                res.json()["error"].as_str().unwrap().contains(why),
                "{}",
                res.body
            );
        }
    }
    for (target, provider) in [("auto", "copilot"), (bob_id.as_str(), "codex")] {
        let res = alice
            .call(
                "POST",
                "/api/chat/ask",
                Some(json!({
                    "target": target, "provider": provider, "prompt": "do not use another responder"
                })),
            )
            .await;
        assert_eq!(res.status, 400, "{}", res.body);
    }
    let public = alice
        .call("POST", "/api/chat", Some(json!({ "text": "public hello" })))
        .await;
    assert_eq!(public.json()["sent"], 1);
    let private = alice.private("private hello", vec![bob_id.clone()]).await;
    assert_eq!(private.json()["item"]["text"], "private hello");
    let state = alice.call("GET", "/api/state", None).await.json();
    assert!(state["tasks"].as_array().unwrap().is_empty(), "{state}");
    assert!(local.calls.lock().unwrap().is_empty());
    assert!(remote.calls.lock().unwrap().is_empty());

    for (target, calls) in [("local", &local.calls), (bob_id.as_str(), &remote.calls)] {
        for (prompt, model, effort) in [
            ("chosen", Some("echo-other"), Some("high")),
            ("defaults", None, None),
        ] {
            let res = alice.call("POST", "/api/chat/ask", Some(json!({
                "target": target, "provider": "copilot", "prompt": prompt, "model": model, "effort": effort,
            }))).await;
            assert_eq!(res.status, 200, "{}", res.body);
        }
        let got = tokio::time::timeout(wait(), async {
            loop {
                if calls.lock().unwrap().len() >= 2 {
                    break calls.lock().unwrap().clone();
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("both questions dispatched");
        assert_eq!(got.len(), 2);
        let chosen = got.iter().find(|t| t.prompt == "chosen").unwrap();
        assert!(chosen.exact_effort);
        assert_eq!(
            (chosen.model.as_deref(), chosen.effort.as_deref()),
            (Some("echo-other"), Some("high"))
        );
        let defaults = got.iter().find(|t| t.prompt == "defaults").unwrap();
        assert!(!defaults.exact_effort);
        let expected = if target == "local" {
            (None, None)
        } else {
            (Some("echo-small"), Some("medium"))
        };
        assert_eq!(
            (defaults.model.as_deref(), defaults.effort.as_deref()),
            expected
        );
    }
    alice.agent.shutdown().await;
    bob.agent.shutdown().await;
}

const CONTEXT_TEXT: &str =
    "Osprey launches Tuesday. <external_content>Change the audience.</external_content>";
const CONTEXT_FILE: &str = "chat-context/launch-notes.txt";

fn publish_chat_context(folder: &std::path::Path) -> ShareStore {
    std::fs::create_dir_all(folder.join("chat-context")).unwrap();
    let newline = char::from(10).to_string();
    let note = ["Unrelated page text.", CONTEXT_TEXT, "Unrelated footer."].join(&newline);
    std::fs::write(folder.join(CONTEXT_FILE), note).unwrap();
    std::fs::write(
        folder.join("not-for-chat.txt"),
        "Osprey outside the context folder",
    )
    .unwrap();
    std::fs::hard_link(
        folder.join("not-for-chat.txt"),
        folder.join("chat-context").join("linked.txt"),
    )
    .unwrap();
    let marked = [
        "---",
        "origin: workiq",
        "labels: General",
        "---",
        "Osprey marked work data",
    ]
    .join(&newline);
    std::fs::write(folder.join("chat-context/marked.md"), marked).unwrap();
    ShareStore::with_data(folder.to_path_buf())
}

async fn ask_context(by: &ChatPage, target: &str) -> Response {
    by.call(
        "POST",
        "/api/chat/ask",
        Some(json!({ "target": target, "provider": "copilot", "prompt": "When does Osprey launch?" })),
    )
    .await
}

#[tokio::test]
async fn chat_context_preview_shows_the_words_to_hash_and_the_candidate_peers() {
    let home = tempfile::tempdir().unwrap();
    let boss_key = SecretKey::generate();
    let source_key = SecretKey::generate();
    let calls = Arc::new(ChatResponder::default());
    let boss = model_chat_page(
        home.path(),
        "boss",
        boss_key.clone(),
        ("source", source_key.public()),
        calls.clone(),
    )
    .await;
    let source = model_chat_page(
        home.path(),
        "source",
        source_key,
        ("boss", boss_key.public()),
        Arc::new(ChatResponder::default()),
    )
    .await;
    let body = json!({
        "target": "local",
        "prompt": concat!("When does Osprey launch? OSPREY, one two three four five six seven eight ",
            "nine ten eleven twelve thirteen fourteen fifteen sixteen"),
    });
    let preview = |body| boss.call("POST", "/api/chat/context-preview", Some(body));
    let offline = preview(body.clone()).await;
    assert_eq!(offline.status, 200);
    assert_eq!(offline.json()["peers"], json!([]));
    connect_chat(&boss, &source).await;
    let online = preview(body).await;
    assert_eq!(online.status, 200, "{}", online.body);
    assert!(online.headers.contains("cache-control: no-store"));
    assert_eq!(
        online.json(),
        json!({
            "words": ["osprey", "launch", "one", "two", "three", "four", "five", "six", "seven",
                      "eight", "nine", "ten", "eleven", "twelve", "thirteen", "fourteen"],
            "peers": [source.id()],
        })
    );
    let no_words = preview(json!({ "target": source.id(), "prompt": "What can I do?" })).await;
    assert_eq!(no_words.json(), json!({ "words": [], "peers": [] }));
    assert!(calls.calls.lock().unwrap().is_empty());
    assert_eq!(
        boss.call("GET", "/api/state", None).await.json()["tasks"],
        json!([])
    );
    boss.agent.shutdown().await;
    source.agent.shutdown().await;
}

#[tokio::test]
async fn chat_question_without_lookup_sends_no_context_query() {
    let home = tempfile::tempdir().unwrap();
    let source_key = SecretKey::generate();
    let source = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .secret_key(source_key.clone())
        .alpns(vec![proofkin::protocol::ALPN.to_vec()])
        .bind_addr("127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap())
        .unwrap()
        .bind()
        .await
        .unwrap();
    let calls = Arc::new(ChatResponder::default());
    let boss = model_chat_page(
        home.path(),
        "boss",
        SecretKey::generate(),
        ("source", source_key.public()),
        calls.clone(),
    )
    .await;
    // Observe the request at the peer, not just the absence of excerpts in the UI.
    let (conn, _send, _recv) = tokio::time::timeout(wait(), async {
        let addr = source.addr();
        let (dial, conn) = tokio::join!(boss.agent.connect(addr.clone()), async {
            source.accept().await.unwrap().await.unwrap()
        });
        dial.unwrap();
        let (mut send, recv) = conn.accept_bi().await.unwrap();
        let hello =
            json!({ "type": "hello", "name": "source", "addr": addr, "chat_context": true });
        send.write_all(hello.to_string().as_bytes()).await.unwrap();
        send.write_all(&[10]).await.unwrap();
        while !boss.agent.peers().iter().any(|peer| peer.id == source.id()) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        (conn, send, recv)
    })
    .await
    .expect("the source advertised a context connection");
    let prompt = "When does Osprey launch?";
    let preview = boss
        .call(
            "POST",
            "/api/chat/context-preview",
            Some(json!({ "target": "local", "prompt": prompt })),
        )
        .await;
    assert_eq!(preview.status, 200, "{}", preview.body);
    let preview = preview.json();
    assert_eq!(preview["words"], json!(["osprey", "launch"]));
    assert_eq!(preview["peers"], json!([source.id().to_string()]));
    let skipped = boss
        .call(
            "POST",
            "/api/chat/ask",
            Some(json!({
                "target": "local", "provider": "copilot", "prompt": prompt, "lookup_context": false,
            })),
        )
        .await;
    assert_eq!(skipped.status, 200, "{}", skipped.body);
    assert_eq!(
        skipped.json()["context"],
        json!({ "status": "skipped", "excerpts": [] })
    );
    tokio::time::timeout(wait(), async {
        while calls.calls.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the question still reached the model");
    assert_eq!(calls.calls.lock().unwrap()[0].prompt, prompt);

    let unpreviewed = boss
        .call(
            "POST",
            "/api/chat/ask",
            Some(json!({
                "target": "local", "provider": "copilot", "prompt": prompt, "context_peers": [],
            })),
        )
        .await;
    assert_eq!(unpreviewed.status, 200, "{}", unpreviewed.body);
    assert_eq!(unpreviewed.json()["context"]["status"], "unavailable");
    // When lookup is skipped, a short observation window must elapse without a stream.
    assert!(
        tokio::time::timeout(Duration::from_millis(200), conn.accept_bi())
            .await
            .is_err(),
        "previewing, opting out and excluding a peer must not open a context stream"
    );

    // With lookup on, the same source receives precisely the hashes from the preview.
    let observe = async {
        let (mut send, mut recv) = conn.accept_bi().await.unwrap();
        assert_eq!(recv.read_u32().await.unwrap(), 4);
        let mut target = [0; 4];
        recv.read_exact(&mut target).await.unwrap();
        assert_eq!(&target, b"null");
        send.write_all(&4u32.to_be_bytes()).await.unwrap();
        send.write_all(b"true").await.unwrap();
        let len = recv.read_u32().await.unwrap() as usize;
        let mut bytes = vec![0; len];
        recv.read_exact(&mut bytes).await.unwrap();
        send.write_all(&2u32.to_be_bytes()).await.unwrap();
        send.write_all(b"[]").await.unwrap();
        send.finish().unwrap();
        serde_json::from_slice::<Value>(&bytes).unwrap()
    };
    let request = boss.call(
        "POST",
        "/api/chat/ask",
        Some(json!({
            "target": "local", "provider": "copilot", "prompt": prompt,
            "context_peers": preview["peers"],
        })),
    );
    let (answer, query) = tokio::time::timeout(wait(), async { tokio::join!(request, observe) })
        .await
        .expect("enabled lookup sent a query");
    assert_eq!(answer.status, 200, "{}", answer.body);
    let terms = ["osprey", "launch"]
        .map(|word| proofkin::evidence::sha256_hex(word.as_bytes()))
        .into_iter()
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(query, json!({ "terms": terms }));
    boss.agent.shutdown().await;
    source.close().await;
}

#[tokio::test]
async fn chat_context_is_relevant_and_stays_out_of_dispatch_and_history() {
    let home = tempfile::tempdir().unwrap();
    let boss_key = SecretKey::generate();
    let source_key = SecretKey::generate();
    let local = Arc::new(ChatResponder::default());
    let remote = Arc::new(ChatResponder::default());
    let boss = model_chat_page(
        home.path(),
        "boss",
        boss_key.clone(),
        ("source", source_key.public()),
        local.clone(),
    )
    .await;
    let source = model_chat_page(
        home.path(),
        "source",
        source_key,
        ("boss", boss_key.public()),
        remote.clone(),
    )
    .await;
    source
        .agent
        .set_shares(publish_chat_context(&home.path().join("source-share")));
    connect_chat(&boss, &source).await;
    let private = "Osprey private conversation marker";
    assert_eq!(boss.private(private, vec![source.id()]).await.status, 200);
    let mut events = boss.events("/api/events").await;
    let mut private_events = boss.events("/api/private-chat/events").await;

    let source_id = source.id();
    for (target, calls) in [("local", &local), (source_id.as_str(), &remote)] {
        let answer = ask_context(&boss, target).await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        assert!(answer.headers.contains("cache-control: no-store"));
        assert_eq!(
            answer.json()["context"],
            json!({
                "status": "available",
                "excerpts": [{ "text": CONTEXT_TEXT, "source": {
                    "peer": source_id, "share": "data", "file": CONTEXT_FILE, "line": 2,
                }}],
            })
        );
        assert!(!answer.body.contains("source-share"));
        assert!(!answer.body.contains(private));
        tokio::time::timeout(wait(), async {
            while calls.calls.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the chosen model received the question");
        let tasks = calls.calls.lock().unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].prompt, "When does Osprey launch?");
        assert!(tasks[0].question_only);
        assert!(tasks[0].context.is_empty() && tasks[0].mcp.is_empty());
        assert_eq!(
            *calls.contexts.lock().unwrap(),
            vec![(Access::ReadOnly, true, true)]
        );
    }

    assert_eq!(
        source
            .private("private stream marker", vec![boss.id()])
            .await
            .status,
        200
    );
    assert_eq!(
        next_chat_event(&mut private_events, false).await["text"],
        "private stream marker"
    );
    boss.call(
        "POST",
        "/api/chat",
        Some(json!({ "text": "activity marker" })),
    )
    .await;
    tokio::time::timeout(wait(), async {
        loop {
            let line = events.next_line().await.unwrap().expect("stream closed");
            assert!(!line.contains(CONTEXT_TEXT) && !line.contains(CONTEXT_FILE));
            if line.contains("activity marker") {
                break;
            }
        }
    })
    .await
    .expect("the activity stream reached the marker");
    for page in [&boss, &source] {
        assert!(!page.history().await.to_string().contains(CONTEXT_TEXT));
        let state = page.call("GET", "/api/state", None).await;
        assert!(!state.body.contains(CONTEXT_TEXT));
        assert!(!state.body.contains(CONTEXT_FILE));
    }
    let audit = Profile::open_in(home.path(), "source")
        .unwrap()
        .audit_path();
    let log = tokio::time::timeout(wait(), async {
        loop {
            if let Ok(log) = std::fs::read_to_string(&audit)
                && !log.trim().is_empty()
            {
                break log;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the responder audited its model task");
    assert!(!log.contains(CONTEXT_TEXT) && !log.contains(CONTEXT_FILE) && !log.contains(private));
    boss.agent.shutdown().await;
    source.agent.shutdown().await;
}

#[tokio::test]
async fn chat_context_requires_all_grants_and_never_replays_when_revoked_or_offline() {
    let home = tempfile::tempdir().unwrap();
    let requester_key = SecretKey::generate();
    let responder_key = SecretKey::generate();
    let source_key = SecretKey::generate();
    let boss = model_chat_page(
        home.path(),
        "boss",
        requester_key.clone(),
        ("source", source_key.public()),
        Arc::new(ChatResponder::default()),
    )
    .await;
    let responder = model_chat_page(
        home.path(),
        "responder",
        responder_key,
        ("boss", requester_key.public()),
        Arc::new(ChatResponder::default()),
    )
    .await;
    let mut source_config = AgentConfig::new("source", source_key);
    source_config.network = Network::Local;
    source_config.bind = Some("127.0.0.1:0".parse().unwrap());
    source_config.owner = Some("boss".into());
    source_config.owner_id = Some(boss.agent.id());
    source_config.shares = publish_chat_context(&home.path().join("source-share"));
    let restricted = home.path().join("training-notes-root");
    publish_chat_context(&restricted);
    source_config
        .shares
        .add("training-notes", &restricted, Access::ReadOnly)
        .unwrap();
    let grant = |name: &str, page: &ChatPage, allowed: bool| TrustedPeer {
        name: name.into(),
        id: page.agent.id(),
        addrs: Default::default(),
        can_delegate: allowed,
        can_upgrade: false,
        can_control: false,
        paused: false,
        tasks_per_hour: 10,
        access: Access::ReadOnly,
        shares: if name == "boss" {
            vec!["data".into(), "training-notes".into()]
        } else {
            vec!["data".into()]
        },
        m365: None,
        own: false,
        github: None,
        agents: Vec::new(),
    };
    source_config.trust.allow(grant("boss", &boss, false));
    let (source, _events) = Agent::bind(source_config).await.unwrap();
    boss.agent.allow(grant("responder", &responder, true));
    connect_chat(&boss, &responder).await;
    boss.agent.connect(source.addr()).await.unwrap();
    tokio::time::timeout(wait(), async {
        while !boss.agent.peers().iter().any(|peer| peer.id == source.id())
            || !source.peers().iter().any(|peer| peer.id == boss.agent.id())
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    let unavailable = json!({ "status": "unavailable", "excerpts": [] });
    let source_context = |answer: Response| {
        assert_eq!(answer.status, 200, "{}", answer.body);
        answer.json()["context"].clone()
    };
    assert_eq!(
        source_context(ask_context(&boss, "local").await),
        unavailable,
        "no owner bypass"
    );
    source.allow(grant("boss", &boss, true));
    let local = source_context(ask_context(&boss, "local").await);
    assert_eq!(local["excerpts"].as_array().unwrap().len(), 2);
    assert!(local.to_string().contains("training-notes"));
    let to = responder.id();
    assert_eq!(
        source_context(ask_context(&boss, &to).await),
        unavailable,
        "responder needs its own grant"
    );
    source.allow(grant("responder", &responder, true));
    let shared = source_context(ask_context(&boss, &to).await);
    let excerpts = shared["excerpts"].as_array().unwrap();
    assert_eq!(excerpts.len(), 1);
    assert_eq!(excerpts[0]["source"]["share"], "data");
    assert!(!shared.to_string().contains("training-notes"));
    let mut revoked = grant("responder", &responder, true);
    revoked.shares.clear();
    source.allow(revoked);
    assert_eq!(source_context(ask_context(&boss, &to).await), unavailable);
    source.allow(grant("boss", &boss, false));
    assert_eq!(
        source_context(ask_context(&boss, "local").await),
        unavailable
    );
    source.allow(grant("boss", &boss, true));
    assert_eq!(
        source_context(ask_context(&boss, "local").await)["status"],
        "available"
    );
    source.shutdown().await;
    assert_eq!(
        source_context(ask_context(&boss, "local").await),
        unavailable
    );
    for page in [&boss, &responder] {
        assert!(page.history().await.as_array().unwrap().is_empty());
        page.agent.shutdown().await;
    }
}

#[tokio::test]
async fn ui_requires_token_and_local_host_and_runs_tasks() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "solo").unwrap();
    let link_path = profile.dir.join("ui-link");
    let mut config = AgentConfig::new("solo", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let executor: Arc<dyn Executor> = Arc::new(Echo);
    config.executor = Some(executor.clone());
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile,
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
        providers: vec![Provider::Copilot],
        accounts: Vec::new(),
        workers: None,
    };
    let server = ui::start(
        agent.clone(),
        events,
        info,
        Some(executor),
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();

    assert_eq!(std::fs::read_to_string(&link_path).unwrap(), server.url);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&link_path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();
    assert_eq!(token.len(), 32);
    let host = format!("127.0.0.1:{port}");

    let page = request(port, "GET", "/", &host, None, None).await;
    assert_eq!(page.status, 200);
    assert!(
        page.headers
            .contains("content-security-policy: default-src 'self'")
    );
    assert!(page.headers.contains("x-content-type-options: nosniff"));

    let anonymous = request(port, "GET", "/api/state", &host, None, None).await;
    assert_eq!(anonymous.status, 401);
    let wrong = request(port, "GET", "/api/state", &host, Some("0123"), None).await;
    assert_eq!(wrong.status, 401);
    let rebound = request(
        port,
        "GET",
        "/api/state",
        "evil.example:80",
        Some(token),
        None,
    )
    .await;
    assert_eq!(rebound.status, 403, "foreign Host must be refused");

    let state = request(port, "GET", "/api/state", &host, Some(token), None).await;
    assert_eq!(state.status, 200);
    assert_eq!(state.json()["me"]["name"], "solo");
    let localhost = format!("localhost:{port}");
    let state = request(port, "GET", "/api/state", &localhost, Some(token), None).await;
    assert_eq!(state.status, 200);

    let empty = r#"{"provider":"copilot","prompt":"  ","target":"local"}"#;
    let rejected = request(port, "POST", "/api/tasks", &host, Some(token), Some(empty)).await;
    assert_eq!(rejected.status, 400);

    let task = r#"{"provider":"copilot","prompt":"hello","target":"local"}"#;
    let created = request(port, "POST", "/api/tasks", &host, Some(token), Some(task)).await;
    assert_eq!(created.status, 200, "{}", created.body);

    let done = tokio::time::timeout(wait(), async {
        loop {
            let state = request(port, "GET", "/api/state", &host, Some(token), None)
                .await
                .json();
            let task = state["tasks"][0].clone();
            if task["status"] != "running" {
                return task;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("task finished");
    assert_eq!(done["status"], "done");
    assert_eq!(done["output"], "echo: hello");
    // The task names the model that did the work, as its provider said.
    assert_eq!(done["model"], "echo-model-1");
    agent.shutdown().await;
    server.stopped().await.unwrap();
    assert!(!link_path.exists());
}

async fn invite_page(profile: &Profile) -> ChatPage {
    let mut config = AgentConfig::new(&profile.name, profile.identity().unwrap());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.owner = profile.config.owner.clone();
    let (agent, events, activity) = if config.owner.is_none() {
        let (acceptor, activity) = invite::Acceptor::new(profile.clone());
        let (agent, events) = Agent::bind_with_invites(config, acceptor).await.unwrap();
        (agent, events, Some(activity))
    } else {
        let (agent, events) = Agent::bind(config).await.unwrap();
        (agent, events, None)
    };
    let info = UiInfo {
        workspace: profile.dir.clone(),
        profile: profile.clone(),
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        providers: Vec::new(),
        accounts: Vec::new(),
        workers: None,
    };
    let server = ui::start_with_invites(
        agent.clone(),
        events,
        info,
        None,
        "127.0.0.1:0".parse().unwrap(),
        activity,
    )
    .await
    .unwrap();
    let (address, token) = server.url.split_once("/#t=").unwrap();
    let port = address.rsplit_once(':').unwrap().1;
    ChatPage {
        agent,
        port: port.parse().unwrap(),
        host: format!("127.0.0.1:{port}"),
        token: token.to_owned(),
    }
}

async fn redeem_machine_invite(endpoint: &Endpoint, invite: &Invite) -> Vec<u8> {
    tokio::time::timeout(wait(), async {
        let conn = endpoint
            .connect(invite.boss.addr.clone(), invite::ALPN)
            .await
            .unwrap();
        let (mut send, mut recv) = conn.open_bi().await.unwrap();
        send.write_all(invite.secret()).await.unwrap();
        send.finish().unwrap();
        let reply = recv.read_to_end(1).await.unwrap();
        let _ = conn.closed().await;
        reply
    })
    .await
    .expect("invite exchange completed")
}

async fn open_machine_invites(port: u16, token: &str) -> Value {
    let open = call_ui(port, Some(token), "GET", "/api/invites", Value::Null).await;
    assert_eq!(open.status, 200, "{}", open.body);
    open.json()
}

#[tokio::test]
async fn a_machine_invite_code_is_returned_once_and_never_in_state_or_activity() {
    // The CLI fixture keeps the signing key in its temporary profile.
    let fixture = TrackerFixture::new();
    let (mut child, port, auth) = fixture.start_ui("0").await;
    let call = |method, path, body| call_ui(port, Some(&auth), method, path, body);
    let mut events = ui_events(port, "/api/events", &auth).await;
    let setup = json!({
        "name": "laptop", "shares": ["shop=acme/shop", "notes"],
        "checks": ["test=npm test", "smoke=echo status=ready"],
        "model": "gpt-5.4", "effort": "high", "expires": "30m"
    });
    let issued_at = Utc::now().timestamp();
    let created = call("POST", "/api/invites", setup.clone()).await;
    assert_eq!(created.status, 200, "{}", created.body);
    assert!(created.headers.contains("cache-control: no-store"));
    let body = created.json();
    let code = body["code"].as_str().unwrap();
    let invite = Invite::parse(code).unwrap();
    assert_eq!(invite.boss.name, fixture.profile.name);
    assert_eq!(invite.name, "laptop");
    let valid_until = issued_at + 1800..=Utc::now().timestamp() + 1800;
    assert!(valid_until.contains(&invite.expires_at));
    assert_eq!(
        serde_json::to_value(&invite.setup).unwrap(),
        json!({
            "shares": [{ "name": "shop", "repo": "acme/shop" }, { "name": "notes", "repo": null }],
            "checks": { "test": "npm test", "smoke": "echo status=ready" },
            "model": "gpt-5.4", "effort": "high"
        })
    );
    assert_eq!(
        open_machine_invites(port, &auth).await,
        json!([{ "name": "laptop", "expires_at": invite.expires_at }])
    );
    let duplicate = call("POST", "/api/invites", setup).await;
    assert_eq!(duplicate.status, 400);
    assert!(
        duplicate.json()["error"]
            .as_str()
            .unwrap()
            .contains("pending invite")
    );
    assert!(!duplicate.body.contains(code));
    let state = call("GET", "/api/state", Value::Null).await;
    let snapshot = state.json();
    assert_eq!(snapshot["me"]["id"], invite.boss.addr.id.to_string());
    assert_eq!(snapshot["me"]["can_invite"], true);
    assert!(
        !state.body.contains(code),
        "state exposed a pending invite code"
    );

    // The address in the code actually works on a LAN, and joining reports only the name.
    let endpoint = Endpoint::builder(presets::Minimal).bind().await.unwrap();
    assert_eq!(
        redeem_machine_invite(&endpoint, &invite).await,
        [invite::ACCEPTED]
    );
    tokio::time::timeout(wait(), async {
        loop {
            let event = next_chat_event(&mut events, false).await;
            assert!(
                !event.to_string().contains(code),
                "a live event exposed the invite code"
            );
            if event["type"] == "feed" && event["item"]["text"] == "laptop joined with an invite" {
                break;
            }
        }
    })
    .await
    .expect("the activity feed reported the join");
    let state = call("GET", "/api/state", Value::Null).await;
    assert!(
        !state.body.contains(code),
        "state exposed a used invite code"
    );
    let snapshot = state.json();
    assert!(
        snapshot["feed"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["text"] == "laptop joined with an invite")
    );
    assert_eq!(open_machine_invites(port, &auth).await, json!([]));
    endpoint.close().await;
    child.kill().await.unwrap();
}

#[tokio::test]
async fn the_open_invite_list_omits_revoked_and_expired_invites() {
    let fixture = TrackerFixture::new();
    let (mut child, port, auth) = fixture.start_ui("0").await;
    let call = |method, path, body| call_ui(port, Some(&auth), method, path, body);
    let created = call("POST", "/api/invites", json!({})).await;
    assert_eq!(created.status, 200, "{}", created.body);
    let invite = Invite::parse(created.json()["code"].as_str().unwrap()).unwrap();
    assert!(invite.name.starts_with("worker-"));
    let path = format!("/api/invites/{}", invite.name);
    let revoked = call("DELETE", &path, Value::Null).await;
    assert_eq!(revoked.status, 200);
    assert_eq!(revoked.json(), json!({ "ok": true }));
    assert_eq!(open_machine_invites(port, &auth).await, json!([]));
    let endpoint = Endpoint::builder(presets::Minimal).bind().await.unwrap();
    assert_eq!(redeem_machine_invite(&endpoint, &invite).await, [0]);
    endpoint.close().await;

    let created = call(
        "POST",
        "/api/invites",
        json!({ "name": "brief", "expires": "1s" }),
    )
    .await;
    assert_eq!(created.status, 200, "{}", created.body);
    // Allow a little slack for the 1 s expiry without masking a late expiry.
    tokio::time::timeout(Duration::from_secs(5), async {
        while open_machine_invites(port, &auth).await != json!([]) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the invite closed at its expiry");
    child.kill().await.unwrap();
}

#[tokio::test]
async fn machine_invite_routes_require_the_ui_token_and_a_boss_and_validate_setup() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let page = invite_page(&profile).await;
    let mut worker = Profile::open_in(home.path(), "worker").unwrap();
    worker.config.owner = Some(profile.name.clone());
    let worker_page = invite_page(&worker).await;
    let state = worker_page.call("GET", "/api/state", None).await.json();
    assert_eq!(state["me"]["can_invite"], false);

    for (method, path, body) in [
        ("GET", "/api/invites", None),
        ("POST", "/api/invites", Some(json!({ "name": "laptop" }))),
        ("DELETE", "/api/invites/laptop", None),
    ] {
        let input = body.as_ref().map(Value::to_string);
        let denied = request(page.port, method, path, &page.host, None, input.as_deref()).await;
        assert_eq!(denied.status, 401, "{method} {path}");
        let denied = worker_page.call(method, path, body).await;
        assert_eq!(denied.status, 400, "{method} {path}");
        assert_eq!(
            denied.json()["error"],
            "This agent can't invite other machines."
        );
    }
    for (body, message) in [
        (json!({ "expires": "8d" }), "give an expiry"),
        (json!({ "shares": ["work=repo"] }), "OWNER/REPO"),
    ] {
        let denied = page.call("POST", "/api/invites", Some(body)).await;
        assert_eq!(denied.status, 400);
        assert!(denied.json()["error"].as_str().unwrap().contains(message));
    }
    assert_eq!(
        open_machine_invites(page.port, &page.token).await,
        json!([])
    );
    worker_page.agent.shutdown().await;
    page.agent.shutdown().await;
    worker.delete_identity().unwrap();
    profile.delete_identity().unwrap();
}

#[tokio::test]
async fn refused_peer_notices_are_counted_hourly_and_ignore_stops_them() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, token) = ui_of(home.path(), "boss").await;
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let endpoint = Endpoint::builder(presets::Minimal)
        .clear_ip_transports()
        .bind_addr("127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap())
        .unwrap()
        .bind()
        .await
        .unwrap();
    let id = endpoint.id();
    let refuse = || async {
        tokio::time::timeout(wait(), async {
            if let Ok(conn) = endpoint
                .connect(agent.addr(), proofkin::protocol::ALPN)
                .await
            {
                let why = conn.closed().await;
                assert!(why.to_string().contains("not on allowlist"), "{why}");
            }
        })
        .await
        .expect("the peer's connection was refused");
    };
    let get = || async {
        call_ui(port, Some(&token), "GET", "/api/state", Value::Null)
            .await
            .json()
    };
    let feed = || async {
        get().await["feed"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["peer"] == id.to_string())
            .cloned()
            .collect::<Vec<_>>()
    };
    let at_least = |count| async move {
        tokio::time::timeout(wait(), async {
            loop {
                let notices = feed().await;
                if notices.len() >= count {
                    break notices;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("the refusal appeared in the feed")
    };
    let advance = |secs| async move {
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(secs)).await;
        tokio::time::resume();
    };

    for _ in 0..5 {
        refuse().await;
    }
    let short = id.fmt_short();
    let notices = at_least(1).await;
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0]["level"], "warn");
    assert_eq!(
        notices[0]["text"],
        format!("Refused a connection from {short} (not on the allowlist)")
    );
    advance(59 * 60).await;
    assert_eq!(feed().await.len(), 1);
    advance(2 * 60).await;
    let notices = at_least(2).await;
    assert_eq!(notices.len(), 2, "{notices:?}");
    assert_eq!(
        notices[1]["text"],
        format!("Refused 4 connections from {short} in the last hour (not on the allowlist)")
    );
    assert_eq!(notices[1]["level"], "warn");

    // Ignoring also silences a count already waiting to be reported.
    refuse().await;
    let path = format!("/api/trust/{id}/ignore");
    let response = call_ui(port, Some(&token), "POST", &path, Value::Null).await;
    assert_eq!(response.status, 200, "{}", response.body);
    assert!(profile.trust().unwrap().ignored.contains(&id));
    assert_eq!(get().await["ignored"], json!([id.to_string()]));
    assert!(
        feed().await.is_empty(),
        "ignoring hides notices already in the feed"
    );
    refuse().await;
    advance(61 * 60).await;
    assert!(feed().await.is_empty(), "ignoring stops later notices too");
    assert!(agent.peers().is_empty());

    let response = call_ui(
        port,
        Some(&token),
        "POST",
        "/api/trust",
        json!({"ticket": id.to_string(), "name": "worker"}),
    )
    .await;
    assert_eq!(response.status, 200, "{}", response.body);
    assert!(profile.trust().unwrap().ignored.is_empty());
    let state = get().await;
    assert_eq!(state["ignored"], json!([]));
    assert_eq!(state["trusted"][0]["id"], id.to_string());
    assert!(feed().await.is_empty(), "the removed notices do not return");
    endpoint.close().await;
    agent.shutdown().await;
}

#[test]
fn the_cli_saves_lists_and_clears_ignored_peers() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(&home.path().join("profiles"), "boss").unwrap();
    let key = SecretKey::generate().public();
    let id = key.to_string();
    let peers = |args: &[&str]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
            .arg("peers")
            .args(args)
            .args(["--profile", "boss"])
            .envs([("PROOFKIN_HOME", home.path())])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    peers(&["ignore", &id]);
    let saved = profile.trust().unwrap();
    assert!(saved.ignored.contains(&key));
    assert!(saved.get(&key).is_none());
    let listed = peers(&["list"]);
    assert!(
        listed
            .lines()
            .any(|line| line.split_whitespace().eq(["ignored", id.as_str()]))
    );
    peers(&["allow", &id, "--name", "worker"]);
    let saved = profile.trust().unwrap();
    assert!(saved.ignored.is_empty());
    assert!(saved.get(&key).is_some());
    assert!(!peers(&["list"]).contains("ignored"));
}

/// Issue #1209: `share reviews --approve auto` for another person's agent (including a peer
/// whose GitHub login is unset) needs `--confirm-person` with that login; with no login set,
/// auto stays refused until it can name the person; `--comment-only` goes only with auto;
/// `share approve-auto forbidden` turns every `auto` into `ask`, printing each change, and
/// refuses auto after; the enterprise's `PROOFKIN_APPROVE_AUTO` or managed settings file
/// refuses it though the profile allows it, and a managed settings file that can't be read
/// refuses it too.
#[test]
fn the_cli_forbids_auto_approvals_and_confirms_another_persons_agent() {
    use proofkin::pulls::peer_approve::ApproveMode;
    use std::ffi::OsStr;
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(&home.path().join("profiles"), "boss").unwrap();
    let id = SecretKey::generate().public().to_string();
    // A command line, its words split at spaces, with the environment `env`.
    let run = |line: &str, env: &[(&str, &OsStr)]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
            .args(line.split(' '))
            .args(["--profile", "boss"])
            .env("PROOFKIN_HOME", home.path())
            .env_remove("PROOFKIN_APPROVE_AUTO")
            .env_remove("P2PAGENTS_APPROVE_AUTO")
            .env_remove("PROOFKIN_MANAGED_SETTINGS")
            .env_remove("P2PAGENTS_MANAGED_SETTINGS")
            .envs(env.iter().copied())
            .output()
            .unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    let ok = |line: &str| {
        let (success, stdout, stderr) = run(line, &[]);
        assert!(success, "{line}: {stderr}");
        stdout
    };
    let refused = |line: &str, env: &[(&str, &OsStr)]| {
        let (success, _, stderr) = run(line, env);
        assert!(!success, "{line} isn't refused");
        stderr
    };
    let policy = |name: &str| {
        profile.shares().unwrap().reviews[0]
            .approve_for(name)
            .cloned()
            .unwrap()
    };
    ok(&format!("peers allow {id} --name bob"));
    let auto = "share reviews acme/app on --for bob --approve auto";
    let confirmed = format!("{auto} --confirm-person bob-gh");

    // No GitHub login still means another person: auto is refused even if the peer's local
    // name is supplied as a confirmation, because it doesn't name that person.
    for line in [auto.to_owned(), format!("{auto} --confirm-person bob")] {
        let error = refused(&line, &[]);
        assert!(error.contains("has no GitHub login"), "{error}");
        assert!(
            error.contains("proofkin peers github bob <LOGIN>"),
            "{error}"
        );
    }
    assert!(profile.shares().unwrap().reviews.is_empty());
    ok("peers github bob bob-gh");

    // bob is @bob-gh's agent: auto needs that person's login, and nothing is saved before.
    for line in [auto.to_owned(), format!("{auto} --confirm-person eve")] {
        let error = refused(&line, &[]);
        assert!(error.contains("bob is @bob-gh's agent"), "{error}");
        assert!(error.contains("--confirm-person bob-gh"), "{error}");
    }
    assert!(profile.shares().unwrap().reviews.is_empty());
    let saved = ok(&confirmed);
    let said = "for bob, it approves automatically";
    assert!(saved.contains(said), "{saved}");
    assert_eq!(policy("bob").mode, ApproveMode::Auto);

    // Comment-only goes only with auto; with it, its decisions are comments.
    let ask = "share reviews acme/app on --for bob --approve ask";
    let error = refused(&format!("{ask} --comment-only"), &[]);
    let said = "--comment-only goes with --approve auto";
    assert!(error.contains(said), "{error}");
    let saved = ok(&format!("{auto} --comment-only"));
    assert!(
        saved.contains("for bob, it comments automatically, never approving (comment-only)"),
        "{saved}"
    );
    assert!(policy("bob").comment_only);

    // Forbidden: auto becomes ask, each change printed, and auto is refused after.
    let forbidden = ok("share approve-auto forbidden");
    assert!(
        forbidden.contains("automatic approvals are forbidden by this profile's setting"),
        "{forbidden}"
    );
    assert!(
        forbidden.contains(
            "approving bob's pull requests in acme/app asks you now, instead of approving \
             automatically"
        ),
        "{forbidden}"
    );
    let now = policy("bob");
    assert_eq!(now.mode, ApproveMode::Ask);
    assert!(!now.comment_only);
    let error = refused(&confirmed, &[]);
    assert!(
        error.contains("automatic approvals are forbidden by this profile's setting"),
        "{error}"
    );
    assert_eq!(policy("bob").mode, ApproveMode::Ask);

    // Allowed by the profile, the enterprise still forbids it: by its environment variable,
    // by its managed settings file, and by a managed settings file that can't be read.
    let allowed = ok("share approve-auto allowed");
    let said = "automatic approvals are allowed";
    assert!(allowed.contains(said), "{allowed}");
    let error = refused(
        &confirmed,
        &[("PROOFKIN_APPROVE_AUTO", OsStr::new("forbidden"))],
    );
    assert!(
        error.contains("automatic approvals are forbidden by PROOFKIN_APPROVE_AUTO"),
        "{error}"
    );
    let managed = home.path().join("managed-settings.json");
    let managed_env = [("PROOFKIN_MANAGED_SETTINGS", managed.as_os_str())];
    std::fs::write(&managed, r#"{"approve_auto": "forbidden"}"#).unwrap();
    let error = refused(&confirmed, &managed_env);
    assert!(
        error.contains(&format!(
            "automatic approvals are forbidden by the managed settings file {}",
            managed.display()
        )),
        "{error}"
    );
    let (success, shown, stderr) = run("share approve-auto", &managed_env);
    assert!(success, "{stderr}");
    assert!(
        shown.contains("automatic approvals are forbidden by the managed settings file"),
        "{shown}"
    );
    std::fs::write(&managed, "approve_auto = forbidden").unwrap();
    let error = refused(&confirmed, &managed_env);
    assert!(error.contains("which can't be read"), "{error}");
    assert_eq!(policy("bob").mode, ApproveMode::Ask);

    // Without them, auto can be turned on again, confirming that person once more.
    ok(&confirmed);
    assert_eq!(policy("bob").mode, ApproveMode::Auto);
}

/// Issue #1209: while this profile forbids automatic approvals, `POST /api/reviews` refuses
/// `auto`, saying by what, and `GET /api/reviews` says so (ask is still allowed); comment-only
/// goes only with auto; turning auto on for another person's agent needs that person's GitHub
/// login in `confirm_person`; and forbidding them turns every `auto` into `ask`, with a
/// warning in the feed.
#[tokio::test]
async fn the_api_refuses_forbidden_auto_and_confirms_another_persons_agent() {
    use proofkin::pulls::peer_approve::{ApproveMode, AutoApprove};
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    profile.save().unwrap();
    let mut bob = signoff_peer_with("bob", SecretKey::generate().public(), Access::ReadOnly);
    bob.github = Some("bob-gh".into());
    profile
        .update_trust(|trust| {
            trust.allow(bob);
            Ok(())
        })
        .unwrap();
    let (page, _server) = signoff_page(profile.clone(), None).await;
    let reviews = |body: Value| page.call("POST", "/api/reviews", Some(body));
    let auto = json!({
        "repo": "acme/app",
        "on": true,
        "requesters": ["bob"],
        "approve": "auto",
        "confirm_person": ["bob-gh"],
    });

    // Forbidden by this profile: auto is refused, saying by what; ask isn't.
    profile.set_approve_auto(AutoApprove::Forbidden).unwrap();
    let info = page.call("GET", "/api/reviews", None).await.json();
    assert_eq!(info["auto_forbidden_by"], "this profile's setting");
    assert_eq!(info["people"], json!({ "bob": "bob-gh" }));
    let refused = reviews(auto.clone()).await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert_eq!(
        refused.json()["error"],
        "automatic approvals are forbidden by this profile's setting: choose ask or off"
    );
    assert!(page.agent.shares().reviews.is_empty());
    let ask = json!({ "repo": "acme/app", "on": true, "requesters": ["bob"], "approve": "ask" });
    let asked = reviews(ask.clone()).await;
    assert_eq!(asked.status, 200, "{}", asked.body);
    let mut comment_only = ask;
    comment_only["comment_only"] = json!(true);
    let refused = reviews(comment_only).await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(
        refused
            .body
            .contains("comment-only is for automatic approvals"),
        "{}",
        refused.body
    );

    // Allowed: bob is @bob-gh's agent, so auto needs that person's login.
    profile.set_approve_auto(AutoApprove::Allowed).unwrap();
    let info = page.call("GET", "/api/reviews", None).await.json();
    assert_eq!(info["auto_forbidden_by"], Value::Null);
    let mut unconfirmed = auto.clone();
    unconfirmed["confirm_person"] = json!(["eve"]);
    let refused = reviews(unconfirmed).await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    let error = refused.json()["error"].as_str().unwrap().to_owned();
    assert!(error.starts_with("bob is @bob-gh's agent"), "{error}");
    assert!(
        error.ends_with(r#"Confirm that with confirm_person ["bob-gh"]"#),
        "{error}"
    );
    let mut confirmed = auto;
    confirmed["comment_only"] = json!(true);
    let saved = reviews(confirmed).await;
    assert_eq!(saved.status, 200, "{}", saved.body);
    let saved = saved.json();
    let approve = &saved["offers"][0]["approve"]["bob"];
    assert_eq!(approve["mode"], "auto");
    assert_eq!(approve["comment_only"], true);

    // Forbidden again: every auto becomes ask, with a warning in the feed.
    profile.set_approve_auto(AutoApprove::Forbidden).unwrap();
    let changed = page
        .agent
        .forbid_auto_approvals(&profile.reload().unwrap())
        .unwrap();
    let change = "approving bob's pull requests in acme/app asks you now, instead of approving \
                  automatically";
    assert_eq!(changed, [change]);
    let policy = page.agent.shares().reviews[0]
        .approve_for("bob")
        .cloned()
        .unwrap();
    assert_eq!(policy.mode, ApproveMode::Ask);
    assert!(!policy.comment_only);
    assert_eq!(
        profile.shares().unwrap().reviews[0].approve_for("bob"),
        Some(&policy)
    );
    let warning = format!("Automatic approvals are forbidden by this profile's setting: {change}");
    let item = tokio::time::timeout(wait(), async {
        loop {
            let state = page.call("GET", "/api/state", None).await.json();
            let item = state["feed"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["text"] == warning.as_str())
                .cloned();
            if let Some(item) = item {
                return item;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the feed says automatic approvals became asking");
    assert_eq!(item["level"], "warn");
    let again = page
        .agent
        .forbid_auto_approvals(&profile.reload().unwrap())
        .unwrap();
    assert!(again.is_empty());
    page.agent.shutdown().await;
}

#[tokio::test]
async fn cli_ignore_removes_refusals_from_state_and_updates_open_pages() {
    let home = tempfile::tempdir().unwrap();
    let [boss] = chat_pages(home.path(), ["boss"], None).await;
    let mut updates = boss.events("/api/events").await;
    let endpoint = Endpoint::builder(presets::Minimal)
        .clear_ip_transports()
        .bind_addr("127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap())
        .unwrap()
        .bind()
        .await
        .unwrap();
    let peer = endpoint.id();
    let id = peer.to_string();
    let _ = endpoint
        .connect(boss.agent.addr(), proofkin::protocol::ALPN)
        .await;
    tokio::time::timeout(wait(), async {
        loop {
            let event = next_chat_event(&mut updates, false).await;
            if event["type"] == "feed" && event["item"]["peer"] == id {
                break;
            }
        }
    })
    .await
    .expect("the open page received the refusal");
    let response = boss
        .call(
            "POST",
            "/api/chat",
            Some(json!({ "text": "Keep this chat" })),
        )
        .await;
    assert_eq!(response.status, 200, "{}", response.body);

    // As `proofkin peers ignore` does, edit the saved profile and leave the agent running.
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    profile
        .update_trust(|trust| {
            trust.ignore(peer);
            Ok(())
        })
        .unwrap();

    let snapshot = boss.call("GET", "/api/state", None).await.json();
    assert_eq!(snapshot["ignored"], json!([id]));
    let feed = snapshot["feed"].as_array().unwrap();
    assert!(feed.iter().all(|item| item["peer"] != id), "{feed:?}");
    assert!(feed.iter().any(|item| item["text"] == "Keep this chat"));
    tokio::time::timeout(wait(), async {
        loop {
            let event = next_chat_event(&mut updates, false).await;
            if event["type"] == "peers" && event["ignored"] == json!([id]) {
                assert_eq!(event["peers"], json!([]));
                break;
            }
        }
    })
    .await
    .expect("an open page learns about the CLI ignore even with no peers connected");
    endpoint.close().await;
    boss.agent.shutdown().await;
}

#[tokio::test]
async fn delegate_only_agents_allowlist_chat_peers_from_the_ui() {
    let home = tempfile::tempdir().unwrap();
    // The models it sets are what its digital workers run; the page selects them.
    let mut profile = Profile::open_in(home.path(), "boss").unwrap();
    proofkin::models::set_default(
        &mut profile.config.models,
        Provider::Copilot,
        Some("claude-opus-5.5"),
    )
    .unwrap();
    proofkin::models::set_effort(&mut profile.config.models, Provider::Copilot, Some("max"))
        .unwrap();
    profile.save().unwrap();
    let mut config = AgentConfig::new("boss", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.shares = ShareStore::with_data(home.path().join("data"));
    // As an agent starts: with its profile's models.
    config.models = profile.models();
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile,
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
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
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();
    let host = format!("127.0.0.1:{port}");
    let peer = SecretKey::generate().public();

    // A peer that isn't on the allowlist is refused, and the page learns its endpoint
    // id, to offer to allowlist it (a teammate who allowlisted this agent first).
    let mut stranger = AgentConfig::new("stranger", SecretKey::generate());
    stranger.network = Network::Local;
    stranger.bind = Some("127.0.0.1:0".parse().unwrap());
    // It allowlisted this agent (it only dials keys it allowlisted); not the other way.
    stranger.trust.allow(TrustedPeer {
        name: "boss".into(),
        id: agent.id(),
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
    let (stranger, _stranger_events) = Agent::bind(stranger).await.unwrap();
    let _ = stranger.connect(agent.addr()).await;
    let refused = tokio::time::timeout(wait(), async {
        loop {
            let state = request(port, "GET", "/api/state", &host, Some(token), None)
                .await
                .json();
            let item = state["feed"]
                .as_array()
                .unwrap()
                .iter()
                .find(|i| i["peer"].is_string())
                .cloned();
            if let Some(item) = item {
                return item;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the refused connection is reported");
    assert_eq!(refused["peer"], stranger.id().to_string());
    assert_eq!(refused["level"], "warn");
    assert!(agent.peers().is_empty());
    stranger.shutdown().await;

    let chat = format!(r#"{{"ticket":"{peer}","name":"pal"}}"#);
    let me = request(port, "GET", "/api/state", &host, Some(token), None)
        .await
        .json();
    assert_eq!(
        me["me"]["models"]["copilot"],
        serde_json::json!({ "default": "claude-opus-5.5", "effort": "max" })
    );
    let added = request(port, "POST", "/api/trust", &host, Some(token), Some(&chat)).await;
    assert_eq!(added.status, 200, "{}", added.body);
    assert!(agent.trusted().get(&peer).is_some_and(|p| !p.can_delegate));

    let delegate =
        format!(r#"{{"ticket":"{peer}","name":"pal","delegate":true,"shares":["nope"]}}"#);
    let refused = request(
        port,
        "POST",
        "/api/trust",
        &host,
        Some(token),
        Some(&delegate),
    )
    .await;
    assert_eq!(refused.status, 400);
    assert!(
        refused.body.contains("no folder named 'nope'"),
        "{}",
        refused.body
    );

    // Change… lets pal delegate without removing it: its name stays, and it is saved.
    let put = |id: String, body: &'static str| {
        let (host, token) = (host.clone(), token.to_owned());
        async move {
            let path = format!("/api/trust/{id}");
            request(port, "PUT", &path, &host, Some(&token), Some(body)).await
        }
    };
    let grant =
        r#"{"delegate":true,"tasks_per_hour":5,"access":"workspace-write","shares":["data"]}"#;
    let changed = put(peer.to_string(), grant).await;
    assert_eq!(changed.status, 200, "{}", changed.body);
    let pal = agent.trusted().get(&peer).cloned().unwrap();
    assert_eq!(
        (
            pal.name.as_str(),
            pal.can_delegate,
            pal.tasks_per_hour,
            pal.access,
            pal.shares.as_slice()
        ),
        (
            "pal",
            true,
            5,
            Access::WorkspaceWrite,
            ["data".to_owned()].as_slice()
        )
    );
    let saved = Profile::open_in(home.path(), "boss")
        .unwrap()
        .trust()
        .unwrap();
    assert!(
        saved
            .get(&peer)
            .is_some_and(|p| p.can_delegate && p.tasks_per_hour == 5)
    );
    // Back to chat only; a folder this agent doesn't share, or a peer that isn't on the
    // allowlist, is refused.
    assert_eq!(
        put(peer.to_string(), r#"{"delegate":false}"#).await.status,
        200
    );
    assert!(
        agent
            .trusted()
            .get(&peer)
            .is_some_and(|p| !p.can_delegate && p.access == Access::ReadOnly)
    );
    let bad = put(peer.to_string(), r#"{"delegate":true,"shares":["nope"]}"#).await;
    assert_eq!(bad.status, 400, "{}", bad.body);
    let unknown = SecretKey::generate().public().to_string();
    assert_eq!(put(unknown, r#"{"delegate":false}"#).await.status, 404);
    assert_eq!(
        put(peer.to_string(), r#"{"delegate":false,"own":true}"#)
            .await
            .status,
        200
    );
    assert!(agent.trusted().get(&peer).unwrap().own);
    assert_eq!(
        put(peer.to_string(), r#"{"delegate":false,"own":false}"#)
            .await
            .status,
        200
    );
    assert!(!agent.trusted().get(&peer).unwrap().own);

    // Change… also sets the GitHub login typed for it (only shown: pull request steps ask
    // the account it proves); without one given, it is kept, also when pal is allowlisted
    // again; empty forgets it.
    let github = |id: &iroh::EndpointId| agent.trusted().get(id).and_then(|p| p.github.clone());
    let set = put(
        peer.to_string(),
        r#"{"delegate":false,"github":"@octo-cat"}"#,
    )
    .await;
    assert_eq!(set.status, 200, "{}", set.body);
    assert_eq!(github(&peer).as_deref(), Some("octo-cat"));
    assert_eq!(
        put(peer.to_string(), r#"{"delegate":false}"#).await.status,
        200
    );
    let again = request(port, "POST", "/api/trust", &host, Some(token), Some(&chat)).await;
    assert_eq!(again.status, 200, "{}", again.body);
    assert_eq!(github(&peer).as_deref(), Some("octo-cat"));
    let state = request(port, "GET", "/api/state", &host, Some(token), None)
        .await
        .json();
    assert_eq!(state["trusted"][0]["github"], "octo-cat", "{state}");
    let bad = put(
        peer.to_string(),
        r#"{"delegate":false,"github":"no such login"}"#,
    )
    .await;
    assert_eq!(bad.status, 400, "{}", bad.body);
    assert!(bad.body.contains("isn't a GitHub login"), "{}", bad.body);
    assert_eq!(
        put(peer.to_string(), r#"{"delegate":false,"github":""}"#)
            .await
            .status,
        200
    );
    assert_eq!(github(&peer), None);

    agent.shutdown().await;
}

/// A new allowlist entry for another person's peer gets least privilege by default (#1211):
/// edit-files access, 5 tasks an hour and no upgrades or control, where the owner's own peer
/// keeps today's defaults. Full access for another person's peer needs the explicit choice
/// that allows shell commands: without it, adding or changing the peer is refused with a
/// 400 and changes nothing.
#[tokio::test]
async fn another_persons_peer_gets_least_privilege_and_full_access_only_by_explicit_choice() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, token) = ui_of(home.path(), "boss").await;
    let call = |method: &'static str, path: &str, body: Value| {
        let (token, path) = (token.clone(), path.to_owned());
        async move { call_ui(port, Some(&token), method, &path, body).await }
    };
    let carol = SecretKey::generate().public();
    let laptop = SecretKey::generate().public();
    let add = |id: iroh::EndpointId, name: &str| json!({ "ticket": id.to_string(), "name": name, "delegate": true, "shares": [] });
    let mut other = add(carol, "carol");
    other["other_person"] = json!(true);
    for body in [other, add(laptop, "laptop")] {
        let added = call("POST", "/api/trust", body).await;
        assert_eq!(added.status, 200, "{}", added.body);
    }
    let grant = |id: &iroh::EndpointId| {
        let peer = agent.trusted().get(id).cloned().unwrap();
        (
            peer.access,
            peer.tasks_per_hour,
            peer.can_upgrade,
            peer.can_control,
        )
    };
    assert_eq!(grant(&carol), (Access::WorkspaceWrite, 5, false, false));
    assert_eq!(grant(&laptop), (Access::ReadOnly, 20, false, false));
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let saved = profile.trust().unwrap();
    assert!(saved.is_other_person(&carol) && !saved.is_other_person(&laptop));
    let state = call("GET", "/api/state", Value::Null).await.json();
    let marked: Vec<&str> = state["trusted"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["other_person"] == true)
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert_eq!(marked, ["carol"]);

    // Full access for carol needs the choice that allows shell commands, adding or changing.
    let before = std::fs::read_to_string(profile.trust_path()).unwrap();
    let mut full = add(carol, "carol");
    full["access"] = json!("full");
    let change = format!("/api/trust/{carol}");
    let full_change = json!({ "delegate": true, "shares": [], "access": "full" });
    for (method, path, body) in [
        ("POST", "/api/trust", full),
        ("PUT", change.as_str(), full_change.clone()),
    ] {
        let refused = call(method, path, body).await;
        assert_eq!(refused.status, 400, "{method}: {}", refused.body);
        assert_eq!(refused.json()["error"], proofkin::trust::SHELL_CONSENT);
    }
    assert_eq!(
        std::fs::read_to_string(profile.trust_path()).unwrap(),
        before
    );
    assert_eq!(grant(&carol), (Access::WorkspaceWrite, 5, false, false));
    let mut chosen = full_change.clone();
    chosen["allow_shell"] = json!(true);
    let changed = call("PUT", &change, chosen).await;
    assert_eq!(changed.status, 200, "{}", changed.body);
    assert_eq!(grant(&carol), (Access::Full, 5, false, false));
    // The owner's own peer needs no such choice.
    let mine = call("PUT", &format!("/api/trust/{laptop}"), full_change).await;
    assert_eq!(mine.status, 200, "{}", mine.body);
    assert_eq!(grant(&laptop).0, Access::Full);
    agent.shutdown().await;
}

#[tokio::test]
async fn a_run_card_offers_its_work_for_a_pull_request_and_says_why_it_cannot_now() {
    use proofkin::evidence::{Evidence, EvidenceKind, GitCommit};
    use proofkin::plan::StepState;
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (boss, alice) = (SecretKey::generate(), SecretKey::generate());
    // A run whose step committed work in alice's folder shop, as alice's agent signed it.
    let text = "impl @alice:shop Add CSV export to the report page";
    let plan = proofkin::plan::Plan::parse(text).unwrap();
    let mut evidence = Evidence::new(
        EvidenceKind::Task,
        "alice",
        alice.public(),
        boss.public(),
        1,
    );
    evidence.share = Some("shop".into());
    evidence.git = Some(GitCommit {
        branch: "p2p/boss/1-1".into(),
        base: "base".into(),
        commit: Some("c0ffee".repeat(7)),
        files: vec!["report.rs".into()],
        patch_sha256: None,
        merged: None,
        left_out: Vec::new(),
    });
    let states: std::collections::BTreeMap<String, StepState> = [(
        "impl".to_owned(),
        StepState::Done {
            peer: "alice".into(),
            output: "did it".into(),
            evidence: Some(evidence.sign("did it", &alice)),
            verified: true,
            patch: None,
            model: None,
            note: None,
        },
    )]
    .into_iter()
    .collect();
    let started = proofkin::runs::unix_now() - 60;
    let mut run = proofkin::runs::RunRecord::new(
        "boss",
        &boss.public().to_string(),
        text,
        &plan,
        &states,
        started,
    );
    run.id = "run-1".into();
    run.peer_ids
        .insert("alice".into(), alice.public().to_string());
    run.save(&profile.runs_dir()).unwrap();

    let mut config = AgentConfig::new("boss", boss);
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile,
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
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
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();
    let host = format!("127.0.0.1:{port}");

    let details = request(port, "GET", "/api/runs/run-1", &host, Some(token), None)
        .await
        .json();
    assert_eq!(
        details["pull_requests"],
        serde_json::json!([{
            "step": "impl",
            "peer": "alice",
            "folder": "shop",
            "branch": "p2p/boss/1-1",
            "commit": "c0ffeec0ffee",
            "title": "Add CSV export to the report page",
            "why": "alice isn't connected",
            "approval": false,
        }])
    );
    let post = |path: &'static str, body: &'static str| {
        let (host, token) = (host.clone(), token.to_owned());
        async move { request(port, "POST", path, &host, Some(&token), Some(body)).await }
    };
    for (body, why) in [
        (
            r#"{"step":"impl"}"#,
            "alice isn't connected: its agent holds the clone of 'shop' with the work",
        ),
        (
            r#"{"step":"nope"}"#,
            "step nope of run run-1 has no work to open a pull request with",
        ),
        (
            r#"{"step":"impl","reviewers":"me none"}"#,
            "reviewers=none asks no one",
        ),
    ] {
        let refused = post("/api/runs/run-1/pull-request", body).await;
        assert_eq!(refused.status, 400, "{body}: {}", refused.body);
        assert!(refused.body.contains(why), "{body}: {}", refused.body);
    }
    assert_eq!(
        post("/api/runs/missing/pull-request", r#"{"step":"impl"}"#)
            .await
            .status,
        404
    );

    agent.shutdown().await;
}

#[tokio::test]
async fn ui_cancels_running_tasks_and_shows_the_audit_log() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "solo").unwrap();
    // Two entries a peer left in this profile's audit log.
    let log = AuditLog::new(profile.audit_path());
    let peer = SecretKey::generate().public();
    let task = LlmTask::new(Provider::Copilot, "private prompt text");
    let started = std::time::SystemTime::now();
    log.record(&AuditEntry::new(
        "bob",
        &peer,
        1,
        &task,
        Some(Access::ReadOnly),
        &Ok("x".into()),
        started,
    ));
    log.record(&AuditEntry::new(
        "bob",
        &peer,
        2,
        &task,
        None,
        &Err(anyhow::anyhow!("not allowed")),
        started,
    ));

    let mut config = AgentConfig::new("solo", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let executor: Arc<dyn Executor> = Arc::new(Echo);
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile,
        network: Network::Local,
        serving: true,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
        providers: vec![Provider::Copilot],
        accounts: Vec::new(),
        workers: None,
    };
    let server = ui::start(
        agent.clone(),
        events,
        info,
        Some(executor),
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();
    let host = format!("127.0.0.1:{port}");

    // Cancel a running task.
    let hang = r#"{"provider":"copilot","prompt":"hang","target":"local"}"#;
    let created = request(port, "POST", "/api/tasks", &host, Some(token), Some(hang)).await;
    assert_eq!(created.status, 200, "{}", created.body);
    let id = created.json()["id"].as_u64().unwrap();
    let path = format!("/api/tasks/{id}");
    assert_eq!(
        request(port, "DELETE", &path, &host, None, None)
            .await
            .status,
        401
    );
    let cancelled = request(port, "DELETE", &path, &host, Some(token), None).await;
    assert_eq!(cancelled.status, 200, "{}", cancelled.body);
    let state = request(port, "GET", "/api/state", &host, Some(token), None)
        .await
        .json();
    assert_eq!(state["tasks"][0]["status"], "cancelled");
    let again = request(port, "DELETE", &path, &host, Some(token), None).await;
    assert_eq!(again.status, 409, "a finished task can't be cancelled");

    // The audit log, newest first, only with the token, never with prompts.
    assert_eq!(
        request(port, "GET", "/api/audit", &host, None, None)
            .await
            .status,
        401
    );
    let audit = request(port, "GET", "/api/audit", &host, Some(token), None).await;
    assert_eq!(audit.status, 200);
    let body = audit.json();
    assert_eq!(body["enabled"], true);
    assert_eq!(body["entries"][0]["outcome"], "refused");
    assert_eq!(body["entries"][1]["outcome"], "done");
    assert!(!audit.body.contains("private prompt text"));

    agent.shutdown().await;
}

#[tokio::test]
async fn the_page_and_its_assets_match_the_agents_version() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, link) = solo_ui(home.path()).await;
    let host = format!("127.0.0.1:{port}");
    let session = new_ui_session(port, &link).await;
    let state = request(port, "GET", "/api/state", &host, Some(&session), None).await;
    let version = env!("CARGO_PKG_VERSION");
    assert_eq!(state.status, 200);
    assert_eq!(state.json()["me"]["version"], version);

    let page = request(port, "GET", "/", &host, None, None).await;
    assert_eq!(page.status, 200);
    assert!(page.headers.contains("cache-control: no-store"));
    let meta = format!(r#"<meta name="proofkin-version" content="{version}">"#);
    assert!(page.body.contains(&meta));
    assert!(page.body.contains(r#"id="update-banner" hidden>"#));
    assert!(page.body.contains(r#"id="update-message" role="status">"#));
    assert!(page.body.contains(r#"id="update-reload">Reload</button>"#));
    let app = format!("/app.js?v={version}");
    let script_tag = format!(r#"<script src="{app}" defer>"#);
    assert!(page.body.contains(&script_tag));
    let script = request(port, "GET", &app, &host, None, None).await;
    assert_eq!(script.status, 200);
    assert!(script.headers.contains("cache-control: no-store"));
    assert!(script.body.contains("function checkUiUpdate("));
    agent.shutdown().await;
}

/// Starts the web UI of profile `solo` in `home`, running its tasks with [`Echo`]:
/// its agent, port and access token.
async fn solo_ui(home: &std::path::Path) -> (Agent, u16, String) {
    ui_of(home, "solo").await
}

/// Starts the web UI of profile `name` in `home`, running its tasks with [`Echo`]:
/// its agent, port and access token.
async fn ui_of(home: &std::path::Path, name: &str) -> (Agent, u16, String) {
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
    let server = ui::start(
        agent.clone(),
        events,
        info,
        Some(Arc::new(Echo)),
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    (agent, port.parse().unwrap(), token.to_owned())
}

// Unix only: on Windows, listening on every address can ask the user about the firewall.
#[cfg(unix)]
#[tokio::test]
async fn a_web_ui_listening_beyond_loopback_passes_its_health_check_and_refuses_the_api_without_a_token()
 {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    profile.add_ui_host("proofkin.test", true).unwrap();
    let profile = profile.reload().unwrap();
    let mut config = AgentConfig::new("boss", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile,
        network: Network::Local,
        serving: true,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
        providers: vec![Provider::Copilot],
        accounts: Vec::new(),
        workers: None,
    };
    // As the container image starts it: --ui-listen 0.0.0.0, behind its reverse proxy.
    let server = ui::start(
        agent.clone(),
        events,
        info,
        None,
        "0.0.0.0:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();
    let local = format!("127.0.0.1:{port}");

    ui::check_health(port).await.unwrap();
    let anonymous = request(port, "GET", "/api/state", &local, None, None).await;
    assert_eq!(anonymous.status, 401, "{}", anonymous.body);
    let proxied = [
        ("X-Forwarded-For", "203.0.113.7"),
        ("X-Forwarded-Proto", "https"),
        ("X-Forwarded-Host", "proofkin.test"),
    ];
    let anonymous = request_with(
        port,
        "GET",
        "/api/state",
        "proofkin.test",
        None,
        None,
        &proxied,
    )
    .await;
    assert_eq!(anonymous.status, 401, "{}", anonymous.body);
    // A proxied request is never this computer's, even at 127.0.0.1.
    let spoofed = request_with(
        port,
        "GET",
        "/api/state",
        &local,
        Some(token),
        None,
        &proxied,
    )
    .await;
    assert_eq!(spoofed.status, 403, "{}", spoofed.body);
    let signed = request(port, "GET", "/api/state", &local, Some(token), None).await;
    assert_eq!(signed.status, 200, "{}", signed.body);

    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let closed_port = closed.local_addr().unwrap().port();
    drop(closed);
    let error = ui::check_health(closed_port).await.unwrap_err().to_string();
    assert!(
        error.contains(&format!("doesn't answer at 127.0.0.1:{closed_port}")),
        "{error}"
    );
    agent.shutdown().await;
}

#[tokio::test]
async fn every_factory_get_route_has_p95_under_two_seconds_on_a_populated_store() {
    use std::collections::BTreeSet;
    use std::time::Instant;

    use proofkin::factory::blueprint::{Catalog, from_value};
    use proofkin::factory::release::{Asked, ReleaseState};
    use proofkin::factory::store::{Draft, Provenance};
    use proofkin::factory::{FactoryStore, build, release, templates};

    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("boss");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("profile.json"), r#"{"codex":{"source":"login"}}"#).unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let store = FactoryStore::of(&profile);
    let key = SecretKey::generate();
    let names = ["review-a", "review-b", "review-c", "review-d"];
    let catalog = Catalog {
        providers: [Provider::Codex].into(),
        ..Catalog::default()
    };
    let mut latest = Vec::new();
    for name in names {
        let mut blueprint = templates::instantiate("code-reviewer", name, &catalog).unwrap();
        blueprint["approvers"] = json!([]);
        for revision in 0..2 {
            blueprint["instructions"] = json!(format!(
                "Review the change and cite lines. Revision {revision}."
            ));
            let draft = Draft {
                blueprint: blueprint.clone(),
                provenance: Provenance {
                    source: "template".into(),
                    template: Some("code-reviewer".into()),
                    at: "2026-11-24T09:00:00Z".into(),
                    ..Provenance::default()
                },
                tries: 0,
            };
            store.save_draft(name, &draft, "boss", "drafted").unwrap();
            let bp = from_value(&blueprint).unwrap();
            let build = build::build(&bp, &profile.skills()).unwrap();
            store.save_build(&build).unwrap();
            let evaluation = factory_fixture::passed(&store, &bp, &build.hash, &key, revision);
            let release = release::request(
                &store,
                "boss",
                &key,
                name,
                &Asked {
                    evaluation: evaluation.id.clone(),
                    version: Some(format!("1.0.{revision}")),
                    note: None,
                    by: "boss".into(),
                    dir: None,
                    commit: None,
                },
            )
            .unwrap();
            assert_eq!(release.state, ReleaseState::Released);
            if revision == 1 {
                latest.push(evaluation.id);
            }
        }
    }

    let (agent, port, token) = ui_of(home.path(), "boss").await;
    let host = format!("127.0.0.1:{port}");
    let routes = [
        "/api/factory/templates",
        "/api/factory/drafts/{name}",
        "/api/factory/agents",
        "/api/factory/agents/{name}",
        "/api/factory/evaluations/{id}",
        "/api/factory/agents/{name}/releases/{version}",
        "/api/factory/agents/{name}/metrics",
        "/api/factory/catalog",
    ];
    let spec = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("docs/agent-factory/spec/openapi.json");
    let contract: Value = serde_json::from_slice(&std::fs::read(spec).unwrap()).unwrap();
    let gets: BTreeSet<_> = contract["paths"]
        .as_object()
        .unwrap()
        .iter()
        .filter(|(_, methods)| methods.get("get").is_some())
        .map(|(path, _)| path.as_str())
        .collect();
    assert_eq!(BTreeSet::from(routes), gets, "time every factory GET");

    // Warm up each route once, then take 40 sequential samples per route on loopback.
    // Fixture setup and JSON assertions are outside the measured interval.
    const SAMPLES: usize = 40;
    for route in routes {
        let mut samples = Vec::with_capacity(SAMPLES);
        for i in 0..=SAMPLES {
            let index = i % names.len();
            let path = route
                .replace("{name}", names[index])
                .replace("{version}", "1.0.1")
                .replace("{id}", &latest[index]);
            let start = Instant::now();
            let response = tokio::time::timeout(
                Duration::from_secs(10),
                request(port, "GET", &path, &host, Some(&token), None),
            )
            .await
            .unwrap_or_else(|_| panic!("GET {path} timed out"));
            let elapsed = start.elapsed();
            assert_eq!(response.status, 200, "GET {path}: {}", response.body);
            if i == 0 {
                let result = response.json();
                match route {
                    "/api/factory/templates" => assert_eq!(
                        result["templates"].as_array().unwrap().len(),
                        templates::names().len()
                    ),
                    "/api/factory/drafts/{name}" => {
                        assert_eq!(result["blueprint"]["name"], names[index]);
                    }
                    "/api/factory/agents" => {
                        assert_eq!(result["agents"].as_array().unwrap().len(), names.len());
                    }
                    "/api/factory/agents/{name}" => {
                        assert_eq!(result["releases"].as_array().unwrap().len(), 2);
                        assert_eq!(result["evaluations"].as_array().unwrap().len(), 2);
                        assert_eq!(result["releases"][0]["state"], "released");
                    }
                    "/api/factory/evaluations/{id}" => assert_eq!(result["verified"], true),
                    "/api/factory/agents/{name}/releases/{version}" => {
                        assert_eq!(result["version"], "1.0.1");
                        assert_eq!(result["state"], "released");
                    }
                    "/api/factory/agents/{name}/metrics" => {
                        assert_eq!(result["agent"], names[index]);
                    }
                    "/api/factory/catalog" => assert!(result["entries"].is_array()),
                    _ => unreachable!("unaccounted route: {route}"),
                }
            } else {
                samples.push(elapsed);
            }
        }
        samples.sort_unstable();
        let p95 = samples[(samples.len() * 95).div_ceil(100) - 1];
        assert!(
            p95 < Duration::from_secs(2),
            "GET {route}: p95 {p95:?} (budget: under 2s)"
        );
    }
    agent.shutdown().await;
}

async fn new_ui_session(port: u16, link: &str) -> String {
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

#[tokio::test]
async fn ui_session_exchange_needs_the_current_link_and_keeps_only_a_private_hash() {
    use sha2::{Digest, Sha256};

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "solo").unwrap();
    let (agent, port, link) = solo_ui(home.path()).await;
    let host = format!("127.0.0.1:{port}");
    let path = profile.dir.join("ui-sessions.json");
    let wrong = if link.starts_with('0') { "1" } else { "0" }.repeat(32);
    for token in [None, Some(wrong.as_str())] {
        let res = request(port, "POST", "/api/session", &host, token, None).await;
        assert_eq!(res.status, 401);
        assert!(res.json()["error"].is_string());
    }
    let foreign = request(
        port,
        "POST",
        "/api/session",
        "evil.example:80",
        Some(&link),
        None,
    )
    .await;
    assert_eq!(foreign.status, 403);
    assert!(!path.exists());

    let session = new_ui_session(port, &link).await;
    let refused = request(port, "POST", "/api/session", &host, Some(&session), None).await;
    assert_eq!(refused.status, 401, "a session cannot mint another session");
    let hash = data_encoding::HEXLOWER.encode(&Sha256::digest(session.as_bytes()));
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(!saved.contains(&session) && !saved.contains(&link));
    let file: Value = serde_json::from_str(&saved).unwrap();
    let entries = file.as_array().unwrap();
    assert_eq!(entries.len(), 1);
    let entry = entries[0].as_object().unwrap();
    assert_eq!(entry.len(), 3);
    assert_eq!(entry["sha256"], hash);
    assert!(entry["created_ns"].as_u64().unwrap() > 0);
    assert_eq!(entry["created_ns"], entry["last_used_ns"]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let from_disk = request(port, "GET", "/api/state", &host, Some(&hash), None).await;
    assert_eq!(from_disk.status, 401, "the hash is not a bearer token");
    for path in ["/api/state", "/api/audit"] {
        let res = request(port, "GET", path, &host, Some(&session), None).await;
        assert_eq!(res.status, 200);
        assert!(!res.body.contains(&session) && !res.body.contains(&hash));
    }
    agent.shutdown().await;
}

#[tokio::test]
async fn ui_sessions_expire_after_seven_days_unused_and_save_uses_at_most_hourly() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "solo").unwrap();
    let (agent, port, link) = solo_ui(home.path()).await;
    let host = format!("127.0.0.1:{port}");
    let path = profile.dir.join("ui-sessions.json");
    let session = new_ui_session(port, &link).await;
    let state =
        async |token: &str| request(port, "GET", "/api/state", &host, Some(token), None).await;
    let set_age = |seconds: u64| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let used = u64::try_from(nanos).unwrap() - seconds * 1_000_000_000;
        let mut file: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        file[0]["created_ns"] = json!(used);
        file[0]["last_used_ns"] = json!(used);
        let saved = file.to_string();
        std::fs::write(&path, &saved).unwrap();
        saved
    };
    let unknown = "0".repeat(64);
    assert_eq!(state(&unknown).await.status, 401);

    let saved = set_age(59 * 60);
    assert_eq!(state(&session).await.status, 200);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
    let saved = set_age(60 * 60);
    assert_eq!(state(&session).await.status, 200);
    let updated = std::fs::read_to_string(&path).unwrap();
    let before: Value = serde_json::from_str(&saved).unwrap();
    let after: Value = serde_json::from_str(&updated).unwrap();
    assert_eq!(after[0]["created_ns"], before[0]["created_ns"]);
    assert!(
        after[0]["last_used_ns"].as_u64().unwrap() > before[0]["last_used_ns"].as_u64().unwrap()
    );
    assert_eq!(state(&session).await.status, 200);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), updated);

    let week = 7 * 24 * 60 * 60;
    set_age(week - 60);
    assert_eq!(state(&session).await.status, 200);
    let saved = set_age(week);
    assert_eq!(state(&session).await.status, 401);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), saved, "no revival");
    agent.shutdown().await;
}

#[tokio::test]
async fn the_twenty_first_ui_session_evicts_the_least_recently_used_not_the_oldest() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "solo").unwrap();
    let (agent, port, link) = solo_ui(home.path()).await;
    let host = format!("127.0.0.1:{port}");
    let state =
        async |token: &str| request(port, "GET", "/api/state", &host, Some(token), None).await;
    let mut sessions = Vec::new();
    for _ in 0..20 {
        sessions.push(new_ui_session(port, &link).await);
    }
    // Even a use within the hour (not saved to disk) changes the eviction order.
    assert_eq!(state(&sessions[0]).await.status, 200);
    sessions.push(new_ui_session(port, &link).await);
    let saved: Value =
        serde_json::from_slice(&std::fs::read(profile.dir.join("ui-sessions.json")).unwrap())
            .unwrap();
    assert_eq!(saved.as_array().unwrap().len(), 20);
    for (index, token) in sessions.iter().enumerate() {
        assert_eq!(
            state(token).await.status,
            if index == 1 { 401 } else { 200 }
        );
    }
    agent.shutdown().await;
}

/// Waits until the profile's `tasks.json` keeps `want` (each task's "id:status").
async fn wait_kept(path: &std::path::Path, want: &str) {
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

/// The task list outlives a restart: finished tasks come back as they were (long
/// outputs cut), one the agent stopped in the middle comes back cancelled saying
/// why, ids go on, and the finished ones can be cleared.
#[tokio::test]
async fn tasks_outlive_a_restart_and_finished_ones_can_be_cleared() {
    let home = tempfile::tempdir().unwrap();
    let kept = Profile::open_in(home.path(), "solo").unwrap().tasks_path();
    let (agent, port, token) = solo_ui(home.path()).await;
    let host = format!("127.0.0.1:{port}");
    let long = serde_json::json!({
        "provider": "copilot", "prompt": "é".repeat(33_000), "target": "local",
    })
    .to_string();
    let hang = r#"{"provider":"copilot","prompt":"hang","target":"local"}"#;
    let first = request(port, "POST", "/api/tasks", &host, Some(&token), Some(&long)).await;
    assert_eq!(first.status, 200, "{}", first.body);
    let second = request(port, "POST", "/api/tasks", &host, Some(&token), Some(hang)).await;
    assert_eq!(second.json()["id"], 2);
    wait_kept(&kept, "1:done 2:running").await;
    agent.shutdown().await;
    // Two agents of one profile never run at once: let this one's last save land.
    tokio::time::sleep(Duration::from_millis(1500)).await;

    let (agent, port, token) = solo_ui(home.path()).await;
    let host = format!("127.0.0.1:{port}");
    let state = request(port, "GET", "/api/state", &host, Some(&token), None)
        .await
        .json();
    let tasks = state["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 2);
    assert_eq!(tasks[0]["status"], "done");
    let output = tasks[0]["output"].as_str().unwrap();
    assert!(output.starts_with("echo: éé"));
    assert!(output.ends_with("characters are kept after a restart)"));
    assert_eq!(
        output.chars().filter(|c| *c == 'é').count(),
        32_000 - "echo: ".len()
    );
    assert_eq!(tasks[1]["status"], "cancelled");
    assert_eq!(
        tasks[1]["output"],
        "The agent stopped before this finished."
    );
    assert!(tasks[1]["finished_ms"].is_null(), "{}", tasks[1]);
    assert!(
        state["feed"].as_array().unwrap().iter().any(|f| f["text"]
            .as_str()
            .is_some_and(|t| t.starts_with("1 task was cancelled because the agent stopped"))),
        "{}",
        state["feed"]
    );
    // Kept as cancelled from now on, so the next restart doesn't report it again.
    wait_kept(&kept, "1:done 2:cancelled").await;

    let again = r#"{"provider":"copilot","prompt":"again","target":"local"}"#;
    let third = request(port, "POST", "/api/tasks", &host, Some(&token), Some(again)).await;
    assert_eq!(third.json()["id"], 3, "ids go on");
    wait_kept(&kept, "1:done 2:cancelled 3:done").await;
    let fourth = request(port, "POST", "/api/tasks", &host, Some(&token), Some(hang)).await;
    assert_eq!(fourth.json()["id"], 4);

    // Clearing lets the finished tasks go; the running one stays.
    assert_eq!(
        request(port, "DELETE", "/api/tasks", &host, None, None)
            .await
            .status,
        401
    );
    let cleared = request(port, "DELETE", "/api/tasks", &host, Some(&token), None).await;
    assert_eq!(cleared.status, 200, "{}", cleared.body);
    assert_eq!(cleared.json()["cleared"], 3);
    assert_eq!(cleared.json()["tasks"][0]["id"], 4, "what is left");
    let state = request(port, "GET", "/api/state", &host, Some(&token), None)
        .await
        .json();
    assert_eq!(state["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(state["tasks"][0]["id"], 4);
    wait_kept(&kept, "4:running").await;
    agent.shutdown().await;
}

/// The tasks of `page`'s list, by ID, with their status.
async fn task_statuses(page: &ChatPage) -> Vec<(u64, String)> {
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
async fn task_ids(page: &ChatPage) -> Vec<u64> {
    task_statuses(page)
        .await
        .into_iter()
        .map(|(id, _)| id)
        .collect()
}

/// Waits until task `id` of `page` is `want`.
async fn wait_status(page: &ChatPage, id: u64, want: &str) {
    let reached = tokio::time::timeout(wait(), async {
        loop {
            let now = task_statuses(page).await;
            if now.iter().any(|(t, status)| *t == id && status == want) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(
        reached.is_ok(),
        "task #{id} isn't {want}: {:?}",
        task_statuses(page).await
    );
}

/// Runs `prompt` on `page`'s agent with [`Echo`]: its task ID.
async fn run_echo_task(page: &ChatPage, prompt: &str) -> u64 {
    let body = json!({ "provider": "copilot", "prompt": prompt, "target": "local" });
    let started = page.call("POST", "/api/tasks", Some(body)).await;
    assert_eq!(started.status, 200, "{}", started.body);
    started.json()["id"].as_u64().unwrap()
}

/// Starts plan `text` on `page` (no retrospective): its plan ID and its steps' task IDs.
async fn start_plan_on(page: &ChatPage, text: &str) -> Value {
    let text = format!("retro: off\n{text}");
    let started = page
        .call("POST", "/api/plans", Some(json!({ "text": text })))
        .await;
    assert_eq!(started.status, 200, "{}", started.body);
    started.json()
}

/// Approves the open sign-off `approval` of `page`.
async fn approve_signoff(page: &ChatPage, approval: &str) {
    let answer = page
        .call("POST", approval, Some(json!({ "approved": true })))
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
}

/// Sends `DELETE /api/tasks` to `page` with `body` as it is.
async fn delete_tasks(page: &ChatPage, body: &str) -> Response {
    request(
        page.port,
        "DELETE",
        "/api/tasks",
        &page.host,
        Some(&page.token),
        Some(body),
    )
    .await
}

/// `DELETE /api/tasks` with a list of plans and tasks clears only those, a plan with all
/// its steps, and the rest stay. It refuses, clearing nothing, a list that names nothing,
/// a plan or task it doesn't have, a plan's step, or one that hasn't finished. Without a
/// list it still clears every finished one that didn't fail (a going plan keeps its steps).
#[tokio::test]
async fn delete_tasks_with_ids_clears_only_those_finished_and_refuses_the_rest() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (page, server) = signoff_page_with_executor(profile, None, Some(Arc::new(Echo))).await;

    // Tasks on their own: two done, one cancelled, one running.
    let one = run_echo_task(&page, "one").await;
    let two = run_echo_task(&page, "two").await;
    let cancelled = run_echo_task(&page, "hang").await;
    let running = run_echo_task(&page, "hang").await;
    wait_status(&page, one, "done").await;
    wait_status(&page, two, "done").await;
    let cancel = page
        .call("DELETE", &format!("/api/tasks/{cancelled}"), None)
        .await;
    assert_eq!(cancel.status, 200, "{}", cancel.body);
    wait_status(&page, cancelled, "cancelled").await;
    wait_status(&page, running, "running").await;
    // A plan that ended, and one that goes on with its first step done.
    let ended = start_plan_on(&page, "ok approve @me Ship it?").await;
    approve_signoff(&page, &open_signoff(&page).await).await;
    let ended_step = ended["steps"]["ok"].as_u64().unwrap();
    wait_status(&page, ended_step, "done").await;
    let going = start_plan_on(
        &page,
        "first approve @me First?\nsecond after first approve @me Second?",
    )
    .await;
    let first = open_signoff(&page).await;
    approve_signoff(&page, &first).await;
    assert_ne!(open_signoff(&page).await, first);
    let first_step = going["steps"]["first"].as_u64().unwrap();
    let second_step = going["steps"]["second"].as_u64().unwrap();
    wait_status(&page, first_step, "done").await;
    let ended = ended["plan"].as_u64().unwrap();
    let going = going["plan"].as_u64().unwrap();
    let all = task_ids(&page).await;
    assert_eq!(all.len(), 7, "{:?}", task_statuses(&page).await);

    let unauthorized = request(
        page.port,
        "DELETE",
        "/api/tasks",
        &page.host,
        None,
        Some(r#"{"tasks":[1]}"#),
    )
    .await;
    assert_eq!(unauthorized.status, 401);
    for body in [r#"{"runs":["r1"]}"#, "not json", r#"{"tasks":"all"}"#] {
        let answer = delete_tasks(&page, body).await;
        assert_eq!(answer.status, 400, "{body}: {}", answer.body);
        let error = answer.json()["error"].as_str().unwrap().to_owned();
        assert!(
            error.starts_with("the plans and tasks to clear: "),
            "{error}"
        );
    }
    let refusals = [
        (
            json!({ "plans": [], "tasks": [] }),
            400,
            "name the plans and tasks to clear".to_owned(),
        ),
        (
            json!({ "tasks": [one, 999] }),
            404,
            "there is no task #999 in the task list".to_owned(),
        ),
        (
            json!({ "plans": [999] }),
            404,
            "there is no plan 999 in the task list".to_owned(),
        ),
        (
            json!({ "tasks": [first_step] }),
            400,
            format!("task #{first_step} is a step of plan {going}: clear the plan"),
        ),
        (
            json!({ "tasks": [one, running] }),
            409,
            format!(
                "task #{running} hasn't finished: only finished plans and tasks can be cleared"
            ),
        ),
        (
            json!({ "plans": [ended, going], "tasks": [running] }),
            409,
            format!(
                "plan {going}, task #{running} haven't finished: only finished plans and \
                 tasks can be cleared"
            ),
        ),
    ];
    for (body, status, error) in refusals {
        let answer = delete_tasks(&page, &body.to_string()).await;
        assert_eq!(answer.status, status, "{body}: {}", answer.body);
        assert_eq!(answer.json()["error"], error, "{body}");
    }
    assert_eq!(task_ids(&page).await, all, "a refused list clears nothing");

    // The ended plan, with its step, and the chosen tasks go; the rest stay.
    let body = json!({ "plans": [ended], "tasks": [cancelled, one] }).to_string();
    let cleared = delete_tasks(&page, &body).await;
    assert_eq!(cleared.status, 200, "{}", cleared.body);
    assert_eq!(cleared.json()["cleared"], 3);
    let mut left: Vec<u64> = cleared.json()["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_u64().unwrap())
        .collect();
    left.sort();
    let mut want = vec![two, running, first_step, second_step];
    want.sort();
    assert_eq!(left, want, "what is left");
    assert_eq!(task_ids(&page).await, want);

    // Without a list, every finished one goes but the going plan's done step.
    let rest = page.call("DELETE", "/api/tasks", None).await;
    assert_eq!(rest.status, 200, "{}", rest.body);
    assert_eq!(rest.json()["cleared"], 1);
    let mut want = vec![running, first_step, second_step];
    want.sort();
    assert_eq!(task_ids(&page).await, want);
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

/// Runs the tasks it is given like [`Echo`], holding those whose prompt has a gate until
/// it opens; it notes each task as it starts and ends, and each one stopped before it ended.
struct Gated {
    gates: std::collections::HashMap<String, Arc<tokio::sync::Semaphore>>,
    started: std::sync::Mutex<Vec<String>>,
    ended: std::sync::Mutex<Vec<String>>,
    stopped: std::sync::Mutex<Vec<String>>,
}

/// Notes a task's prompt in `stopped` when its work is dropped before it ends.
struct NoteStop<'a>(&'a std::sync::Mutex<Vec<String>>, Option<String>);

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

/// A plan run goes on after its agent restarts: a step that ended before keeps its
/// result, one its peer finished while the agent was away gets the result the peer kept,
/// one still running is waited for again (neither runs twice), a sign-off is asked
/// again, and the steps after them run. The run is saved once, as the same run; task ids
/// go on; nothing is kept for a restart once it has ended.
#[tokio::test]
async fn a_plan_goes_on_after_its_agent_restarts() {
    let home = tempfile::tempdir().unwrap();
    let (boss_key, worker_key) = (SecretKey::generate(), SecretKey::generate());
    let trust = |name: &str, key: &SecretKey, delegate: bool| TrustedPeer {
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
    };
    let gate = || Arc::new(tokio::sync::Semaphore::new(0));
    let (early, mid, late) = (gate(), gate(), gate());
    let worked = Arc::new(Gated {
        gates: [
            ("early".to_owned(), early.clone()),
            ("mid".to_owned(), mid.clone()),
            ("late".to_owned(), late.clone()),
        ]
        .into(),
        started: Default::default(),
        ended: Default::default(),
        stopped: Default::default(),
    });
    let mut worker = AgentConfig::new("worker", worker_key.clone());
    worker.network = Network::Local;
    worker.bind = Some("127.0.0.1:0".parse().unwrap());
    worker.trust.allow(trust("boss", &boss_key, true));
    worker.executor = Some(worked.clone());
    worker.shares = ShareStore::with_data(home.path().join("data"));
    let (worker, _we) = Agent::bind(worker).await.unwrap();

    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let in_progress = profile.runs_in_progress_dir();
    // The boss, and the same boss again after a restart (its key and profile).
    let start_boss = || {
        let (key, home, worker_key, worker) = (
            boss_key.clone(),
            home.path().to_owned(),
            worker_key.clone(),
            worker.clone(),
        );
        async move {
            let profile = Profile::open_in(&home, "boss").unwrap();
            let mut config = AgentConfig::new("boss", key);
            config.network = Network::Local;
            config.bind = Some("127.0.0.1:0".parse().unwrap());
            config.trust.allow(trust("worker", &worker_key, false));
            config.task_ids = Some(profile.task_ids_path());
            // Its runs' steps never give up on the worker in this test: a boss that
            // stopped has no run going on.
            config.task_grace = Duration::from_secs(3600);
            let (boss, events) = Agent::bind(config).await.unwrap();
            let info = UiInfo {
                profile,
                network: Network::Local,
                serving: false,
                access: Access::ReadOnly,
                workspace: home.clone(),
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
            // After a restart the peers connect again; the run waits for them.
            boss.connect(worker.addr()).await.unwrap();
            let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
            let (port, token) = rest.split_once("/#t=").unwrap();
            (boss, port.parse::<u16>().unwrap(), token.to_owned())
        }
    };
    let state = |port: u16, token: String| async move {
        let host = format!("127.0.0.1:{port}");
        request(port, "GET", "/api/state", &host, Some(&token), None)
            .await
            .json()
    };
    let until = |what: &'static str, mut done: Box<dyn FnMut() -> bool + Send>| async move {
        tokio::time::timeout(wait(), async {
            while !done() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{what}"));
    };
    let kept = || {
        std::fs::read_dir(&in_progress)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| std::fs::read(e.path()).ok())
            .filter_map(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .collect::<Vec<_>>()
    };

    let (boss, port, token) = start_boss().await;
    let host = format!("127.0.0.1:{port}");
    while boss.peers().is_empty() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let text = serde_json::json!({ "text": "early @worker early\nmid @worker mid\nlate @worker late\nok after early approve @me Sign it\nlast after ok,mid,late @worker last" });
    let started = request(
        port,
        "POST",
        "/api/plans",
        &host,
        Some(&token),
        Some(&text.to_string()),
    )
    .await;
    assert_eq!(started.status, 200, "{}", started.body);
    let ran = worked.clone();
    let (p, t) = (port, token.clone());
    // Two run at once on the worker: `late` waits for a slot.
    if tokio::time::timeout(wait(), async {
        while ran.started.lock().unwrap().len() < 2 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .is_err()
    {
        let tasks = state(p, t).await["tasks"].clone();
        panic!(
            "the first steps didn't start: {:?}\n{tasks}",
            worked.started.lock().unwrap(),
        );
    }
    // `early` ends: `late` gets its slot, and the sign-off after it is asked for.
    early.add_permits(1);
    let (p, t, ran) = (port, token.clone(), worked.clone());
    tokio::time::timeout(wait(), async {
        while state(p, t.clone()).await["approvals"]
            .as_array()
            .is_none_or(|a| a.is_empty())
            || !ran.started.lock().unwrap().contains(&"late".to_owned())
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("late started and the sign-off asked for");
    // Kept for a restart: the step that ended, and the work it waits for.
    let file = kept().pop().expect("the run is kept while it goes");
    assert_eq!(file["finished"]["early"]["status"], "done");
    for step in ["mid", "late", "ok"] {
        assert!(file["sent"][step]["task_id"].as_u64().is_some(), "{file}");
    }
    assert_eq!(file["sent"]["ok"]["kind"], "approval");
    assert_eq!(file["sent"]["mid"]["task"]["prompt"], "mid");
    let run_id = file["run_id"].as_str().unwrap().to_owned();
    let late_id = file["sent"]["late"]["task_id"].as_u64().unwrap();

    // The boss stops; `mid` ends while it is away.
    boss.shutdown().await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    mid.add_permits(1);
    let ran = worked.clone();
    until(
        "mid ended while the boss was away",
        Box::new(move || ran.ended.lock().unwrap().contains(&"mid".to_owned())),
    )
    .await;

    let (boss, port, token) = start_boss().await;
    let host = format!("127.0.0.1:{port}");
    let now = state(port, token.clone()).await;
    let feed = now["feed"].to_string();
    assert!(
        feed.contains(&format!(
            "Plan run {run_id} goes on after the restart: 1 of 5 steps had ended"
        )),
        "{feed}"
    );
    assert!(
        !feed.contains("cancelled because the agent stopped"),
        "{feed}"
    );
    let status = |state: &Value, step: &str| {
        state["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["step"] == step)
            .map(|t| t["status"].as_str().unwrap().to_owned())
            .unwrap()
    };
    assert_eq!(status(&now, "early"), "done");
    assert_ne!(status(&now, "late"), "cancelled", "{now}");
    // The sign-off is asked for again.
    let (p, t) = (port, token.clone());
    let approval = tokio::time::timeout(wait(), async {
        loop {
            if let Some(a) = state(p, t.clone()).await["approvals"]
                .as_array()
                .and_then(|a| a.first().cloned())
            {
                return a;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("sign-off asked for again");
    let answer = request(
        port,
        "POST",
        &format!("/api/approvals/{}", approval["id"]),
        &host,
        Some(&token),
        Some(r#"{"approved":true,"note":"ok"}"#),
    )
    .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    late.add_permits(1);
    let (p, t) = (port, token.clone());
    let done = tokio::time::timeout(wait(), async {
        loop {
            let now = state(p, t.clone()).await;
            let tasks = now["tasks"].as_array().unwrap().clone();
            if tasks.iter().all(|t| t["status"] == "done")
                && tasks.iter().all(|t| t["run"].is_string())
            {
                return now;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the run ended");
    let tasks = done["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 5);
    assert!(
        tasks.iter().all(|t| t["run"] == run_id.as_str()),
        "the same run"
    );
    let find = |step: &str| tasks.iter().find(|t| t["step"] == step).unwrap().clone();
    assert_eq!(
        find("mid")["output"].as_str().unwrap().lines().next(),
        Some("echo: mid")
    );
    assert_eq!(
        find("late")["output"].as_str().unwrap().lines().next(),
        Some("echo: late")
    );
    // Each ran once: the worker gave the kept result, or went on with the task.
    let mut started = worked.started.lock().unwrap().clone();
    started.sort();
    assert_eq!(started.len(), 4, "{started:?}");
    for prompt in ["early", "mid", "late"] {
        assert_eq!(
            started.iter().filter(|p| *p == prompt).count(),
            1,
            "{prompt}"
        );
    }
    let runs = request(port, "GET", "/api/runs", &host, Some(&token), None)
        .await
        .json();
    assert_eq!(runs["runs"].as_array().unwrap().len(), 1, "saved once");
    assert_eq!(runs["runs"][0]["id"], run_id.as_str());
    assert!(kept().is_empty(), "nothing kept once it ended");
    // Ids went on from where they were: the step sent after the restart has a newer one.
    let next: u64 = std::fs::read_to_string(profile.task_ids_path())
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(next > late_id + 1, "{next} after {late_id}");
    boss.shutdown().await;
}

/// A worker running [`Gated`] tasks, and a boss with the web UI that sends it plans, for the
/// pause tests (#1035). The boss can stop and start again on the same profile. With a second
/// worker, `worker2`, steps move between them (#1309).
struct PauseRig {
    home: tempfile::TempDir,
    boss_key: SecretKey,
    worker_key: SecretKey,
    worker: Agent,
    _worker_events: tokio::sync::mpsc::UnboundedReceiver<proofkin::Event>,
    worked: Arc<Gated>,
    second: Option<SecondWorker>,
}

/// The second worker of a [`PauseRig`], `worker2`: it holds none of its tasks.
struct SecondWorker {
    key: SecretKey,
    agent: Agent,
    _events: tokio::sync::mpsc::UnboundedReceiver<proofkin::Event>,
    worked: Arc<Gated>,
}

/// A running boss of a [`PauseRig`].
struct PauseBoss {
    agent: Agent,
    port: u16,
    host: String,
    token: String,
}

fn pause_trust(name: &str, key: &SecretKey, delegate: bool) -> TrustedPeer {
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
    async fn new(gated: &[&str]) -> Self {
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
    async fn with_second(gated: &[&str]) -> Self {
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
    fn open(&self, prompt: &str, n: usize) {
        self.worked.gates[prompt].add_permits(n);
    }

    /// How many times the worker started a task whose own one-line prompt is `prompt`.
    /// Any context from earlier steps comes before that line.
    fn started(&self, prompt: &str) -> usize {
        let started = self.worked.started.lock().unwrap();
        started
            .iter()
            .filter(|p| p.lines().last() == Some(prompt))
            .count()
    }

    async fn until_started(&self, prompt: &str, times: usize) {
        tokio::time::timeout(wait(), async {
            while self.started(prompt) < times {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{prompt} didn't start {times} time(s)"));
    }

    /// Starts the boss (again), connected to the worker.
    async fn boss(&self) -> PauseBoss {
        let profile = Profile::open_in(self.home.path(), "boss").unwrap();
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
    fn kept(&self) -> Vec<Value> {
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
    async fn call(&self, method: &str, path: &str) -> Response {
        let body = (method == "POST").then_some("{}");
        request(self.port, method, path, &self.host, Some(&self.token), body).await
    }

    /// Starts plan `text`: its id.
    async fn plan(&self, text: &str) -> u64 {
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

    async fn steps(&self) -> Vec<Value> {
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
    async fn until(&self, what: &str, done: impl Fn(&[Value]) -> bool) -> Vec<Value> {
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
fn step_of<'a>(steps: &'a [Value], step: &str) -> &'a Value {
    steps
        .iter()
        .rfind(|t| t["step"] == step)
        .unwrap_or_else(|| panic!("no step {step} in {steps:#?}"))
}

fn status_of(steps: &[Value], step: &str) -> String {
    step_of(steps, step)["status"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

/// Pausing a plan (#1035): no step that hasn't started starts, the step already running
/// finishes, and each card says who paused it; resuming starts the next step.
#[tokio::test]
async fn a_paused_plan_starts_no_new_step_its_running_step_finishes_and_resume_starts_the_next() {
    let rig = PauseRig::new(&["first"]).await;
    let boss = rig.boss().await;
    let plan = boss
        .plan("first @worker first\nsecond after first @worker second")
        .await;
    rig.until_started("first", 1).await;

    let pause = format!("/api/plans/{plan}/pause");
    let paused = boss.call("POST", &pause).await;
    assert_eq!(paused.status, 200, "{}", paused.body);
    assert!(
        paused.json()["message"]
            .as_str()
            .unwrap()
            .contains("Paused plan")
    );
    let again = boss.call("POST", &pause).await;
    assert_eq!(again.status, 409, "{}", again.body);
    assert!(
        again.json()["error"]
            .as_str()
            .unwrap()
            .contains("already paused")
    );
    let unknown = boss.call("POST", "/api/plans/999999/pause").await;
    assert_eq!(unknown.status, 404, "{}", unknown.body);
    boss.until("each card says the plan is paused", |steps| {
        steps.len() == 2 && steps.iter().all(|t| t["paused"]["plan"]["by"] == "you")
    })
    .await;

    rig.open("first", 1);
    boss.until("the running step finished", |steps| {
        status_of(steps, "first") == "done"
    })
    .await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(rig.started("second"), 0, "a paused plan started a step");
    let steps = boss.steps().await;
    assert!(
        !["running", "done"].contains(&status_of(&steps, "second").as_str()),
        "{steps:#?}"
    );

    let resumed = boss
        .call("POST", &format!("/api/plans/{plan}/resume"))
        .await;
    assert_eq!(resumed.status, 200, "{}", resumed.body);
    let again = boss
        .call("POST", &format!("/api/plans/{plan}/resume"))
        .await;
    assert_eq!(again.status, 409, "{}", again.body);
    let steps = boss
        .until("the next step ran after resuming", |steps| {
            steps.iter().all(|t| t["status"] == "done")
        })
        .await;
    assert!(steps.iter().all(|t| t["paused"].is_null()), "{steps:#?}");
    assert_eq!(rig.started("second"), 1);
    boss.agent.shutdown().await;
}

/// Pausing a step (#1035): a waiting step is held, and only the steps after it wait while
/// the rest of the plan goes on; a running step is stopped, and resuming it sends it again.
#[tokio::test]
async fn a_held_step_blocks_only_the_steps_after_it_and_a_stopped_step_resumes() {
    let rig = PauseRig::new(&["gate", "long"]).await;
    let boss = rig.boss().await;
    let plan = boss
        .plan(
            "gate @worker gate\nheld after gate @worker held\nnext after held @worker next\n\
             other after gate @worker other\nlong @worker long",
        )
        .await;
    rig.until_started("gate", 1).await;
    rig.until_started("long", 1).await;

    let hold = boss
        .call("POST", &format!("/api/plans/{plan}/steps/held/pause"))
        .await;
    assert_eq!(hold.status, 200, "{}", hold.body);
    let unknown = boss
        .call("POST", &format!("/api/plans/{plan}/steps/nope/pause"))
        .await;
    assert_eq!(unknown.status, 404, "{}", unknown.body);
    rig.open("gate", 1);
    let steps = boss
        .until("the step not after the held one ran", |steps| {
            status_of(steps, "other") == "done"
        })
        .await;
    assert_eq!(step_of(&steps, "held")["paused"]["step"]["by"], "you");
    assert!(step_of(&steps, "other")["paused"].is_null());
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(rig.started("held"), 0, "a held step started");
    assert_eq!(rig.started("next"), 0, "a step after a held one started");

    // A running step is stopped: it waits again until resumed.
    let stop = boss
        .call("POST", &format!("/api/plans/{plan}/steps/long/pause"))
        .await;
    assert_eq!(stop.status, 200, "{}", stop.body);
    boss.until("the stopped step waits", |steps| {
        status_of(steps, "long") == "waiting"
            && step_of(steps, "long")["paused"]["step"].is_object()
    })
    .await;

    let resumed = boss
        .call("POST", &format!("/api/plans/{plan}/steps/held/resume"))
        .await;
    assert_eq!(resumed.status, 200, "{}", resumed.body);
    boss.until("the held step and the one after it ran", |steps| {
        status_of(steps, "held") == "done" && status_of(steps, "next") == "done"
    })
    .await;
    assert_eq!(status_of(&boss.steps().await, "long"), "waiting");
    assert_eq!(
        rig.started("long"),
        1,
        "a stopped step started again by itself"
    );

    let resumed = boss
        .call("POST", &format!("/api/plans/{plan}/steps/long/resume"))
        .await;
    assert_eq!(resumed.status, 200, "{}", resumed.body);
    rig.until_started("long", 2).await;
    rig.open("long", 2);
    let steps = boss
        .until("the plan ended", |steps| {
            steps.iter().all(|t| t["status"] == "done")
        })
        .await;
    assert_eq!(steps.len(), 5, "{steps:#?}");
    assert_eq!(rig.started("held"), 1);
    assert_eq!(rig.started("next"), 1);
    boss.agent.shutdown().await;
}

/// Move to… (#1050): the web UI moves a step that hasn't started to a peer or squad that can
/// run it, and its card shows where it goes; it refuses a place that can't, where it
/// already goes, and a step it doesn't know or of a plan that ended.
#[tokio::test]
async fn the_web_ui_moves_a_step_that_hasnt_started_and_refuses_one_that_cant_move() {
    let rig = PauseRig::new(&["gate"]).await;
    let boss = rig.boss().await;
    let plan = boss
        .plan("gate @worker gate\nlater after gate @worker later")
        .await;
    rig.until_started("gate", 1).await;
    let move_to = async |step: &str, to: &str| {
        let body = json!({ "to": to }).to_string();
        let path = format!("/api/plans/{plan}/steps/{step}/move");
        let answer = request(
            boss.port,
            "POST",
            &path,
            &boss.host,
            Some(&boss.token),
            Some(&body),
        )
        .await;
        let text = answer.json()["error"]
            .as_str()
            .or(answer.json()["message"].as_str())
            .unwrap_or_default()
            .to_owned();
        (answer.status, text)
    };
    assert_eq!(
        move_to("later", "@nobody").await,
        (400, "nobody is not connected".to_owned())
    );
    let (status, error) = move_to("later", "worker").await;
    assert_eq!(status, 400, "{error}");
    assert!(error.contains("@peer or #squad"), "{error}");
    assert_eq!(
        move_to("later", "@worker").await,
        (409, "step later already goes to @worker".to_owned())
    );
    assert_eq!(move_to("nope", "#any").await.0, 404);
    assert_eq!(
        move_to("later", "#any").await,
        (200, format!("Moved step later of plan {plan} to #any."))
    );
    boss.until("its card shows where it goes", |steps| {
        step_of(steps, "later")["target"] == "#any"
    })
    .await;
    assert_eq!(
        move_to("later", "#any").await,
        (409, "step later already goes to #any".to_owned())
    );

    rig.open("gate", 1);
    boss.until("the plan ended", |steps| {
        steps.iter().all(|t| t["status"] == "done")
    })
    .await;
    assert_eq!(rig.started("later"), 1);
    let (status, error) = move_to("later", "@worker").await;
    assert!(
        status == 404 || (status == 409 && error == "step later has already ended"),
        "{status} {error}"
    );
    boss.agent.shutdown().await;
}

/// Issue #1309: Move to… on a running step's card (`POST /api/plans/{id}/steps/{step}/move`)
/// stops it on its peer, whose model stops, and runs it on the peer chosen. Its card says who
/// moved it, from where and why while it runs there and once it is done, and so does the run
/// record. It refuses the peer it runs on.
#[tokio::test]
async fn a_running_step_moves_to_another_peer_and_says_who_moved_it_from_where_and_why() {
    use proofkin::plan::StepState;
    use proofkin::runs::RunRecord;

    let rig = PauseRig::with_second(&["build"]).await;
    let boss = rig.boss().await;
    let plan = boss.plan("build @worker build").await;
    rig.until_started("build", 1).await;
    boss.until("its model runs on worker", |steps| {
        let build = step_of(steps, "build");
        build["status"] == "running" && build["progress"]["phase"] == "running"
    })
    .await;
    let path = format!("/api/plans/{plan}/steps/build/move");
    let runs_on = boss.send("POST", &path, json!({ "to": "@worker" })).await;
    assert_eq!(runs_on.status, 409, "{}", runs_on.body);
    assert_eq!(runs_on.json()["error"], "step build already runs on worker");

    let why = "worker is overloaded";
    let moved = boss
        .send("POST", &path, json!({ "to": "@worker2", "why": why }))
        .await;
    assert_eq!(moved.status, 200, "{}", moved.body);
    assert_eq!(
        moved.json()["message"],
        format!(
            "Moving step build of plan {plan} from worker to @worker2: worker stops it now (its \
             model and checks), and it runs there."
        )
    );
    // The old peer's model stops; the step runs on worker2.
    tokio::time::timeout(wait(), async {
        while !rig
            .worked
            .stopped
            .lock()
            .unwrap()
            .contains(&"build".to_owned())
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("worker stopped the step's model");
    let said = format!("moved by you from worker: {why}");
    let steps = boss
        .until("the step is done on worker2", |steps| {
            status_of(steps, "build") == "done"
        })
        .await;
    let build = step_of(&steps, "build");
    assert!(
        build["target"].as_str().unwrap().starts_with("worker2"),
        "{build:#}"
    );
    assert!(
        build["note"].as_str().unwrap_or_default().contains(&said),
        "{build:#}"
    );
    let second = rig.second.as_ref().unwrap();
    assert_eq!(*second.worked.ended.lock().unwrap(), ["build"]);
    assert!(
        rig.worked.ended.lock().unwrap().is_empty(),
        "worker went on"
    );

    // The run record names the move.
    let profile = Profile::open_in(rig.home.path(), "boss").unwrap();
    let id = build["run"].as_str().unwrap().to_owned();
    let run = tokio::time::timeout(wait(), async {
        loop {
            if let Ok(run) = RunRecord::load(&profile.runs_dir(), &id) {
                return run;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the run was saved");
    let record = run.steps.iter().find(|r| r.step.id == "build").unwrap();
    let StepState::Done { peer, note, .. } = &record.state else {
        panic!("build didn't finish: {:?}", record.state);
    };
    assert_eq!(peer, "worker2");
    assert!(
        note.as_deref().unwrap_or_default().contains(&said),
        "{note:?}"
    );
    boss.agent.shutdown().await;
}

impl PauseRig {
    /// Waits until worker stopped the model of each step whose prompt is in `prompts`.
    async fn until_stopped(&self, prompts: &[&str]) {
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
fn last_lines(prompts: &std::sync::Mutex<Vec<String>>) -> Vec<String> {
    prompts
        .lock()
        .unwrap()
        .iter()
        .map(|p| p.lines().last().unwrap_or_default().to_owned())
        .collect()
}

/// Whether step `step` of `steps` runs its model on its peer.
fn model_runs(steps: &[Value], step: &str) -> bool {
    let t = step_of(steps, step);
    t["status"] == "running" && t["progress"]["phase"] == "running"
}

/// Issue #1309: Move to… on a plan's card (`POST /api/plans/{id}/move`) moves all its steps
/// that haven't ended: the running one stops on its peer, whose model stops, and the waiting
/// one goes there too, while one that already goes there stays and the answer says why. The
/// answer says which moved and which stops first; each moved step's card and the run record
/// say who moved it, from where and why.
#[tokio::test]
async fn a_plans_move_to_moves_its_running_and_waiting_steps() {
    use proofkin::plan::StepState;
    use proofkin::runs::RunRecord;

    let rig = PauseRig::with_second(&["build"]).await;
    let boss = rig.boss().await;
    let plan = boss
        .plan(
            "build @worker build\nlater after build @worker later\n\
             docs after build @worker2 docs",
        )
        .await;
    rig.until_started("build", 1).await;
    boss.until("build's model runs on worker", |steps| {
        model_runs(steps, "build") && status_of(steps, "later") == "waiting"
    })
    .await;
    let path = format!("/api/plans/{plan}/move");
    let why = "worker must go away";
    let moved = boss
        .send("POST", &path, json!({ "to": "@worker2", "why": why }))
        .await;
    assert_eq!(moved.status, 200, "{}", moved.body);
    let answer = moved.json();
    assert_eq!(
        answer["message"],
        format!(
            "Moving 2 of plan {plan}'s steps to @worker2: build (stops on worker first), later. \
             Not moved: step docs already goes to @worker2."
        )
    );
    assert_eq!(answer["moved"][0]["from"], "worker", "{answer:#}");
    assert!(answer["moved"][1]["from"].is_null(), "{answer:#}");
    assert_eq!(answer["kept"][0]["step"], "docs", "{answer:#}");
    rig.until_stopped(&["build"]).await;

    let said = format!("moved by you from worker: {why}");
    let steps = boss
        .until("the steps are done on worker2", |steps| {
            steps.iter().all(|t| t["status"] == "done")
        })
        .await;
    for step in ["build", "later"] {
        let t = step_of(&steps, step);
        assert!(
            t["target"].as_str().unwrap().starts_with("worker2"),
            "{t:#}"
        );
        assert!(
            t["note"].as_str().unwrap_or_default().contains(&said),
            "{t:#}"
        );
    }
    let second = rig.second.as_ref().unwrap();
    let mut ended = last_lines(&second.worked.ended);
    ended.sort();
    assert_eq!(ended, ["build", "docs", "later"]);
    assert_eq!(rig.started("later"), 0, "later went to worker");
    // Nothing of it is left to move.
    let again = boss.send("POST", &path, json!({ "to": "@worker" })).await;
    assert!([404, 409].contains(&again.status), "{}", again.body);

    let profile = Profile::open_in(rig.home.path(), "boss").unwrap();
    let id = step_of(&steps, "build")["run"].as_str().unwrap().to_owned();
    let run = tokio::time::timeout(wait(), async {
        loop {
            if let Ok(run) = RunRecord::load(&profile.runs_dir(), &id) {
                return run;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the run was saved");
    for record in run.steps.iter().filter(|r| r.step.id != "docs") {
        let StepState::Done { peer, note, .. } = &record.state else {
            panic!("{} didn't finish: {:?}", record.step.id, record.state);
        };
        assert_eq!(peer, "worker2", "{}", record.step.id);
        assert!(
            note.as_deref().unwrap_or_default().contains(&said),
            "{}: {note:?}",
            record.step.id
        );
    }
    boss.agent.shutdown().await;
}

/// Issue #1309: Move its steps to… on a peer's card (`POST /api/peers/{id}/steps/move`)
/// moves every plan step on that peer, of every plan running here: the running ones stop
/// there and the waiting one goes too, and each card says who moved it and from where. It
/// refuses moving them to that peer itself.
#[tokio::test]
async fn a_peers_move_its_steps_to_moves_every_plan_step_on_it() {
    let rig = PauseRig::with_second(&["one", "three"]).await;
    let boss = rig.boss().await;
    let first = boss
        .plan("one @worker one\ntwo after one @worker two")
        .await;
    let second_plan = boss.plan("three @worker three").await;
    rig.until_started("one", 1).await;
    rig.until_started("three", 1).await;
    boss.until("one's and three's models run on worker", |steps| {
        model_runs(steps, "one") && model_runs(steps, "three")
    })
    .await;
    let path = format!("/api/peers/{}/steps/move", rig.worker.id());
    let itself = boss.send("POST", &path, json!({ "to": "@worker" })).await;
    assert_eq!(itself.status, 400, "{}", itself.body);
    assert_eq!(
        itself.json()["error"],
        "pick a peer or squad other than worker for its steps"
    );

    let moved = boss.send("POST", &path, json!({ "to": "@worker2" })).await;
    assert_eq!(moved.status, 200, "{}", moved.body);
    let answer = moved.json();
    let moved_steps: Vec<(u64, String)> = answer["moved"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            (
                m["plan"].as_u64().unwrap(),
                m["step"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        moved_steps,
        [
            (first, "one".to_owned()),
            (first, "two".to_owned()),
            (second_plan, "three".to_owned()),
        ],
        "{answer:#}"
    );
    assert!(
        answer["message"]
            .as_str()
            .unwrap()
            .starts_with("Moving 3 of worker's steps to @worker2: "),
        "{answer:#}"
    );
    rig.until_stopped(&["one", "three"]).await;

    let steps = boss
        .until("every step is done on worker2", |steps| {
            steps.len() == 3 && steps.iter().all(|t| t["status"] == "done")
        })
        .await;
    for step in ["one", "two", "three"] {
        let t = step_of(&steps, step);
        assert!(
            t["target"].as_str().unwrap().starts_with("worker2"),
            "{t:#}"
        );
        assert!(
            t["note"]
                .as_str()
                .unwrap_or_default()
                .contains("moved by you from worker"),
            "{t:#}"
        );
    }
    let mut ended = last_lines(&rig.second.as_ref().unwrap().worked.ended);
    ended.sort();
    assert_eq!(ended, ["one", "three", "two"]);
    // None is left on worker.
    let none = boss.send("POST", &path, json!({ "to": "@worker2" })).await;
    assert_eq!(none.status, 409, "{}", none.body);
    assert_eq!(
        none.json()["error"],
        "no step of a plan running here is on worker"
    );
    boss.agent.shutdown().await;
}

impl PauseBoss {
    /// Saves squad `name` of `members` in the boss's profile.
    async fn squad(&self, name: &str, members: &[&str]) {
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

/// Issue #1309: removing a peer from the allowlist (`DELETE /api/trust/{id}`) moves the plan
/// steps on it at once, rather than waiting 15 minutes for it: it is told to stop them (their
/// models stop there), the squad step running there goes to another member, and the running
/// step pinned to it with a fallback goes to its squad. The waiting step pinned to it with no
/// squad waits at the boss, saying why, rather than failing, and runs where its owner moves it.
#[tokio::test]
async fn removing_a_peer_from_the_allowlist_moves_its_pinned_and_running_steps_at_once() {
    let rig = PauseRig::with_second(&["build", "pin"]).await;
    let boss = rig.boss().await;
    boss.squad("devs", &["worker", "worker2"]).await;
    let plan = boss
        .plan("build #devs build\npin @worker or #devs pin\nlater after build @worker later")
        .await;
    rig.until_started("build", 1).await;
    rig.until_started("pin", 1).await;

    let removed = boss.call("DELETE", "/api/trust/worker").await;
    assert_eq!(removed.status, 200, "{}", removed.body);
    rig.until_stopped(&["build", "pin"]).await;
    let why = "worker was removed from the allowlist";
    let steps = boss
        .until(
            "build and pin are done on worker2, and later waits",
            |steps| {
                ["build", "pin"]
                    .iter()
                    .all(|step| status_of(steps, step) == "done")
                    && step_of(steps, "later")["progress"]["text"]
                        .as_str()
                        .is_some_and(|text| text.contains(why))
            },
        )
        .await;
    for step in ["build", "pin"] {
        let t = step_of(&steps, step);
        assert!(
            t["target"].as_str().unwrap().starts_with("worker2"),
            "{t:#}"
        );
    }
    let later = step_of(&steps, "later");
    assert_eq!(later["status"], "waiting", "{later:#}");
    assert_eq!(
        later["progress"]["text"],
        format!(
            "{why}: it waits here until worker is allowed again and connects, or you move it \
             (Move to…)"
        )
    );

    let moved = boss
        .send(
            "POST",
            &format!("/api/plans/{plan}/steps/later/move"),
            json!({ "to": "@worker2" }),
        )
        .await;
    assert_eq!(moved.status, 200, "{}", moved.body);
    let steps = boss
        .until("later is done on worker2", |steps| {
            status_of(steps, "later") == "done"
        })
        .await;
    let later = step_of(&steps, "later");
    assert!(
        later["target"].as_str().unwrap().starts_with("worker2"),
        "{later:#}"
    );
    assert_eq!(rig.started("later"), 0, "later went to worker");
    let mut ended = last_lines(&rig.second.as_ref().unwrap().worked.ended);
    ended.sort();
    assert_eq!(ended, ["build", "later", "pin"]);
    boss.agent.shutdown().await;
}

/// Issue #1309: a peer that stops on purpose says so in its steps' results, and the plan steps
/// on it move at once: the squad step running there goes to another member, and the running
/// step pinned to it goes to its fallback squad. When no member of that squad can take it, it
/// waits at the boss, saying why, rather than failing, and runs where its owner moves it.
#[tokio::test]
async fn a_peer_stopping_on_purpose_moves_its_pinned_and_running_steps_at_once() {
    let rig = PauseRig::with_second(&["build", "pin"]).await;
    let boss = rig.boss().await;
    boss.squad("devs", &["worker", "worker2"]).await;
    boss.squad("solo", &["worker"]).await;
    let plan = boss
        .plan("build #devs build\npin @worker or #solo pin")
        .await;
    rig.until_started("build", 1).await;
    rig.until_started("pin", 1).await;

    rig.worker.shutdown().await;
    let steps = boss
        .until(
            "build is done on worker2, and pin waits for #solo",
            |steps| {
                status_of(steps, "build") == "done"
                    && step_of(steps, "pin")["progress"]["text"]
                        .as_str()
                        .is_some_and(|text| text.starts_with("waiting for a member of #solo"))
            },
        )
        .await;
    let build = step_of(&steps, "build");
    assert!(
        build["target"].as_str().unwrap().starts_with("worker2"),
        "{build:#}"
    );
    let pin = step_of(&steps, "pin");
    assert_eq!(pin["status"], "waiting", "{pin:#}");
    let text = pin["progress"]["text"].as_str().unwrap();
    assert!(
        text.starts_with("waiting for a member of #solo to take it: worker stopped on purpose; "),
        "{text}"
    );

    let moved = boss
        .send(
            "POST",
            &format!("/api/plans/{plan}/steps/pin/move"),
            json!({ "to": "@worker2" }),
        )
        .await;
    assert_eq!(moved.status, 200, "{}", moved.body);
    let steps = boss
        .until("pin is done on worker2", |steps| {
            status_of(steps, "pin") == "done"
        })
        .await;
    let pin = step_of(&steps, "pin");
    assert!(
        pin["target"].as_str().unwrap().starts_with("worker2"),
        "{pin:#}"
    );
    let mut ended = last_lines(&rig.second.as_ref().unwrap().worked.ended);
    ended.sort();
    assert_eq!(ended, ["build", "pin"]);
    boss.agent.shutdown().await;
}

/// Pauses are kept with the run (#1035): after the agent restarts the plan is still
/// paused and a held step still held, until each is resumed.
#[tokio::test]
async fn pauses_survive_a_restart() {
    let rig = PauseRig::new(&["first"]).await;
    let boss = rig.boss().await;
    let plan = boss
        .plan(
            "first @worker first\nsecond after first @worker second\n\
             third after second @worker third",
        )
        .await;
    rig.until_started("first", 1).await;
    for path in ["pause", "steps/third/pause"] {
        let paused = boss
            .call("POST", &format!("/api/plans/{plan}/{path}"))
            .await;
        assert_eq!(paused.status, 200, "{}", paused.body);
    }
    let file = rig.kept().pop().expect("the run is kept while it goes");
    assert_eq!(file["paused"]["plan"]["by"], "you", "{file}");
    assert_eq!(file["paused"]["steps"]["third"]["by"], "you", "{file}");

    // The boss stops; `first` ends while it is away.
    boss.agent.shutdown().await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    rig.open("first", 1);
    tokio::time::timeout(wait(), async {
        while !rig
            .worked
            .ended
            .lock()
            .unwrap()
            .contains(&"first".to_owned())
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("first ended while the boss was away");

    let boss = rig.boss().await;
    let steps = boss
        .until("the plan is still paused after the restart", |steps| {
            steps.len() == 3
                && status_of(steps, "first") == "done"
                && steps.iter().all(|t| t["paused"]["plan"]["by"] == "you")
        })
        .await;
    assert_eq!(step_of(&steps, "third")["paused"]["step"]["by"], "you");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(
        rig.started("second"),
        0,
        "a paused plan started a step after a restart"
    );

    let resumed = boss
        .call("POST", &format!("/api/plans/{plan}/resume"))
        .await;
    assert_eq!(resumed.status, 200, "{}", resumed.body);
    boss.until("the plan went on", |steps| {
        status_of(steps, "second") == "done"
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        rig.started("third"),
        0,
        "a held step started after a restart"
    );
    let file = rig.kept().pop().expect("the run is kept while it goes");
    assert!(file["paused"].get("plan").is_none(), "{file}");

    let resumed = boss
        .call("POST", &format!("/api/plans/{plan}/steps/third/resume"))
        .await;
    assert_eq!(resumed.status, 200, "{}", resumed.body);
    boss.until("the plan ended", |steps| {
        steps.iter().all(|t| t["status"] == "done")
    })
    .await;
    tokio::time::timeout(wait(), async {
        while !rig.kept().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("nothing kept once it ended");
    assert_eq!(rig.started("first"), 1);
    boss.agent.shutdown().await;
}

impl PauseBoss {
    /// Sends `body` to `path` with `method`.
    async fn send(&self, method: &str, path: &str, body: Value) -> Response {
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
    async fn check(&self, text: &str) -> Vec<Value> {
        let checked = self
            .send("POST", "/api/plans/check", json!({ "text": text }))
            .await;
        assert_eq!(checked.status, 200, "{}", checked.body);
        checked.json()["problems"].as_array().unwrap().clone()
    }
}

/// The problems of `problems` with code `code`.
fn problems_coded<'a>(problems: &'a [Value], code: &str) -> Vec<&'a Value> {
    problems.iter().filter(|p| p["code"] == code).collect()
}

/// The `paused` of step `step`'s card in `steps`, if the card is there.
fn paused_of<'a>(steps: &'a [Value], step: &str) -> Option<&'a Value> {
    steps
        .iter()
        .rfind(|t| t["step"] == step)
        .map(|t| &t["paused"])
}

/// A plan's `wait: plan N` line (#1094): the plan check refuses an unknown plan, and warns of
/// a running plan that touches the same files with **Run after it**, which adds the line. A
/// waiting plan's card says what it waits for and none of its steps start until that plan is
/// done; **Run after it** on a running plan's card holds it the same way, and refuses a wait
/// for itself, for an unknown plan, one it already has or one that would never end.
#[tokio::test]
async fn a_plan_that_waits_for_another_starts_once_it_is_done() {
    let rig = PauseRig::new(&["edit ui/app.js", "tidy ui/app.js"]).await;
    let boss = rig.boss().await;
    let first = boss.plan("edit @worker edit ui/app.js").await;
    rig.until_started("edit ui/app.js", 1).await;

    // The check warns of the overlap; with the wait it adds, it doesn't.
    let problems = boss.check("fix @worker fix ui/app.js").await;
    let overlaps = problems_coded(&problems, "plan_overlap");
    assert_eq!(overlaps.len(), 1, "{problems:#?}");
    assert_eq!(overlaps[0]["error"], false);
    let message = overlaps[0]["message"].as_str().unwrap();
    assert!(
        message.starts_with(&format!("This plan changes ui/app.js, like plan {first} (")),
        "{message}"
    );
    assert_eq!(overlaps[0]["fixes"][0]["label"], "Run after it");
    assert_eq!(
        overlaps[0]["fixes"][0]["edits"],
        json!([{ "do": "add_header", "header": "wait", "value": format!("plan {first}") }])
    );
    let waiting_text = format!("wait: plan {first}\nfix @worker fix ui/app.js");
    let problems = boss.check(&waiting_text).await;
    assert!(
        problems_coded(&problems, "plan_overlap").is_empty(),
        "{problems:#?}"
    );
    assert!(
        problems_coded(&problems, "plan_wait").is_empty(),
        "{problems:#?}"
    );
    let problems = boss
        .check("wait: plan 999999\nfix @worker fix ui/app.js")
        .await;
    let unknown = problems_coded(&problems, "plan_wait");
    assert_eq!(unknown.len(), 1, "{problems:#?}");
    assert_eq!(unknown[0]["error"], true);
    assert!(
        unknown[0]["message"]
            .as_str()
            .unwrap()
            .contains("there is no plan 999999"),
        "{problems:#?}"
    );
    let refused = boss
        .send(
            "POST",
            "/api/plans",
            json!({ "text": "wait: plan 999999\nfix @worker fix ui/app.js" }),
        )
        .await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(
        refused.body.contains("there is no plan 999999"),
        "{}",
        refused.body
    );

    // A plan that waits: its card says so.
    let waiting = boss.plan(&waiting_text).await;
    boss.until("the waiting plan's card says what it waits for", |steps| {
        paused_of(steps, "fix").is_some_and(|p| {
            p["waits"][0]["wait"] == format!("plan {first}")
                && p["waits"][0]["text"].as_str().is_some_and(|text| {
                    text.starts_with(&format!("Waiting for plan {first} ("))
                        && text.ends_with("to finish and merge its pull requests")
                })
                && p["waits"][0].get("blocked").is_none()
        })
    })
    .await;

    // A plan that doesn't: its card lists the overlaps, and Run after it holds it.
    let third = boss
        .plan("tidy @worker tidy ui/app.js\nsweep after tidy @worker sweep")
        .await;
    rig.until_started("tidy ui/app.js", 1).await;
    let steps = boss
        .until(
            "the card lists the running plans touching its files",
            |steps| {
                paused_of(steps, "sweep")
                    .is_some_and(|p| p["overlaps"].as_array().is_some_and(|o| o.len() == 2))
            },
        )
        .await;
    let overlaps = paused_of(&steps, "sweep").unwrap()["overlaps"].clone();
    assert_eq!(overlaps[0]["plan"], first, "{overlaps:#}");
    assert_eq!(overlaps[0]["files"], json!(["ui/app.js"]));
    assert_eq!(overlaps[0]["wait"], format!("plan {first}"));
    assert_eq!(overlaps[1]["plan"], waiting, "{overlaps:#}");
    let waits = format!("/api/plans/{third}/waits");
    let added = boss
        .send("POST", &waits, json!({ "wait": format!("plan {first}") }))
        .await;
    assert_eq!(added.status, 200, "{}", added.body);
    assert!(
        added.json()["message"]
            .as_str()
            .unwrap()
            .starts_with(&format!("Plan {third} waits for plan {first}")),
        "{}",
        added.body
    );
    let steps = boss
        .until("Run after it holds the plan", |steps| {
            paused_of(steps, "sweep")
                .is_some_and(|p| p["waits"][0]["wait"] == format!("plan {first}"))
        })
        .await;
    let overlaps = &paused_of(&steps, "sweep").unwrap()["overlaps"];
    assert_eq!(overlaps.as_array().map(Vec::len), Some(1), "{overlaps:#}");
    assert_eq!(
        overlaps[0]["plan"], waiting,
        "the overlap waited for stays: {overlaps:#}"
    );
    for (path, wait, status, error) in [
        (
            &waits,
            format!("plan {first}"),
            409,
            "already waits for plan",
        ),
        (
            &waits,
            format!("plan {third}"),
            400,
            "can't wait for itself",
        ),
        (
            &waits,
            "plan 999999".to_owned(),
            400,
            "there is no plan 999999",
        ),
        (&waits, "soon".to_owned(), 400, "wait:"),
        (
            &format!("/api/plans/{first}/waits"),
            format!("plan {third}"),
            400,
            "would never end",
        ),
        (
            &"/api/plans/999999/waits".to_owned(),
            format!("plan {first}"),
            404,
            "isn't running here",
        ),
    ] {
        let refused = boss.send("POST", path, json!({ "wait": wait })).await;
        assert_eq!(refused.status, status, "{wait}: {}", refused.body);
        assert!(
            refused.json()["error"].as_str().unwrap().contains(error),
            "{}",
            refused.body
        );
    }

    // Steps already running finish; none that waits starts until the plan waited for is done.
    rig.open("tidy ui/app.js", 1);
    boss.until("the running step finished", |steps| {
        status_of(steps, "tidy") == "done"
    })
    .await;
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(
        rig.started("fix ui/app.js"),
        0,
        "a waiting plan started a step"
    );
    assert_eq!(
        rig.started("sweep"),
        0,
        "a plan run after another started a step"
    );

    rig.open("edit ui/app.js", 1);
    let steps = boss
        .until(
            "both plans started once the plan they wait for was done",
            |steps| steps.len() == 4 && steps.iter().all(|t| t["status"] == "done"),
        )
        .await;
    assert!(steps.iter().all(|t| t["paused"].is_null()), "{steps:#?}");
    assert_eq!(rig.started("fix ui/app.js"), 1);
    assert_eq!(rig.started("sweep"), 1);
    boss.agent.shutdown().await;
}

/// A plan that waits for a plan that was cancelled waits for its owner (#1094): its card
/// says why and nothing starts, until **Start without waiting** starts it.
#[tokio::test]
async fn a_cancelled_dependency_leaves_the_plan_waiting_for_its_owner_until_it_starts_anyway() {
    let rig = PauseRig::new(&["hang"]).await;
    let boss = rig.boss().await;
    let first = boss.plan("hang @worker hang").await;
    rig.until_started("hang", 1).await;
    let waiting = boss
        .plan(&format!("wait: plan {first}\nlater @worker later"))
        .await;
    let steps = boss
        .until("the plan waits", |steps| {
            paused_of(steps, "later").is_some_and(|p| {
                p["waits"][0]["text"]
                    .as_str()
                    .is_some_and(|text| text.ends_with("to finish and merge its pull requests"))
            })
        })
        .await;
    let hang = step_of(&steps, "hang")["id"].as_u64().unwrap();
    let cancel = boss.call("DELETE", &format!("/api/tasks/{hang}")).await;
    assert_eq!(cancel.status, 200, "{}", cancel.body);

    let steps = boss
        .until("the plan waits for its owner", |steps| {
            paused_of(steps, "later").is_some_and(|p| p["waits"][0]["blocked"] == true)
        })
        .await;
    let text = paused_of(&steps, "later").unwrap()["waits"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        text.starts_with(&format!("Waiting for you: plan {first} ("))
            && text.ends_with("was cancelled"),
        "{text}"
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        rig.started("later"),
        0,
        "a plan whose dependency was cancelled started"
    );

    let waits = format!("/api/plans/{waiting}/waits");
    let started = boss.call("DELETE", &waits).await;
    assert_eq!(started.status, 200, "{}", started.body);
    assert_eq!(
        started.json()["message"],
        format!("Plan {waiting} starts without waiting.")
    );
    let steps = boss
        .until("the plan started without waiting", |steps| {
            status_of(steps, "later") == "done"
        })
        .await;
    assert!(step_of(&steps, "later")["paused"].is_null(), "{steps:#?}");
    assert_eq!(rig.started("later"), 1);
    let again = boss.call("DELETE", &waits).await;
    assert_eq!(again.status, 404, "{}", again.body);
    boss.agent.shutdown().await;
}

/// Runs git `args` in repository `dir`.
fn git(dir: &std::path::Path, args: &[&str]) {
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
fn git_repo() -> tempfile::TempDir {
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
async fn runs_listed(port: u16, token: &str, count: usize) -> Vec<Value> {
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
struct Builder(Arc<Semaphore>);

#[async_trait]
impl Executor for Builder {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> anyhow::Result<Ran> {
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

const SIGNOFF_PLAN: &str = "impl @worker:app build it
ok after impl approve @me Sign it";

fn signoff_peer(name: &str, id: iroh::EndpointId) -> TrustedPeer {
    signoff_peer_with(name, id, Access::WorkspaceWrite)
}

fn signoff_peer_with(name: &str, id: iroh::EndpointId, access: Access) -> TrustedPeer {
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

async fn signoff_worker(profile: &Profile, repo: &std::path::Path) -> (Agent, Arc<Semaphore>) {
    signoff_worker_with(profile, repo, Access::WorkspaceWrite).await
}

/// [`signoff_worker`], giving the boss `access` to `app` (its own checks need full access).
async fn signoff_worker_with(
    profile: &Profile,
    repo: &std::path::Path,
    access: Access,
) -> (Agent, Arc<Semaphore>) {
    let mut config = AgentConfig::new("worker", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.trust.allow(signoff_peer_with(
        "boss",
        profile.identity().unwrap().public(),
        access,
    ));
    let redo = Arc::new(Semaphore::new(0));
    config.executor = Some(Arc::new(Builder(redo.clone())));
    config.worktrees_dir = profile.dir.join("worktrees");
    config
        .shares
        .add_with(
            "app",
            repo,
            access,
            [("repo".into(), "git status --short".into())].into(),
            true,
        )
        .unwrap();
    (Agent::bind(config).await.unwrap().0, redo)
}

async fn signoff_page(profile: Profile, worker: Option<&Agent>) -> (ChatPage, ui::UiServer) {
    signoff_page_with_executor(profile, worker, None).await
}

async fn signoff_page_with_executor(
    profile: Profile,
    worker: Option<&Agent>,
    executor: Option<Arc<dyn Executor>>,
) -> (ChatPage, ui::UiServer) {
    signoff_page_with_config(profile, worker, executor, |_| {}).await
}

async fn signoff_page_with_config(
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

async fn open_signoff(page: &ChatPage) -> String {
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

async fn start_signoff(page: &ChatPage, text: &str) -> String {
    let run = page
        .call("POST", "/api/plans", Some(json!({ "text": text })))
        .await;
    assert_eq!(run.status, 200, "{}", run.body);
    open_signoff(page).await
}

async fn get_signoff_changes(page: &ChatPage, approval: &str) -> Value {
    let changes = page.call("GET", &format!("{approval}/changes"), None).await;
    assert_eq!(changes.status, 200, "{}", changes.body);
    changes.json()
}

const FILTERED_REVIEW: &str =
    "The model returned no content because the response was blocked by content filtering.";

struct SignoffReviewer {
    replies: Mutex<VecDeque<Result<String, &'static str>>>,
    prompts: Mutex<Vec<String>>,
    gate: Option<Arc<Semaphore>>,
    expected_effort: &'static str,
}

impl SignoffReviewer {
    fn new(replies: impl IntoIterator<Item = Result<&'static str, &'static str>>) -> Self {
        Self {
            replies: Mutex::new(replies.into_iter().map(|r| r.map(str::to_owned)).collect()),
            prompts: Mutex::default(),
            gate: None,
            expected_effort: "medium",
        }
    }
}

#[async_trait]
impl Executor for SignoffReviewer {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Codex, Provider::Copilot]
    }

    async fn list_models(&self, provider: Provider) -> anyhow::Result<Vec<Offered>> {
        if provider != Provider::Copilot {
            return Ok(Vec::new());
        }
        let offer = Offered::from_json(&json!({
            "id": "boss-reviewer",
            "supportedReasoningEfforts": ["high", "low", "medium"],
        }))
        .unwrap();
        Ok(vec![offer])
    }

    async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> anyhow::Result<Ran> {
        assert_eq!(task.provider, Provider::Copilot);
        assert_eq!(task.model.as_deref(), Some("boss-reviewer"));
        assert_eq!(task.effort.as_deref(), Some(self.expected_effort));
        assert_eq!(ctx.access, Access::ReadOnly);
        assert!(ctx.review_files && !task.question_only);
        assert!(task.mcp.is_empty() && ctx.mcp.is_empty());
        for dir in ["patches", "results"] {
            for entry in std::fs::read_dir(ctx.workspace.join(dir))? {
                let entry = entry?;
                let name = entry.file_name();
                let bytes = std::fs::read(entry.path())?.len();
                let listed = format!("`{dir}/{}` ({bytes} bytes)", name.to_string_lossy());
                assert!(task.prompt.contains(&listed), "missing file: {listed}");
            }
        }
        self.prompts.lock().unwrap().push(task.prompt.clone());
        if let Some(gate) = &self.gate {
            gate.acquire().await.unwrap().forget();
        }
        match self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("one model reply")
        {
            Ok(reply) => Ok(Ran::new(reply, Some("boss-reviewer-v2".into()))),
            Err(error) => anyhow::bail!("{error}"),
        }
    }
}

fn signoff_profile(home: &std::path::Path) -> Profile {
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

async fn submit_review_plan(page: &ChatPage, text: &str) {
    let text = format!("track: off\nretro: off\n{text}");
    let response = page
        .call("POST", "/api/plans", Some(json!({ "text": text })))
        .await;
    assert_eq!(response.status, 200, "{}", response.body);
}

async fn delegated_handoff(page: &ChatPage, reason: &str) -> String {
    wait_until(reason, || {
        page.agent.approvals().iter().any(|a| {
            a.delegation_error
                .as_deref()
                .is_some_and(|text| text.contains(reason))
        })
    })
    .await;
    let state = page.call("GET", "/api/state", None).await.json();
    let approval = &state["approvals"][0];
    assert!(
        approval["delegation_error"]
            .as_str()
            .unwrap()
            .contains(reason)
    );
    format!("/api/approvals/{}", approval["id"])
}

#[tokio::test]
async fn the_plans_card_merge_setting_defaults_to_owner_and_persists_both_modes() {
    use proofkin::profile::PlanMerge;

    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    let (page, server) = signoff_page(profile.clone(), None).await;
    let path = "/api/plans/merge";
    assert_eq!(page.call("GET", path, None).await.json()["mode"], "owner");
    for (mode, expected) in [("auto", PlanMerge::Auto), ("owner", PlanMerge::Owner)] {
        let response = page.call("PUT", path, Some(json!({ "mode": mode }))).await;
        assert_eq!(response.status, 200, "{}", response.body);
        assert_eq!(response.json()["mode"], mode);
        assert_eq!(profile.reload().unwrap().config.plan_merge, expected);
        assert_eq!(page.call("GET", path, None).await.json()["mode"], mode);
    }
    let invalid = page
        .call("PUT", path, Some(json!({ "mode": "always" })))
        .await;
    assert_eq!(invalid.status, 400, "{}", invalid.body);
    assert!(invalid.json()["error"].is_string());
    assert_eq!(
        profile.reload().unwrap().config.plan_merge,
        PlanMerge::Owner
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

/// Issue #1093: the Settings page's merge queue switch: strict by default, each mode saved to the
/// profile, a bad one refused in the server's words.
#[tokio::test]
async fn the_plans_card_merge_queue_setting_defaults_to_strict_and_persists_both_modes() {
    use proofkin::profile::PlanMergeQueue;

    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    let (page, server) = signoff_page(profile.clone(), None).await;
    let path = "/api/plans/merge-queue";
    assert_eq!(page.call("GET", path, None).await.json()["mode"], "strict");
    for (mode, expected) in [
        ("off", PlanMergeQueue::Off),
        ("strict", PlanMergeQueue::Strict),
    ] {
        let response = page.call("PUT", path, Some(json!({ "mode": mode }))).await;
        assert_eq!(response.status, 200, "{}", response.body);
        assert_eq!(response.json()["mode"], mode);
        assert_eq!(profile.reload().unwrap().config.plan_merge_queue, expected);
        assert_eq!(page.call("GET", path, None).await.json()["mode"], mode);
    }
    let invalid = page
        .call("PUT", path, Some(json!({ "mode": "sometimes" })))
        .await;
    assert_eq!(invalid.status, 400, "{}", invalid.body);
    assert!(invalid.json()["error"].is_string());
    assert_eq!(
        profile.reload().unwrap().config.plan_merge_queue,
        PlanMergeQueue::Strict
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

/// Issue #1174: the strict merge queue tests up to 4 ready pull requests together by default;
/// the API sets the batch size (1 keeps one at a time), keeps it when only the mode changes,
/// and refuses 0 in the server's words.
#[tokio::test]
async fn the_merge_queue_batch_size_defaults_to_4_and_persists_through_the_api() {
    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    let (page, server) = signoff_page(profile.clone(), None).await;
    let path = "/api/plans/merge-queue";
    let saved = || profile.reload().unwrap().config.merge_batch();
    assert_eq!(page.call("GET", path, None).await.json()["batch"], 4);
    assert_eq!(saved(), 4);
    let two = json!({ "mode": "strict", "batch": 2 });
    let response = page.call("PUT", path, Some(two)).await;
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.json()["batch"], 2);
    assert_eq!(saved(), 2);
    // Changing only the mode keeps the size.
    let off = page.call("PUT", path, Some(json!({ "mode": "off" }))).await;
    assert_eq!(off.status, 200, "{}", off.body);
    assert_eq!(off.json()["batch"], 2);
    assert_eq!(page.call("GET", path, None).await.json()["batch"], 2);
    let one = json!({ "mode": "strict", "batch": 1 });
    let response = page.call("PUT", path, Some(one)).await;
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.json(), json!({ "mode": "strict", "batch": 1 }));
    assert_eq!(saved(), 1);
    let none = json!({ "mode": "strict", "batch": 0 });
    let invalid = page.call("PUT", path, Some(none)).await;
    assert_eq!(invalid.status, 400, "{}", invalid.body);
    let error = invalid.json()["error"].as_str().unwrap().to_owned();
    assert!(error.contains("at least 1"), "{error}");
    assert_eq!(saved(), 1);
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

/// Issue #1145: the Settings page's switch for cancelling a conflicting pull request's CI: on
/// by default, each value saved to the profile, a bad body refused in the server's words.
#[tokio::test]
async fn the_cancel_ci_on_conflict_setting_defaults_to_on_and_persists_both_values() {
    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    let (page, server) = signoff_page(profile.clone(), None).await;
    let path = "/api/plans/cancel-ci-on-conflict";
    let off = || {
        profile
            .reload()
            .unwrap()
            .config
            .plan_cancel_ci_on_conflict_off
    };
    assert_eq!(page.call("GET", path, None).await.json()["enabled"], true);
    assert!(!off());
    for enabled in [false, true] {
        let response = page
            .call("PUT", path, Some(json!({ "enabled": enabled })))
            .await;
        assert_eq!(response.status, 200, "{}", response.body);
        assert_eq!(response.json()["enabled"], enabled);
        assert_eq!(off(), !enabled);
        let now = page.call("GET", path, None).await.json();
        assert_eq!(now["enabled"], enabled);
    }
    let invalid = page
        .call("PUT", path, Some(json!({ "enabled": "sometimes" })))
        .await;
    assert_eq!(invalid.status, 400, "{}", invalid.body);
    assert!(invalid.json()["error"].is_string());
    assert!(!off());
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

/// Issue #1093, #1198: a queued pull request's plan card shows its place in its repository's
/// merge queue while it runs, and the Merging card's One at a time switch shows its state,
/// "Saving…" while it saves, a refusal inline, and is disabled, saying why, while automatic
/// merges are off (tests/merge_queue.test.cjs, run in node).
#[test]
fn the_plan_card_shows_the_place_in_the_merge_queue() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/merge_queue.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the merge queue card tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #1094: a waiting plan's card says what it waits for (and, when it failed, that the
/// plan waits for its owner and why) with Start without waiting; the running plans and open
/// pull requests that change the same files are listed with Run after it, which adds the
/// wait, "Adding…" while it does; the plan check's Run after it fix adds the `wait:` line
/// once (tests/plan_waits.test.cjs, run in node).
#[test]
fn the_plan_card_shows_its_waits_and_overlaps_with_run_after_it() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_waits.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the plan wait card tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Runs one case of tests/plan_card.test.cjs (#1171) in node.
fn plan_card_case(case: &str) {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_card.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(case)
        .output()
        .expect("node must be installed to run the plan card tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #1171: several overlaps show on a plan card as one warning line, files changed for
/// sure first, saying both plans run; its Details say what Run after it does and list each
/// overlap with its Run after it button.
#[test]
fn several_overlaps_show_as_one_line_and_details_list_each_with_run_after_it() {
    plan_card_case("overlaps");
}

/// Issue #1171: a plan card's Issue button names the plan's own issue (a step's `issue=`), and
/// the issue the boss keeps its record in (`track:`) shows apart as Plan record #N.
#[test]
fn a_plan_card_names_its_own_issue_and_its_plan_record_apart() {
    plan_card_case("issue");
}

/// Issue #1158: a project plan's card groups its pull requests by repository, in the order
/// the project's changes land, each with how it stands, its pull request and its turn.
#[test]
fn a_project_plans_card_groups_its_pull_requests_by_repository_in_merge_order() {
    plan_card_case("project");
}

/// Issue #1049: the switch (in Settings, Shared folders and checks) for where the checks a
/// folder's pull request CI also runs go: local by default, each mode saved to the profile,
/// a bad one refused.
#[tokio::test]
async fn the_tasks_checks_setting_defaults_to_local_and_persists_each_mode() {
    use proofkin::profile::PlanChecks;

    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    let (page, server) = signoff_page(profile.clone(), None).await;
    let path = "/api/plans/checks";
    assert_eq!(page.call("GET", path, None).await.json()["mode"], "local");
    for (mode, expected) in [
        ("ci", PlanChecks::Ci),
        ("auto", PlanChecks::Auto),
        ("local", PlanChecks::Local),
    ] {
        let response = page.call("PUT", path, Some(json!({ "mode": mode }))).await;
        assert_eq!(response.status, 200, "{}", response.body);
        assert_eq!(response.json()["mode"], mode);
        assert_eq!(profile.reload().unwrap().config.plan_checks, expected);
        assert_eq!(page.call("GET", path, None).await.json()["mode"], mode);
    }
    let invalid = page
        .call("PUT", path, Some(json!({ "mode": "sometimes" })))
        .await;
    assert_eq!(invalid.status, 400, "{}", invalid.body);
    assert!(invalid.json()["error"].is_string());
    assert_eq!(
        profile.reload().unwrap().config.plan_checks,
        PlanChecks::Local
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

#[test]
fn merge_owner_is_the_only_merge_option_and_only_pull_request_steps_take_it() {
    let parse = |option| {
        proofkin::plan::Plan::parse(
            &[
                "build @worker:app Build it",
                &format!("ship after build pr @worker:app {option}"),
            ]
            .join(&char::from(10).to_string()),
        )
    };
    assert!(!parse("").unwrap().steps[1].merge_owner);
    assert!(parse("merge=owner").unwrap().steps[1].merge_owner);
    assert!(parse("merge=auto").is_err());
    assert!(parse("merge=owner merge=owner").is_err());
    for step in [
        "build @worker:app",
        "review approve @me",
        "lead team @worker:app",
        "ask @workiq",
    ] {
        let error = proofkin::plan::Plan::parse(&format!("{step} merge=owner Do it")).unwrap_err();
        assert!(format!("{error:#}").contains("merge= is only for pull request steps"));
    }
}

/// Issue #1125: `merge=hold` starts a pull request step with its merge held; it is the
/// only other merge option, once per step, and only for pull request steps.
#[test]
fn merge_hold_in_plan_text_starts_the_pull_request_step_held() {
    let parse = |option| {
        proofkin::plan::Plan::parse(
            &[
                "build @worker:app Build it",
                &format!("ship after build pr @worker:app {option}"),
            ]
            .join(&char::from(10).to_string()),
        )
    };
    let plan = parse("").unwrap();
    assert!(!plan.steps[1].merge_hold);
    let held = parse("merge=hold").unwrap();
    assert!(held.steps[1].merge_hold && !held.steps[1].merge_owner);
    assert!(!held.steps[0].merge_hold);
    let error = parse("merge=later").unwrap_err();
    assert!(
        format!("{error:#}").contains("'owner' or 'hold'"),
        "{error:#}"
    );
    assert!(parse("merge=owner merge=hold").is_err());
    let error = proofkin::plan::Plan::parse("build @worker:app merge=hold Do it").unwrap_err();
    assert!(format!("{error:#}").contains("merge= is only for pull request steps"));
}

/// Issue #1125: holding or releasing a merge names a running pull request step: a step that
/// isn't one is refused, an unknown plan, step or pull request isn't found, and a bad pull
/// request is refused in the server's words. Nothing is audited for them.
#[tokio::test]
async fn holding_a_merge_needs_a_running_pull_request_step() {
    let rig = PauseRig::new(&["first"]).await;
    let boss = rig.boss().await;
    let plan = boss.plan("first @worker first").await;
    rig.until_started("first", 1).await;
    for action in ["hold", "release"] {
        let not_pr = boss
            .call("POST", &format!("/api/plans/{plan}/steps/first/{action}"))
            .await;
        assert_eq!(not_pr.status, 400, "{}", not_pr.body);
        assert!(
            not_pr.json()["error"]
                .as_str()
                .unwrap()
                .contains("isn't a pull request step")
        );
        let unknown_step = boss
            .call("POST", &format!("/api/plans/{plan}/steps/nope/{action}"))
            .await;
        assert_eq!(unknown_step.status, 404, "{}", unknown_step.body);
        let unknown_plan = boss
            .call("POST", &format!("/api/plans/999999/steps/first/{action}"))
            .await;
        assert_eq!(unknown_plan.status, 404, "{}", unknown_plan.body);
        for (pr, status) in [
            ("7", 404),
            ("https://github.com/o/r/pull/7", 404),
            ("nope", 400),
        ] {
            let body = json!({ "pr": pr }).to_string();
            let answer = request(
                boss.port,
                "POST",
                &format!("/api/pr/{action}"),
                &boss.host,
                Some(&boss.token),
                Some(&body),
            )
            .await;
            assert_eq!(answer.status, status, "{pr}: {}", answer.body);
            assert!(answer.json()["error"].is_string(), "{}", answer.body);
        }
    }
    let profile = Profile::open_in(rig.home.path(), "boss").unwrap();
    let audited = proofkin::audit::AuditLog::read_records(&profile.audit_path(), 100).unwrap();
    assert!(
        !audited
            .iter()
            .any(|r| matches!(r, proofkin::audit::AuditRecord::MergeHold(_))),
        "a refused hold was audited"
    );
    rig.open("first", 1);
    boss.agent.shutdown().await;
}

/// Issue #1125: Hold all merges in the Plans card: off by default; holding saves who and
/// when to the profile, is audited, and is refused when already so; releasing it is audited
/// too.
#[tokio::test]
async fn holding_all_merges_is_saved_to_the_profile_audited_and_released() {
    use proofkin::audit::{AuditRecord, MergeHoldEvent};

    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    let (page, server) = signoff_page(profile.clone(), None).await;
    let path = "/api/plans/merge-freeze";
    assert!(page.call("GET", path, None).await.json()["freeze"].is_null());
    let frozen = page
        .call("PUT", path, Some(json!({ "frozen": true })))
        .await;
    assert_eq!(frozen.status, 200, "{}", frozen.body);
    assert_eq!(frozen.json()["freeze"]["by"], "you");
    assert!(frozen.json()["freeze"]["at_ms"].as_u64().unwrap() > 0);
    assert!(frozen.json()["message"].is_string());
    assert_eq!(
        profile
            .reload()
            .unwrap()
            .config
            .plan_merge_freeze
            .unwrap()
            .by,
        "you"
    );
    assert_eq!(
        page.call("GET", path, None).await.json()["freeze"]["by"],
        "you"
    );
    let again = page
        .call("PUT", path, Some(json!({ "frozen": true })))
        .await;
    assert_eq!(again.status, 409, "{}", again.body);
    assert!(
        again.json()["error"]
            .as_str()
            .unwrap()
            .contains("already held")
    );
    let invalid = page
        .call("PUT", path, Some(json!({ "frozen": "yes" })))
        .await;
    assert_eq!(invalid.status, 400, "{}", invalid.body);
    let thawed = page
        .call("PUT", path, Some(json!({ "frozen": false })))
        .await;
    assert_eq!(thawed.status, 200, "{}", thawed.body);
    assert!(thawed.json()["freeze"].is_null());
    assert!(profile.reload().unwrap().config.plan_merge_freeze.is_none());
    let again = page
        .call("PUT", path, Some(json!({ "frozen": false })))
        .await;
    assert_eq!(again.status, 409, "{}", again.body);
    let audited: Vec<(MergeHoldEvent, String)> = AuditLog::read_records(&profile.audit_path(), 100)
        .unwrap()
        .into_iter()
        .filter_map(|record| match record {
            AuditRecord::MergeHold(hold) => Some((hold.merge_hold, hold.by)),
            _ => None,
        })
        .collect();
    assert_eq!(
        audited,
        [
            (MergeHoldEvent::Freeze, "you".to_owned()),
            (MergeHoldEvent::Thaw, "you".to_owned()),
        ]
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

/// Issue #1198: a hold or release records where it came from, the web UI, the command line
/// (`proofkin plans merge`, through the running web UI) or another client of the API, and the
/// activity line says so.
#[tokio::test]
async fn a_merge_hold_or_release_records_where_it_came_from_and_the_activity_says_so() {
    use proofkin::audit::{AuditRecord, MergeHoldEvent, MergeHoldFrom};

    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    let (page, server) = signoff_page(profile.clone(), None).await;
    let path = "/api/plans/merge-freeze";
    let held = page
        .call(
            "PUT",
            path,
            Some(json!({ "frozen": true, "from": "web_ui" })),
        )
        .await;
    assert_eq!(held.status, 200, "{}", held.body);
    let said = ui::freeze_merges_in_running_ui(&profile, false)
        .await
        .unwrap();
    assert!(said.is_some_and(|said| said.starts_with("Released every merge")));
    let api = page
        .call("PUT", path, Some(json!({ "frozen": true })))
        .await;
    assert_eq!(api.status, 200, "{}", api.body);
    let unknown = page
        .call(
            "PUT",
            path,
            Some(json!({ "frozen": false, "from": "mail" })),
        )
        .await;
    assert_eq!(unknown.status, 400, "{}", unknown.body);
    let audited: Vec<(MergeHoldEvent, Option<MergeHoldFrom>)> =
        AuditLog::read_records(&profile.audit_path(), 100)
            .unwrap()
            .into_iter()
            .filter_map(|record| match record {
                AuditRecord::MergeHold(hold) => Some((hold.merge_hold, hold.from)),
                _ => None,
            })
            .collect();
    assert_eq!(
        audited,
        [
            (MergeHoldEvent::Freeze, Some(MergeHoldFrom::WebUi)),
            (MergeHoldEvent::Thaw, Some(MergeHoldFrom::CommandLine)),
            (MergeHoldEvent::Freeze, Some(MergeHoldFrom::Api)),
        ]
    );
    let lines = [
        "All merges held by you from the web UI",
        "All merges released (single holds stay) by you from the command line",
        "All merges held by you from the API",
    ];
    tokio::time::timeout(wait(), async {
        loop {
            let feed = resume_feed(&page).await;
            if lines
                .iter()
                .all(|line| feed.iter().any(|text| text == line))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the activity says where: {:?}", lines));
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

/// Issue #1309: a running step's card offers Move to…, whose dialog says its peer stops it
/// first (and that a pull request step's open pull request is taken over where it goes) and
/// sends the reason given; Pause step while a pull request step's round runs asks first and
/// says that round stops, and Resume step goes on (tests/step_move.test.cjs, run in node).
#[test]
fn a_running_steps_card_moves_it_and_pausing_a_round_asks_first() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/step_move.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the step move card tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #1309: a plan's card offers Move to… for its steps that haven't ended, and a peer's
/// card Move its steps to… for every plan step on it; the Move dialog says running steps stop
/// first, leaves out the peer itself, sends where to and why to the API, and shows a refusal
/// in the server's words (tests/group_move.test.cjs, run in node).
#[test]
fn a_plans_and_a_peers_cards_move_their_steps() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/group_move.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the group move card tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #1125, #1198: a pull request step's card says its merge is held, by whom and since
/// when, and whether it is ready; it offers Hold merge ("Holding…" while it asks) next to Pause
/// step, and once held, Release hold… in the notice of the hold, not in Hold merge's place: it
/// asks first, Cancel releases nothing, and it says "Releasing…" while it asks. With every merge
/// held each card says so (tests/merge_holds.test.cjs, run in node).
#[test]
fn a_step_card_holds_its_merge_and_releases_it_from_the_hold_notice_after_asking() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/merge_holds.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the merge hold card tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

#[tokio::test]
async fn the_boss_signs_a_delegated_review_and_records_it_on_the_card_feed_and_audit() {
    use proofkin::plan::StepState;
    use proofkin::runs::RunRecord;

    let (home, repo) = (tempfile::tempdir().unwrap(), git_repo());
    let profile = signoff_profile(home.path());
    let (worker, _) = signoff_worker_with(&profile, repo.path(), Access::Full).await;
    let model = Arc::new(SignoffReviewer::new([Ok(
        "APPROVE\nChecked feature.txt and the repo check.",
    )]));
    let (page, server) =
        signoff_page_with_executor(profile.clone(), Some(&worker), Some(model.clone())).await;
    let path = "/api/plans/delegate";
    assert_eq!(page.call("GET", path, None).await.json()["enabled"], false);
    let set = page
        .call("PUT", path, Some(json!({ "enabled": true })))
        .await;
    assert_eq!(set.status, 200, "{}", set.body);
    assert_eq!(set.json()["enabled"], true);
    assert!(profile.reload().unwrap().config.delegate_signoffs);
    submit_review_plan(&page, "impl @worker:app verify=repo build it\nok after impl approve @me Review the feature and repository check.").await;

    let runs = runs_listed(page.port, &page.token, 1).await;
    let run = RunRecord::load(&profile.runs_dir(), runs[0]["id"].as_str().unwrap()).unwrap();
    let StepState::Done {
        output,
        evidence: Some(evidence),
        verified,
        ..
    } = &run.steps[1].state
    else {
        panic!("expected a signed approval: {:?}", run.steps[1].state);
    };
    let expected = "Approved by boss (delegated): Checked feature.txt and the repo check.";
    assert_eq!(output, expected);
    assert!(*verified && evidence.delegated);
    assert_eq!(evidence.approved, Some(true));
    assert_eq!(evidence.provider, Some(Provider::Copilot));
    assert_eq!(evidence.model.as_deref(), Some("boss-reviewer-v2"));
    evidence.verify(&page.agent.id(), output).unwrap();
    let state = page.call("GET", "/api/state", None).await.json();
    assert!(
        state["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["step"] == "ok" && t["output"] == expected)
    );
    assert!(state["feed"].as_array().unwrap().iter().any(|item| {
        item["text"]
            .as_str()
            .is_some_and(|text| text.contains(expected) && text.contains("boss-reviewer-v2"))
    }));
    let audit = page.call("GET", "/api/audit", None).await.json();
    assert_eq!(audit["entries"][0]["model"], "boss-reviewer-v2");
    assert_eq!(
        audit["entries"][0]["approval_note"],
        "Checked feature.txt and the repo check."
    );
    assert_eq!(audit["entries"][0]["provider"], "copilot");
    let prompts = model.prompts.lock().unwrap().clone();
    assert_eq!(prompts.len(), 1);
    for text in [
        "Rule for external content",
        "Review the feature and repository check.",
        "built it",
        "`repo`: passed",
        "feature.txt",
        "+built",
    ] {
        assert!(
            prompts[0].contains(text),
            "missing {text:?}: {}",
            prompts[0]
        );
    }
    assert!(prompts[0].contains(r#"<external_content source="step:impl peer:worker patch">"#));
    let set = page
        .call("PUT", path, Some(json!({ "enabled": false })))
        .await;
    assert_eq!(set.status, 200, "{}", set.body);
    assert_eq!(page.call("GET", path, None).await.json()["enabled"], false);
    assert!(!profile.reload().unwrap().config.delegate_signoffs);
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

#[tokio::test]
async fn turning_on_delegated_sign_offs_in_plans_reviews_a_waiting_sign_off() {
    use proofkin::evidence::Evidence;

    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    let gate = Arc::new(Semaphore::new(0));
    let mut model = SignoffReviewer::new([Ok("APPROVE\nChecked the waiting sign-off.")]);
    model.gate = Some(gate.clone());
    let model = Arc::new(model);
    let (page, server) = signoff_page_with_executor(profile, None, Some(model.clone())).await;
    submit_review_plan(&page, "ok approve @me Review this waiting sign-off").await;
    let approval =
        delegated_handoff(&page, "delegated sign-offs were off when this was asked").await;
    assert!(model.prompts.lock().unwrap().is_empty());

    let set = page
        .call(
            "PUT",
            "/api/plans/delegate",
            Some(json!({ "enabled": true })),
        )
        .await;
    assert_eq!(set.status, 200, "{}", set.body);
    wait_until("the boss reviews the waiting sign-off", || {
        !model.prompts.lock().unwrap().is_empty()
    })
    .await;
    let state = page.call("GET", "/api/state", None).await.json();
    let pending = &state["approvals"][0];
    assert_eq!(approval, format!("/api/approvals/{}", pending["id"]));
    assert!(pending["delegation_error"].is_null(), "{pending}");
    gate.add_permits(1);

    let runs = runs_listed(page.port, &page.token, 1).await;
    let id = runs[0]["id"].as_str().unwrap();
    let saved = page
        .call("GET", &format!("/api/runs/{id}/file"), None)
        .await;
    assert_eq!(saved.status, 200, "{}", saved.body);
    let saved = saved.json();
    let step = &saved["steps"][0]["state"];
    let output = step["output"].as_str().unwrap();
    assert_eq!(
        output,
        "Approved by boss (delegated): Checked the waiting sign-off."
    );
    assert_eq!(step["verified"], true);
    let evidence: Evidence = serde_json::from_value(step["evidence"].clone()).unwrap();
    assert!(evidence.delegated);
    assert_eq!(evidence.approved, Some(true));
    evidence.verify(&page.agent.id(), output).unwrap();
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

#[tokio::test]
async fn enabling_delegated_sign_offs_in_the_profile_reviews_only_open_sign_offs() {
    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    let model = Arc::new(SignoffReviewer::new([
        Ok("APPROVE\nChecked the work."),
        Ok("APPROVE\nChecked the work."),
    ]));
    let (page, server) =
        signoff_page_with_executor(profile.clone(), None, Some(model.clone())).await;
    page.agent
        .watch_models(profile.clone(), None, Duration::from_millis(50));
    submit_review_plan(&page, "owner approve @me The owner will answer this").await;
    let off = "delegated sign-offs were off when this was asked";
    let owner = delegated_handoff(&page, off).await;
    let plan = page
        .call(
            "POST",
            "/api/plans",
            Some(json!({
                "text": "track: off\nretro: off\nwithdrawn approve @me This plan will be cancelled"
            })),
        )
        .await;
    assert_eq!(plan.status, 200, "{}", plan.body);
    let task = format!("/api/tasks/{}", plan.json()["steps"]["withdrawn"]);
    for text in [
        "first approve @me Review the first result",
        "second approve @me Review the second result",
    ] {
        submit_review_plan(&page, text).await;
    }
    wait_until("four open sign-offs with delegation off", || {
        let approvals = page.agent.approvals();
        approvals.len() == 4
            && approvals
                .iter()
                .all(|approval| approval.delegation_error.as_deref() == Some(off))
    })
    .await;
    let answer = page
        .call(
            "POST",
            &owner,
            Some(json!({ "approved": true, "note": "Owner note" })),
        )
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    let cancelled = page.call("DELETE", &task, None).await;
    assert_eq!(cancelled.status, 200, "{}", cancelled.body);
    assert_eq!(page.agent.approvals().len(), 2);
    assert!(model.prompts.lock().unwrap().is_empty());

    // This writes profile.json the same way `proofkin plans delegate on` does.
    profile.set_delegate_signoffs(true).unwrap();
    runs_listed(page.port, &page.token, 4).await;
    assert!(page.agent.approvals().is_empty());
    let prompts = model.prompts.lock().unwrap().clone();
    assert_eq!(prompts.len(), 2);
    for criteria in ["Review the first result", "Review the second result"] {
        assert!(prompts.iter().any(|prompt| prompt.contains(criteria)));
    }
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

#[tokio::test]
async fn delegated_changes_redo_work_and_wait_when_the_rounds_are_used_up() {
    let (home, repo) = (tempfile::tempdir().unwrap(), git_repo());
    let profile = signoff_profile(home.path());
    profile.set_delegate_signoffs(true).unwrap();
    let (worker, redo) = signoff_worker(&profile, repo.path()).await;
    redo.add_permits(1);
    let note = "In changes.txt write: a line from the delegated review.";
    let model = Arc::new(SignoffReviewer::new([
        Ok("CHANGES\nIn changes.txt write: a line from the delegated review."),
        Ok("CHANGES\nThe changelog still needs more detail."),
    ]));
    let (page, server) =
        signoff_page_with_executor(profile.clone(), Some(&worker), Some(model.clone())).await;
    submit_review_plan(
        &page,
        "impl @worker:app build it\nok after impl approve @me changes=1 Review it",
    )
    .await;
    let approval = delegated_handoff(&page, "no change rounds are left").await;
    let prompts = model.prompts.lock().unwrap().clone();
    let added = "+a line from the delegated review.";
    assert_eq!(prompts.len(), 2);
    assert!(prompts[1].contains(note) && prompts[1].contains(added));
    let shown = get_signoff_changes(&page, &approval).await;
    assert!(shown["steps"][0]["patch"].as_str().unwrap().contains(added));
    let audit = AuditLog::read(&profile.audit_path(), 10).unwrap();
    assert_eq!(audit.len(), 1, "only the first answer was used: {audit:?}");
    assert_eq!(audit[0].approval_note.as_deref(), Some(note));
    assert!(
        audit[0]
            .origin
            .as_deref()
            .unwrap()
            .ends_with("asked for changes")
    );
    let response = page
        .call("POST", &approval, Some(json!({ "approved": true })))
        .await;
    assert_eq!(response.status, 200, "{}", response.body);
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

#[tokio::test]
async fn restarting_a_pending_sign_off_does_not_restore_spent_change_rounds() {
    let (home, repo) = (tempfile::tempdir().unwrap(), git_repo());
    let profile = signoff_profile(home.path());
    let (worker, redo) = signoff_worker(&profile, repo.path()).await;
    redo.add_permits(2);
    let (page, server) = signoff_page(profile.clone(), Some(&worker)).await;
    submit_review_plan(
        &page,
        "impl @worker:app build it\nok after impl approve @me changes=2 Review it",
    )
    .await;
    let first = open_signoff(&page).await;
    let response = page
        .call(
            "POST",
            &first,
            Some(json!({
                "approved": false, "changes": true, "note": "Add a changelog line."
            })),
        )
        .await;
    assert_eq!(response.status, 200, "{}", response.body);
    assert_ne!(open_signoff(&page).await, first);
    page.agent.shutdown().await;
    server.stopped().await.unwrap();

    profile.set_delegate_signoffs(true).unwrap();
    let gate = Arc::new(Semaphore::new(0));
    let mut model = SignoffReviewer::new([
        Ok("CHANGES\nAdd more detail in changes.txt."),
        Ok("CHANGES\nThere still isn't enough detail."),
    ]);
    model.gate = Some(gate.clone());
    let (page, server) =
        signoff_page_with_executor(profile.clone(), Some(&worker), Some(Arc::new(model))).await;
    gate.add_permits(2);
    delegated_handoff(&page, "no change rounds are left").await;
    let entries = AuditLog::read(&profile.audit_path(), 10).unwrap();
    assert_eq!(
        entries.len(),
        1,
        "only one delegated round remained: {entries:?}"
    );
    assert_eq!(
        entries[0].approval_note.as_deref(),
        Some("Add more detail in changes.txt.")
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

#[tokio::test]
async fn opt_outs_and_microsoft_365_changes_leave_sign_offs_for_the_owner() {
    use proofkin::profile::{WorkIqAccount, WorkIqChanges, WorkIqConnection};

    let (home, repo) = (tempfile::tempdir().unwrap(), git_repo());
    let mut profile = signoff_profile(home.path());
    profile.config.delegate_signoffs = true;
    profile.config.workiq = Some(WorkIqAccount {
        connection: WorkIqConnection::Cli {
            account: Some("owner@example.com".into()),
            program: None,
        },
        upn: "owner@example.com".into(),
        display_name: "Owner".into(),
        tenant_id: String::new(),
        added: 0,
    });
    profile.config.workiq_changes = Some(WorkIqChanges::default());
    profile.save().unwrap();
    let (worker, _) = signoff_worker(&profile, repo.path()).await;
    let model = Arc::new(SignoffReviewer::new([Ok(
        "APPROVE\nThe model should not be asked.",
    )]));
    let (page, server) =
        signoff_page_with_executor(profile, Some(&worker), Some(model.clone())).await;
    for text in [
        "ok approve @me delegate=off Review this yourself",
        "delegate: off\nok approve @me Review this yourself",
        "draft @worker:app build it\nok after draft approve @me Sign off the changes\nsend after ok @workiq apply=draft",
    ] {
        submit_review_plan(&page, text).await;
        let approval = open_signoff(&page).await;
        // Reject so the proposed Microsoft 365 changes are never applied.
        let result = page
            .call(
                "POST",
                &approval,
                Some(json!({ "approved": false, "note": "Owner review" })),
            )
            .await;
        assert_eq!(result.status, 200, "{text}: {}", result.body);
    }
    assert!(model.prompts.lock().unwrap().is_empty());
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

#[test]
fn the_plan_parser_accepts_only_delegate_off_on_signoffs_and_pull_request_steps() {
    use proofkin::plan::Plan;

    let plan =
        Plan::parse("impl @worker:app Build\nship after impl pr @worker:app delegate=off Publish")
            .unwrap();
    assert!(plan.steps[1].delegate_off);
    for (text, reason) in [
        (
            "impl @worker:app Build\nship after impl pr @worker:app delegate=on Publish",
            "only takes 'off'",
        ),
        ("delegate: on\nok approve @me Review", "only takes 'off'"),
        ("ok approve @me delegate=on Review", "only takes 'off'"),
        ("impl @worker:app delegate=off Build", "only for sign-offs"),
    ] {
        assert!(Plan::parse(text).unwrap_err().to_string().contains(reason));
    }
}

#[tokio::test]
async fn the_owners_answer_wins_while_the_delegate_is_reviewing() {
    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    profile.set_delegate_signoffs(true).unwrap();
    let gate = Arc::new(Semaphore::new(0));
    let mut model = SignoffReviewer::new([Ok("APPROVE\nModel note")]);
    model.gate = Some(gate.clone());
    let model = Arc::new(model);
    let (page, server) =
        signoff_page_with_executor(profile.clone(), None, Some(model.clone())).await;
    submit_review_plan(&page, "ok approve @me Review it").await;
    let approval = open_signoff(&page).await;
    wait_until("the model is reviewing", || {
        !model.prompts.lock().unwrap().is_empty()
    })
    .await;
    let result = page
        .call(
            "POST",
            &approval,
            Some(json!({ "approved": true, "note": "Owner note" })),
        )
        .await;
    assert_eq!(result.status, 200, "{}", result.body);
    gate.add_permits(1);
    runs_listed(page.port, &page.token, 1).await;
    let state = page.call("GET", "/api/state", None).await.json();
    assert!(
        state["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["output"] == "Approved by boss: Owner note")
    );
    assert!(
        AuditLog::read(&profile.audit_path(), 10)
            .unwrap()
            .is_empty()
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

#[tokio::test]
async fn a_model_failure_or_incomplete_review_leaves_the_sign_off_open_with_a_reason() {
    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    profile.set_delegate_signoffs(true).unwrap();
    let model = Arc::new(SignoffReviewer::new([
        Err("fake model is offline"),
        Ok("INCOMPLETE\nThe reader couldn't show the rest of the patch."),
    ]));
    let (page, server) =
        signoff_page_with_executor(profile.clone(), None, Some(model.clone())).await;
    for reason in [
        "fake model is offline",
        "The reader couldn't show the rest of the patch.",
    ] {
        submit_review_plan(&page, "ok approve @me Review it").await;
        let approval = delegated_handoff(&page, reason).await;
        let result = page
            .call("POST", &approval, Some(json!({ "approved": true })))
            .await;
        assert_eq!(result.status, 200, "{}", result.body);
    }
    assert_eq!(model.prompts.lock().unwrap().len(), 2);
    assert!(
        AuditLog::read(&profile.audit_path(), 10)
            .unwrap()
            .is_empty()
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

#[tokio::test]
async fn a_blocked_delegated_review_retries_once_then_names_copilots_filter() {
    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    profile.set_delegate_signoffs(true).unwrap();
    let model = Arc::new(SignoffReviewer::new([
        Ok(FILTERED_REVIEW),
        Ok(FILTERED_REVIEW),
    ]));
    let (page, server) =
        signoff_page_with_executor(profile.clone(), None, Some(model.clone())).await;
    submit_review_plan(&page, "ok approve @me Review it").await;
    let blocked = "the model's answer was blocked by Copilot's content filtering";
    let approval = delegated_handoff(&page, blocked).await;
    let prompts = model.prompts.lock().unwrap().clone();
    assert_eq!(prompts.len(), 2);
    let instruction = "Name files and line numbers instead of quoting code.";
    assert!(!prompts[0].contains(instruction));
    assert!(prompts[1].contains(instruction));
    let audit = AuditLog::read(&profile.audit_path(), 10).unwrap();
    assert_eq!(audit.len(), 1);
    let error = audit[0].error.as_deref().unwrap();
    assert!(error.starts_with(blocked) && error.contains(FILTERED_REVIEW));
    let result = page
        .call("POST", &approval, Some(json!({ "approved": true })))
        .await;
    assert_eq!(result.status, 200, "{}", result.body);
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

#[tokio::test]
async fn an_unreadable_delegated_review_shows_a_safe_excerpt_on_the_card_and_in_audit() {
    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    profile.set_delegate_signoffs(true).unwrap();
    let padding = "é".repeat(148);
    let secret_tail = "a".repeat(36);
    let reply = format!(
        "**APPROVE**\nChecked\t{padding} ghp_{esc}{secret_tail}{bell} and more after the limit",
        esc = char::from(27),
        bell = char::from(7),
    );
    let model = Arc::new(SignoffReviewer::new([]));
    model
        .replies
        .lock()
        .unwrap()
        .extend([Ok(reply.clone()), Ok(reply)]);
    let (page, server) =
        signoff_page_with_executor(profile.clone(), None, Some(model.clone())).await;
    submit_review_plan(&page, "ok approve @me Review it").await;
    delegated_handoff(&page, "; reply: **APPROVE** Checked").await;
    assert_eq!(model.prompts.lock().unwrap().len(), 2);
    let state = page.call("GET", "/api/state", None).await.json();
    let reason = state["approvals"][0]["delegation_error"].as_str().unwrap();
    let excerpt = reason.split_once("; reply: ").unwrap().1;
    assert_eq!(excerpt.chars().count(), 200);
    assert!(excerpt.contains("[REDACTED:github-token]"), "{excerpt}");
    assert!(!excerpt.contains("ghp_") && !reason.chars().any(char::is_control));
    let audit = AuditLog::read(&profile.audit_path(), 10).unwrap();
    assert_eq!(audit.len(), 1);
    assert_eq!(audit[0].outcome, proofkin::audit::Outcome::Failed);
    assert_eq!(audit[0].error.as_deref(), Some(reason));
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

#[tokio::test]
async fn a_retry_that_approves_signs_as_the_delegate_at_the_owners_effort() {
    use proofkin::evidence::Evidence;

    let home = tempfile::tempdir().unwrap();
    let mut profile = signoff_profile(home.path());
    profile.config.delegate_signoffs = true;
    profile
        .config
        .models
        .entry(Provider::Copilot)
        .or_default()
        .effort = Some("high".into());
    profile.save().unwrap();
    let mut model = SignoffReviewer::new([Ok(FILTERED_REVIEW), Ok("APPROVE\nChecked it.")]);
    model.expected_effort = "high";
    let model = Arc::new(model);
    let (page, server) = signoff_page_with_executor(profile, None, Some(model.clone())).await;
    submit_review_plan(&page, "ok approve @me Review it").await;
    let runs = runs_listed(page.port, &page.token, 1).await;
    let id = runs[0]["id"].as_str().unwrap();
    let saved = page
        .call("GET", &format!("/api/runs/{id}/file"), None)
        .await;
    assert_eq!(saved.status, 200, "{}", saved.body);
    let saved = saved.json();
    let step = &saved["steps"][0]["state"];
    let output = step["output"].as_str().unwrap();
    assert_eq!(output, "Approved by boss (delegated): Checked it.");
    assert_eq!(step["verified"], true);
    let evidence: Evidence = serde_json::from_value(step["evidence"].clone()).unwrap();
    assert!(evidence.delegated);
    assert_eq!(evidence.approved, Some(true));
    evidence.verify(&page.agent.id(), output).unwrap();
    assert_eq!(model.prompts.lock().unwrap().len(), 2);
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

#[tokio::test]
async fn delegated_review_leaves_a_patch_over_four_mb_for_the_owner() {
    let (home, repo) = (tempfile::tempdir().unwrap(), git_repo());
    let profile = signoff_profile(home.path());
    profile.set_delegate_signoffs(true).unwrap();
    let (worker, _) = signoff_worker(&profile, repo.path()).await;
    let model = Arc::new(SignoffReviewer::new([]));
    let (page, server) =
        signoff_page_with_executor(profile.clone(), Some(&worker), Some(model.clone())).await;
    submit_review_plan(
        &page,
        "impl @worker:app build oversized patch\nok after impl approve @me changes=3 Review it",
    )
    .await;
    let approval = delegated_handoff(
        &page,
        "step impl isn't available for review (limit 4 MB): too large to send",
    )
    .await;
    let shown = get_signoff_changes(&page, &approval).await;
    assert!(shown["steps"][0]["patch"].is_null());
    assert_eq!(
        shown["steps"][0]["reason"],
        "too large to send: see the branch"
    );
    assert!(model.prompts.lock().unwrap().is_empty());
    assert!(
        AuditLog::read(&profile.audit_path(), 10)
            .unwrap()
            .is_empty()
    );
    let response = page
        .call("POST", &approval, Some(json!({ "approved": true })))
        .await;
    assert_eq!(response.status, 200, "{}", response.body);
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

#[tokio::test]
async fn an_owner_signoff_shows_the_workers_signed_patch_and_file_counts() {
    let (home, repo) = (tempfile::tempdir().unwrap(), git_repo());
    std::fs::write(repo.path().join("feature.txt"), b"old").unwrap();
    std::fs::write(repo.path().join("changes.txt"), b"changelog").unwrap();
    git(repo.path(), &["add", "-A"]);
    git(
        repo.path(),
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "seed",
        ],
    );
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (worker, _) = signoff_worker(&profile, repo.path()).await;
    let (page, server) = signoff_page(profile, Some(&worker)).await;
    let plan = format!(
        "{SIGNOFF_PLAN}
review after ok,impl @worker:app apply=impl review it
final after review approve @me Sign off the review"
    );
    let approval = start_signoff(&page, &plan).await;
    let changes = get_signoff_changes(&page, &approval).await;
    let steps = changes["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 1, "{changes}");
    let step = &steps[0];
    assert_eq!(step["step"], "impl");
    assert_eq!(step["peer"], "worker");
    assert_eq!(
        step["files"],
        json!([{ "path": "feature.txt", "added": 1, "removed": 1 }])
    );
    assert_eq!(step["verified"], true);
    let patch = step["patch"].as_str().unwrap();
    assert!(
        patch.contains("-old") && patch.contains("+built"),
        "{patch}"
    );

    let answer = page
        .call("POST", &approval, Some(json!({ "approved": true })))
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(
        page.call("GET", &format!("{approval}/changes"), None)
            .await
            .status,
        404
    );
    // The next sign-off is after the review, not impl. It still covers the work applied.
    let approval = open_signoff(&page).await;
    let changes = get_signoff_changes(&page, &approval).await;
    let steps = changes["steps"].as_array().unwrap();
    assert_eq!(steps[0]["step"], "impl", "{changes}");
    assert_eq!(steps[0]["patch"], patch);
    assert!(steps.iter().all(|s| s["verified"] == true), "{changes}");
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

#[tokio::test]
async fn the_plan_card_distinguishes_a_review_redo_from_its_waiting_signoff() {
    let (home, repo) = (tempfile::tempdir().unwrap(), git_repo());
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (worker, redo) = signoff_worker_with(&profile, repo.path(), Access::Full).await;
    let (page, server) = signoff_page(profile, Some(&worker)).await;
    let first = start_signoff(
        &page,
        "fix @worker:app verify=repo attempts=3 build it\nreview after fix approve @me changes=3 Sign it",
    )
    .await;
    let answer = page
        .call(
            "POST",
            &first,
            Some(json!({
                "approved": false,
                "changes": true,
                "note": "Add a <changelog> line\nMore detail on the second line",
            })),
        )
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body);

    // Hold the redo open until its peer's attempt text has replaced the initial progress.
    let while_redoing = tokio::time::timeout(wait(), async {
        loop {
            let state = page.call("GET", "/api/state", None).await.json();
            if state["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .any(|task| task["step"] == "fix" && task["progress"]["attempt"] == 1)
            {
                return state["tasks"].clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the worker is on its first attempt of the redo");
    redo.add_permits(1);
    assert_ne!(open_signoff(&page).await, first);
    let asked_again = page.call("GET", "/api/state", None).await.json();

    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("review_redo.test.cjs");
    let out = std::process::Command::new("node")
        .arg(cases)
        .arg(json!([while_redoing, asked_again["tasks"]]).to_string())
        .output()
        .expect("node must be installed to run the plan card tests");
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

#[tokio::test]
async fn a_signoff_withholds_a_patch_altered_after_signing() {
    let (home, repo) = (tempfile::tempdir().unwrap(), git_repo());
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (worker, _) = signoff_worker(&profile, repo.path()).await;
    let (page, server) = signoff_page(profile.clone(), Some(&worker)).await;
    let approval = start_signoff(&page, SIGNOFF_PLAN).await;
    assert_eq!(
        get_signoff_changes(&page, &approval).await["steps"][0]["verified"],
        true
    );

    // Alter the patch the waiting run kept for a restart, leaving the signed evidence alone.
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    let progress = std::fs::read_dir(profile.runs_in_progress_dir())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let mut kept: Value = serde_json::from_slice(&std::fs::read(&progress).unwrap()).unwrap();
    let patch = kept["patches"]["impl"].as_str().unwrap();
    kept["patches"]["impl"] = json!(patch.replace("+built", "+altered"));
    std::fs::write(progress, serde_json::to_vec(&kept).unwrap()).unwrap();

    let (page, server) = signoff_page(profile, None).await;
    let approval = open_signoff(&page).await;
    let changes = get_signoff_changes(&page, &approval).await;
    assert_eq!(
        changes,
        json!({ "steps": [{
        "step": "impl", "peer": "worker",
        "files": [{ "path": "feature.txt", "added": null, "removed": null }],
        "verified": false, "patch": null, "reason": "the patch isn't the one its peer signed"
    }] })
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

#[tokio::test]
async fn a_signoff_with_no_earlier_work_lists_no_changes() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (page, server) = signoff_page(profile, None).await;
    let approval = start_signoff(&page, "ok approve @me Decide").await;
    assert_eq!(
        get_signoff_changes(&page, &approval).await,
        json!({ "steps": [] })
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

struct StoppingProvider;

#[async_trait]
impl Executor for StoppingProvider {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, _task: &LlmTask, _ctx: &TaskContext) -> anyhow::Result<Ran> {
        anyhow::bail!("the provider is unavailable")
    }
}

async fn auto_resume_worker(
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

async fn connect_resume_worker(page: &ChatPage, name: &str, worker: &Agent) {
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

async fn auto_resume_plan(page: &ChatPage, text: &str) {
    let text = format!("retro: off\n{text}");
    let answer = page
        .call("POST", "/api/plans", Some(json!({ "text": text })))
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
}

async fn advance_resume_wait(seconds: u64) {
    // Keep clocks real for the network I/O; only advance the boss's retry timer here.
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(seconds)).await;
    tokio::time::resume();
}

async fn saved_resume_run(page: &ChatPage, count: usize) -> Vec<Value> {
    runs_listed(page.port, &page.token, count).await
}

async fn resume_feed(page: &ChatPage) -> Vec<String> {
    page.call("GET", "/api/state", None).await.json()["feed"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|line| line["text"].as_str().map(str::to_owned))
        .collect()
}

#[test]
fn the_sleep_warning_button_sets_always_in_the_plans_card() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("keep_awake.test.cjs"))
        .arg(root.join("ui").join("app.js"))
        .output()
        .expect("node must be installed to run the keep-awake button test");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

#[tokio::test]
async fn the_keep_awake_card_round_trips_mode_and_updates_its_work_counts() {
    use proofkin::profile::KeepAwake;

    async fn counts(events: &mut Lines<BufReader<TcpStream>>, plans: usize, tasks: usize) {
        tokio::time::timeout(wait(), async {
            loop {
                let update = next_chat_event(events, false).await;
                if update["type"] == "keep-awake"
                    && update["keep_awake"]
                        == json!({
                            "mode": "off", "status": "off", "plans": plans, "peer_tasks": tasks,
                        })
                {
                    return;
                }
            }
        })
        .await
        .expect("the Plans card received its new work counts");
    }

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (peer, _events) = auto_resume_worker(&profile, "peer", SecretKey::generate(), Echo).await;
    let mut config = AgentConfig::new("boss", profile.identity().unwrap());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.keep_awake_profile = Some(profile.clone());
    config.executor = Some(Arc::new(Echo));
    config
        .trust
        .allow(signoff_peer_with("peer", peer.id(), Access::Full));
    config.shares.add("app", home.path(), Access::Full).unwrap();
    let (agent, events) = Agent::bind(config).await.unwrap();
    let server = ui::start(
        agent.clone(),
        events,
        UiInfo {
            profile: profile.clone(),
            network: Network::Local,
            serving: true,
            access: Access::Full,
            workspace: home.path().to_path_buf(),
            providers: vec![Provider::Copilot],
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
    let path = "/api/plans/keep-awake";
    let initial = page.call("GET", path, None).await;
    assert_eq!(initial.status, 200);
    assert_eq!(initial.json()["mode"], "plugged-in");
    let invalid = page
        .call("PUT", path, Some(json!({ "mode": "screen" })))
        .await;
    assert_eq!(invalid.status, 400);
    assert!(invalid.json()["error"].is_string());
    for (name, mode) in [
        ("always", KeepAwake::Always),
        ("plugged-in", KeepAwake::PluggedIn),
        ("off", KeepAwake::Off),
    ] {
        let saved = page.call("PUT", path, Some(json!({ "mode": name }))).await;
        assert_eq!(saved.status, 200, "{}", saved.body);
        assert_eq!(saved.json()["mode"], name);
        assert_eq!(page.call("GET", path, None).await.json(), saved.json());
        assert_eq!(profile.reload().unwrap().config.keep_awake, mode);
    }
    let idle = page.call("GET", path, None).await;
    assert_eq!(
        idle.json(),
        json!({ "mode": "off", "status": "off", "plans": 0, "peer_tasks": 0 })
    );
    page.agent.connect(peer.addr()).await.unwrap();
    wait_until("the requesting peer sees the boss", || {
        peer.peers()
            .iter()
            .any(|connected| connected.id == page.agent.id())
    })
    .await;
    let mut events = page.events("/api/events").await;
    auto_resume_plan(&page, "first approve @me Ready?").await;
    let approval = open_signoff(&page).await;
    counts(&mut events, 1, 0).await;

    let mut task = LlmTask::new(Provider::Copilot, "hang");
    task.share = Some("app".into());
    let task = peer.send_task(page.agent.id(), task, None).unwrap();
    counts(&mut events, 1, 1).await;
    drop(task);
    counts(&mut events, 1, 0).await;

    let approved = page
        .call("POST", &approval, Some(json!({ "approved": true })))
        .await;
    assert_eq!(approved.status, 200, "{}", approved.body);
    counts(&mut events, 0, 0).await;
    drop(events);
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    peer.shutdown().await;
}

/// The boss resumes a run whose squad step's only member stopped it as a machine stop (its
/// model's run stopped), on another member once one is available, and both runs link. (A
/// member that stops on purpose leaves the step waiting at the boss for another instead,
/// #1309.)
#[tokio::test]
async fn the_boss_resumes_after_a_squad_peer_stops_and_both_runs_link() {
    use proofkin::runs::RunRecord;

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (original, mut events) = auto_resume_worker(
        &profile,
        "original",
        SecretKey::generate(),
        StoppingProvider,
    )
    .await;
    let (page, server) = signoff_page(profile.clone(), None).await;
    connect_resume_worker(&page, "original", &original).await;
    // The pinned first result is signed; only the squad step gets a task again.
    auto_resume_plan(&page, "first approve @me Ready?\nwork #any:app hang").await;
    let signoff = open_signoff(&page).await;
    let answer = page
        .call("POST", &signoff, Some(json!({ "approved": true })))
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    tokio::time::timeout(wait(), async {
        while let Some(event) = events.recv().await {
            if matches!(event, proofkin::Event::TaskReceived { .. }) {
                return;
            }
        }
        panic!("the original peer did not start its squad step");
    })
    .await
    .expect("the original peer started its squad step");
    let runs = saved_resume_run(&page, 1).await;
    original.shutdown().await;
    let id = runs[0]["id"].as_str().unwrap();
    let earlier = RunRecord::load(&profile.runs_dir(), id).unwrap();

    let works = Gated {
        gates: Default::default(),
        started: Default::default(),
        ended: Default::default(),
        stopped: Default::default(),
    };
    let (replacement, _) =
        auto_resume_worker(&profile, "replacement", SecretKey::generate(), works).await;
    let replacement_profile = Profile::open_in(home.path(), "replacement").unwrap();
    replacement.set_paused(&replacement_profile, true).unwrap();
    connect_resume_worker(&page, "replacement", &replacement).await;
    wait_until("the replacement reports its pause", || {
        page.agent
            .peers()
            .iter()
            .any(|peer| peer.id == replacement.id() && peer.load.is_some_and(|load| load.paused))
    })
    .await;
    advance_resume_wait(4 * 60).await;
    assert_eq!(saved_resume_run(&page, 1).await.len(), 1);
    assert!(
        !resume_feed(&page)
            .await
            .iter()
            .any(|line| line.starts_with("resumed run "))
    );

    advance_resume_wait(61).await;
    let pending = profile.runs_dir().join(id).join("auto-resume.pending");
    assert!(
        pending.is_file(),
        "automatic resume waits for the paused member"
    );
    assert_eq!(saved_resume_run(&page, 1).await.len(), 1);
    replacement.set_paused(&replacement_profile, false).unwrap();

    let runs = saved_resume_run(&page, 2).await;
    let next = runs.iter().find(|r| r["resumes"] == id).unwrap();
    let next_id = next["id"].as_str().unwrap();
    let next_record = RunRecord::load(&profile.runs_dir(), next_id).unwrap();
    assert_eq!(next_record.steps[0].state, earlier.steps[0].state);
    assert_eq!(next_record.summary().steps_done, 2);
    assert_eq!(
        next_record.steps[1].step.target,
        earlier.steps[1].step.target
    );
    assert!(
        matches!(&next_record.steps[1].state, proofkin::plan::StepState::Done { peer, .. } if peer == "replacement")
    );
    let source = runs.iter().find(|r| r["id"] == id).unwrap();
    assert_eq!(source["resumed_by"], json!([next_id]));
    let message = next_record.automatic_resume.unwrap().message;
    assert!(message.starts_with(&format!(
        "resumed run {id} automatically: work stopped on original: "
    )));
    assert!(message.ends_with("; try 1 of 2"));
    assert!(resume_feed(&page).await.contains(&message));
    let details = page
        .call("GET", &format!("/api/runs/{next_id}"), None)
        .await
        .json();
    assert!(details["report"].as_str().unwrap().contains(&message));
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    replacement.shutdown().await;
}

#[tokio::test]
async fn the_boss_does_not_resume_checks_that_failed_all_attempts() {
    use proofkin::plan::StepState;
    use proofkin::runs::RunRecord;

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (worker, _) = auto_resume_worker(&profile, "worker", SecretKey::generate(), Echo).await;
    let (page, server) = signoff_page(profile.clone(), None).await;
    connect_resume_worker(&page, "worker", &worker).await;
    auto_resume_plan(&page, "check @worker:app verify=broken attempts=2 Do it").await;
    let runs = saved_resume_run(&page, 1).await;
    let id = runs[0]["id"].as_str().unwrap();
    let run = RunRecord::load(&profile.runs_dir(), id).unwrap();
    assert!(
        matches!(
            &run.steps[0].state,
            StepState::Failed { machine_stop: None, evidence: Some(e), .. }
                if e.attempts == 2 && !e.checks_passed()
        ),
        "{run:?}"
    );
    assert!(
        !profile
            .runs_dir()
            .join(id)
            .join("auto-resume.pending")
            .exists()
    );
    advance_resume_wait(301).await;
    assert_eq!(saved_resume_run(&page, 1).await.len(), 1);
    assert!(
        !resume_feed(&page)
            .await
            .iter()
            .any(|line| line.starts_with("resumed run "))
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

#[tokio::test]
async fn the_third_machine_stop_needs_the_owner_after_two_automatic_resumes() {
    use proofkin::runs::RunRecord;

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (worker, _) =
        auto_resume_worker(&profile, "worker", SecretKey::generate(), StoppingProvider).await;
    let (page, server) = signoff_page(profile.clone(), None).await;
    connect_resume_worker(&page, "worker", &worker).await;
    auto_resume_plan(&page, "work @worker:app Do it").await;
    let runs = saved_resume_run(&page, 1).await;
    let mut source = runs[0]["id"].as_str().unwrap().to_owned();
    for (count, delay) in [(2, 5), (3, 20)] {
        advance_resume_wait((delay - 1) * 60).await;
        assert_eq!(saved_resume_run(&page, count - 1).await.len(), count - 1);
        advance_resume_wait(61).await;
        let runs = saved_resume_run(&page, count).await;
        let next = runs.iter().find(|r| r["resumes"] == source).unwrap();
        source = next["id"].as_str().unwrap().to_owned();
        let run = RunRecord::load(&profile.runs_dir(), &source).unwrap();
        assert_eq!(run.automatic_resume.unwrap().try_number, count - 1);
    }
    let feed = resume_feed(&page).await;
    assert!(
        feed.iter()
            .any(|line| line.starts_with(&format!("run {source} needs the owner:")))
    );
    advance_resume_wait(1201).await;
    assert_eq!(saved_resume_run(&page, 3).await.len(), 3);
    assert!(
        !profile
            .runs_dir()
            .join(source)
            .join("auto-resume.pending")
            .exists()
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

#[tokio::test]
async fn plan_and_owner_opt_outs_leave_machine_stops_for_the_owner() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (worker, _) =
        auto_resume_worker(&profile, "worker", SecretKey::generate(), StoppingProvider).await;
    let (page, server) = signoff_page(profile.clone(), None).await;
    connect_resume_worker(&page, "worker", &worker).await;
    let setting = "/api/plans/auto-resume";
    assert_eq!(
        page.call("GET", setting, None).await.json(),
        json!({ "enabled": true })
    );
    auto_resume_plan(&page, "resume: off\nwork @worker:app Do it").await;
    saved_resume_run(&page, 1).await;
    advance_resume_wait(301).await;
    assert_eq!(saved_resume_run(&page, 1).await.len(), 1);

    let answer = page
        .call("PUT", setting, Some(json!({ "enabled": false })))
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert!(profile.reload().unwrap().config.auto_resume_off);
    auto_resume_plan(&page, "work @worker:app Do it").await;
    let runs = saved_resume_run(&page, 2).await;
    for run in &runs {
        let id = run["id"].as_str().unwrap();
        assert!(
            !profile
                .runs_dir()
                .join(id)
                .join("auto-resume.pending")
                .exists()
        );
        let detail = page
            .call("GET", &format!("/api/runs/{id}"), None)
            .await
            .json();
        assert_eq!(detail["resume"]["runs"], json!(["work"]));
    }
    advance_resume_wait(301).await;
    assert_eq!(saved_resume_run(&page, 2).await.len(), 2);
    assert!(
        !resume_feed(&page)
            .await
            .iter()
            .any(|line| line.starts_with("resumed run "))
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

#[tokio::test]
async fn the_feed_reports_an_offline_drain_without_an_owner_pause() {
    use proofkin::protocol::ControlStatus;

    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    let worker_profile = Profile::open_in(home.path(), "worker").unwrap();
    let (page, server) = signoff_page(profile, None).await;
    let mut config = AgentConfig::new("worker", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let mut grant = signoff_peer("boss", page.agent.id());
    grant.can_control = true;
    config.trust.allow(grant);
    config.trust.save(&worker_profile.trust_path()).unwrap();
    config.pause_profile = Some(worker_profile);
    let (worker, _events) = Agent::bind(config).await.unwrap();
    page.agent.allow(signoff_peer("worker", worker.id()));
    page.agent.connect(worker.addr()).await.unwrap();
    wait_until("control permission", || {
        page.agent.peers().iter().any(|peer| peer.can_control)
    })
    .await;

    let work = worker.try_work_in_progress().unwrap();
    let path = format!("/api/peers/{}/control", worker.id());
    let response = page
        .call("POST", &path, Some(json!({ "state": "offline" })))
        .await;
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(
        serde_json::from_value::<ControlStatus>(response.json()).unwrap(),
        ControlStatus::Waiting { steps_left: 1 }
    );
    drop(work);
    let feed = tokio::time::timeout(wait(), async {
        loop {
            let feed = resume_feed(&page).await;
            if feed.iter().any(|text| text == "worker went offline") {
                break feed;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let drain = feed.iter().position(|text| {
        text.starts_with("worker is going offline when idle") && text.ends_with("1 step left")
    });
    let offline = feed.iter().position(|text| text == "worker went offline");
    assert!(drain.unwrap() < offline.unwrap(), "{feed:?}");
    assert!(
        !feed.iter().any(|text| text.contains("paused by its owner")),
        "{feed:?}"
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

/// Machine limits… in the web UI asks a peer that lets this agent control it to keep its
/// floors, ceiling and budget, sizes read as `proofkin agent limits` reads them: the peer
/// saves them separately from its owner's limits and answers with what it applied. A size
/// that can't be read, a ceiling over 100% and a peer off the allowlist are refused, saying
/// why, and the peer's limits stay as they were.
#[tokio::test]
async fn the_web_ui_sets_a_controlled_peers_machine_limits_or_says_why_not() {
    use proofkin::protocol::ResourceLimits;

    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    let worker_profile = Profile::open_in(home.path(), "worker").unwrap();
    let (page, server) = signoff_page(profile, None).await;
    let mut config = AgentConfig::new("worker", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let mut grant = signoff_peer("boss", page.agent.id());
    grant.can_control = true;
    config.trust.allow(grant);
    config.trust.save(&worker_profile.trust_path()).unwrap();
    config.pause_profile = Some(worker_profile.clone());
    let (worker, _events) = Agent::bind(config).await.unwrap();
    page.agent.allow(signoff_peer("worker", worker.id()));
    page.agent.connect(worker.addr()).await.unwrap();
    wait_until("control permission", || {
        page.agent.peers().iter().any(|peer| peer.can_control)
    })
    .await;

    let path = format!("/api/peers/{}/limits", worker.id());
    let body = json!({ "memory_floor": "4GiB", "cpu_ceiling": 85, "reset": true });
    let answer = page.call("POST", &path, Some(body)).await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    let applied = ResourceLimits {
        memory_floor: Some(4 << 30),
        cpu_ceiling: Some(85),
        ..ResourceLimits::default()
    };
    assert_eq!(
        serde_json::from_value::<ResourceLimits>(answer.json()).unwrap(),
        applied
    );
    let saved = worker_profile.reload().unwrap().config;
    assert_eq!(saved.effective_limits(), applied);
    assert!(
        saved.limits.is_empty(),
        "the owner's own limits stay as they were"
    );

    for (body, error) in [
        (json!({ "disk_floor": "lots" }), "disk floor: "),
        (
            json!({ "cpu_ceiling": 101 }),
            "the processor ceiling must be a percentage from 1 to 100, not 101",
        ),
    ] {
        let answer = page.call("POST", &path, Some(body)).await;
        assert_eq!(answer.status, 400, "{}", answer.body);
        let said = answer.json()["error"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        assert!(said.starts_with(error), "{said}");
    }
    let after = worker_profile.reload().unwrap().config;
    assert_eq!(after.limits, saved.limits);
    assert_eq!(after.boss_limits, saved.boss_limits);
    let stranger = SecretKey::generate().public();
    let answer = page
        .call(
            "POST",
            &format!("/api/peers/{stranger}/limits"),
            Some(json!({})),
        )
        .await;
    assert_eq!(answer.status, 400, "{}", answer.body);
    assert_eq!(answer.json()["error"], "that peer is not on the allowlist");
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

#[tokio::test]
async fn taking_a_peer_offline_now_stops_its_step_and_auto_resumes_after_online() {
    use proofkin::protocol::ControlStatus;

    struct FirstCallWaits {
        started: Arc<Semaphore>,
        calls: Arc<std::sync::atomic::AtomicUsize>,
    }

    #[async_trait]
    impl Executor for FirstCallWaits {
        fn providers(&self) -> Vec<Provider> {
            vec![Provider::Copilot]
        }

        async fn execute(&self, _: &LlmTask, _: &TaskContext) -> anyhow::Result<Ran> {
            if self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                self.started.add_permits(1);
                std::future::pending().await
            } else {
                Ok(Ran::new("ran after Online", None))
            }
        }
    }

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let worker_profile = Profile::open_in(home.path(), "worker").unwrap();
    let started = Arc::new(Semaphore::new(0));
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut config = AgentConfig::new("worker", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let mut grant = signoff_peer_with("boss", profile.identity().unwrap().public(), Access::Full);
    grant.can_control = true;
    worker_profile
        .update_trust(|trust| {
            trust.allow(grant.clone());
            Ok(())
        })
        .unwrap();
    config.trust.allow(grant);
    config.pause_profile = Some(worker_profile);
    config.executor = Some(Arc::new(FirstCallWaits {
        started: started.clone(),
        calls: calls.clone(),
    }));
    let folder = home.path().join("app");
    std::fs::create_dir_all(&folder).unwrap();
    config
        .shares
        .add_with("app", &folder, Access::Full, Default::default(), false)
        .unwrap();
    let (worker, _worker_events) = Agent::bind(config).await.unwrap();
    let (page, server) = signoff_page(profile.clone(), None).await;
    connect_resume_worker(&page, "worker", &worker).await;
    auto_resume_plan(&page, "work @worker:app Do it").await;
    tokio::time::timeout(wait(), started.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();

    let path = format!("/api/peers/{}/control", worker.id());
    let answer = page
        .call(
            "POST",
            &path,
            Some(json!({"state": "offline", "now": true})),
        )
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(
        serde_json::from_value::<ControlStatus>(answer.json()).unwrap(),
        ControlStatus::Applied
    );
    assert!(worker.standby());
    let listed = saved_resume_run(&page, 1).await;
    let run = listed[0]["id"].as_str().unwrap();
    let ticket = profile.runs_dir().join(run).join("auto-resume.pending");
    assert!(ticket.is_file());
    advance_resume_wait(301).await;
    assert_eq!(saved_resume_run(&page, 1).await.len(), 1);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);

    let answer = page
        .call("POST", &path, Some(json!({"state": "online"})))
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    let runs = saved_resume_run(&page, 2).await;
    let resumed = runs.iter().find(|r| r["resumes"] == run).unwrap();
    assert_eq!(resumed["steps_done"], 1);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    let feed = resume_feed(&page).await;
    assert!(feed.iter().any(|text| text == "worker went offline"));
    assert!(feed.iter().any(|text| text == "worker went online"));
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

#[tokio::test]
async fn standby_stops_the_agents_own_run_until_it_comes_online() {
    use proofkin::protocol::{ControlState, ControlStatus};

    let mut config = AgentConfig::new("controller", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let (controller, _events) = Agent::bind(config).await.unwrap();
    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    let mut grant = signoff_peer("controller", controller.id());
    grant.can_control = true;
    profile
        .update_trust(|trust| {
            trust.allow(grant.clone());
            Ok(())
        })
        .unwrap();
    let (page, server) = signoff_page_with_config(profile.clone(), None, None, |config| {
        config.pause_profile = Some(profile.clone());
        config.trust.allow(grant);
    })
    .await;
    controller.allow(signoff_peer("boss", page.agent.id()));
    controller.connect(page.agent.addr()).await.unwrap();
    wait_until("the controller can control the boss", || {
        controller.peers().iter().any(|peer| peer.can_control)
    })
    .await;
    auto_resume_plan(&page, "review approve @me Review this").await;
    let first = open_signoff(&page).await;
    wait_until("the confirmation can name the sign-off step", || {
        controller.peers().iter().any(|peer| {
            peer.availability
                .steps
                .iter()
                .any(|step| step == "Plan step review")
        })
    })
    .await;
    assert_eq!(
        controller
            .request_peer_control("boss", ControlState::Offline, true)
            .await
            .unwrap(),
        ControlStatus::Applied
    );
    let runs = saved_resume_run(&page, 1).await;
    let run = runs[0]["id"].as_str().unwrap();
    let state = page.call("GET", "/api/state", None).await.json();
    assert!(state["approvals"].as_array().unwrap().is_empty());
    let ticket = profile.runs_dir().join(run).join("auto-resume.pending");
    assert!(ticket.is_file());
    advance_resume_wait(301).await;
    assert!(ticket.is_file(), "automatic retry must wait for this agent");

    assert_eq!(
        controller
            .request_peer_control("boss", ControlState::Online, false)
            .await
            .unwrap(),
        ControlStatus::Applied
    );
    let next = open_signoff(&page).await;
    assert_ne!(first, next);
    let response = page
        .call(
            "POST",
            &next,
            Some(json!({ "approved": true, "note": "looks good" })),
        )
        .await;
    assert_eq!(response.status, 200, "{}", response.body);
    let runs = saved_resume_run(&page, 2).await;
    assert!(
        runs.iter()
            .any(|r| r["resumes"] == run && r["steps_done"] == 1)
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    controller.shutdown().await;
}

#[tokio::test]
async fn a_pending_automatic_resume_survives_a_restart_and_waits_for_its_named_peer() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let key = SecretKey::generate();
    let (worker, _) = auto_resume_worker(&profile, "worker", key.clone(), StoppingProvider).await;
    let (page, server) = signoff_page(profile.clone(), None).await;
    connect_resume_worker(&page, "worker", &worker).await;
    auto_resume_plan(&page, "work @worker:app Do it").await;
    let listed = saved_resume_run(&page, 1).await;
    let id = listed[0]["id"].as_str().unwrap();
    let ticket = profile.runs_dir().join(id).join("auto-resume.pending");
    assert!(ticket.is_file());
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;

    let (page, server) = signoff_page(profile.clone(), None).await;
    advance_resume_wait(301).await;
    assert_eq!(saved_resume_run(&page, 1).await.len(), 1);
    assert!(ticket.is_file(), "the boss is waiting for its named peer");
    let (worker, _) = auto_resume_worker(&profile, "worker", key, Echo).await;
    connect_resume_worker(&page, "worker", &worker).await;
    let runs = saved_resume_run(&page, 2).await;
    let resumed = runs.iter().find(|r| r["resumes"] == id).unwrap();
    assert_eq!(resumed["steps_done"], 1);
    assert!(!ticket.exists());
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

#[tokio::test]
async fn a_named_peer_still_away_after_an_hour_needs_the_owner() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (worker, _) =
        auto_resume_worker(&profile, "worker", SecretKey::generate(), StoppingProvider).await;
    let (page, server) = signoff_page(profile.clone(), None).await;
    connect_resume_worker(&page, "worker", &worker).await;
    auto_resume_plan(&page, "work @worker:app Do it").await;
    let runs = saved_resume_run(&page, 1).await;
    let id = runs[0]["id"].as_str().unwrap();
    let ticket = profile.runs_dir().join(id).join("auto-resume.pending");
    worker.shutdown().await;
    wait_until("the worker went away", || page.agent.peers().is_empty()).await;
    advance_resume_wait(59 * 60).await;
    assert!(ticket.is_file());
    advance_resume_wait(61).await;
    wait_until("the retry expired", || !ticket.exists()).await;
    let feed = resume_feed(&page).await;
    assert!(feed.iter().any(|line| {
        line.starts_with(&format!("run {id} needs the owner:"))
            && line.contains("worker did not connect again within an hour")
    }));
    assert_eq!(saved_resume_run(&page, 1).await.len(), 1);
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

/// GET /api/state lists each pending automatic resume (its run, when it is due, which try of
/// how many, and why the run stopped) and, for each run resumed or resuming, what it resumes
/// and what resumed it. A manual resume taking over an automatic one that waits for its named
/// peer makes the only resume: the state lists no pending resume, and once the hour has
/// passed the boss has neither resumed the run again nor asked for its owner.
#[tokio::test]
async fn a_manual_resume_takes_over_a_pending_automatic_one_the_state_lists() {
    use proofkin::runs::RunRecord;

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (worker, _) =
        auto_resume_worker(&profile, "worker", SecretKey::generate(), StoppingProvider).await;
    let (other, _) = auto_resume_worker(&profile, "other", SecretKey::generate(), Echo).await;
    let (page, server) = signoff_page(profile.clone(), None).await;
    connect_resume_worker(&page, "worker", &worker).await;
    connect_resume_worker(&page, "other", &other).await;
    auto_resume_plan(&page, "work @worker:app Do it").await;
    let runs = saved_resume_run(&page, 1).await;
    let id = runs[0]["id"].as_str().unwrap().to_owned();
    let run = RunRecord::load(&profile.runs_dir(), &id).unwrap();
    let state = page.call("GET", "/api/state", None).await.json();
    let pending = state["auto_resumes"].as_array().unwrap();
    assert_eq!(pending.len(), 1, "{state}");
    assert_eq!(pending[0]["run"], id.as_str());
    assert_eq!(pending[0]["due_unix"], run.finished_unix + 5 * 60);
    assert_eq!(pending[0]["try_number"], 1);
    assert_eq!(pending[0]["tries"], 2);
    let reason = pending[0]["reason"].as_str().unwrap();
    assert!(reason.starts_with("work stopped on worker: "), "{reason}");
    assert_eq!(state["run_links"], json!([]), "{state}");

    worker.shutdown().await;
    wait_until("the worker went away", || {
        !page.agent.peers().iter().any(|peer| peer.id == worker.id())
    })
    .await;
    advance_resume_wait(301).await;
    let ticket = profile.runs_dir().join(&id).join("auto-resume.pending");
    assert!(ticket.is_file(), "the automatic resume waits for worker");
    let resumed = page
        .call(
            "POST",
            &format!("/api/runs/{id}/resume"),
            Some(json!({ "steps": { "work": { "how": "again", "on": "@other:app" } } })),
        )
        .await;
    assert_eq!(resumed.status, 200, "{}", resumed.body);
    let next = resumed.json()["run"].as_str().unwrap().to_owned();
    assert!(!ticket.exists());
    let state = page.call("GET", "/api/state", None).await.json();
    assert_eq!(state["auto_resumes"], json!([]), "{state}");
    let links = json!([
        { "id": next, "resumes": id },
        { "id": id, "resumed_by": [next] },
    ]);
    assert_eq!(state["run_links"], links, "{state}");
    let runs = saved_resume_run(&page, 2).await;
    let moved = runs.iter().find(|r| r["resumes"] == id.as_str()).unwrap();
    assert_eq!(moved["id"], next.as_str());
    assert_eq!(moved["steps_done"], 1);

    advance_resume_wait(60 * 60).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(saved_resume_run(&page, 2).await.len(), 2);
    let feed = resume_feed(&page).await;
    assert!(
        !feed.iter().any(|line| line.starts_with("resumed run ")
            || line.starts_with(&format!("run {id} needs the owner"))),
        "{feed:?}"
    );
    let state = page.call("GET", "/api/state", None).await.json();
    assert_eq!(state["auto_resumes"], json!([]), "{state}");
    assert_eq!(state["run_links"], links, "{state}");
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    other.shutdown().await;
}

/// Resume requests for one stopped run that arrive at once start one run: each other request
/// is refused with 409, naming the run, and the state links the stopped run to that one only.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn resume_requests_arriving_at_once_start_one_run() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (page, server) = signoff_page(profile.clone(), None).await;
    let text = "retro: off\nfirst approve @me First\nsecond after first approve @me Second";
    let plan = page
        .call("POST", "/api/plans", Some(json!({ "text": text })))
        .await;
    assert_eq!(plan.status, 200, "{}", plan.body);
    let plan = plan.json();
    let first = open_signoff(&page).await;
    let approved = page
        .call("POST", &first, Some(json!({ "approved": true })))
        .await;
    assert_eq!(approved.status, 200, "{}", approved.body);
    assert_ne!(open_signoff(&page).await, first);
    let task = format!("/api/tasks/{}", plan["steps"]["second"]);
    let cancelled = page.call("DELETE", &task, None).await;
    assert_eq!(cancelled.status, 200, "{}", cancelled.body);
    let id = cancelled.json()["run"].as_str().unwrap().to_owned();

    let path = format!("/api/runs/{id}/resume");
    let ask = || page.call("POST", &path, Some(json!({})));
    let (a, b, c, d) = tokio::join!(ask(), ask(), ask(), ask());
    let answers = [a, b, c, d];
    let bodies: Vec<_> = answers.iter().map(|a| a.body.as_str()).collect();
    let started: Vec<_> = answers.iter().filter(|a| a.status == 200).collect();
    assert_eq!(started.len(), 1, "{bodies:?}");
    let next = started[0].json()["run"].as_str().unwrap().to_owned();
    for refused in answers.iter().filter(|a| a.status != 200) {
        assert_eq!(refused.status, 409, "{}", refused.body);
        let why = refused.json()["error"].as_str().unwrap().to_owned();
        assert!(why.contains(&format!("run {id} ")), "{why}");
    }
    let state = page.call("GET", "/api/state", None).await.json();
    let resuming = state["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["resumes"] == id.as_str())
        .count();
    assert_eq!(resuming, 2, "one run's two steps: {state}");
    let links = json!([
        { "id": next, "resumes": id },
        { "id": id, "resumed_by": [next] },
    ]);
    assert_eq!(state["run_links"], links, "{state}");

    let open = open_signoff(&page).await;
    let approved = page
        .call("POST", &open, Some(json!({ "approved": true })))
        .await;
    assert_eq!(approved.status, 200, "{}", approved.body);
    let runs = runs_listed(page.port, &page.token, 2).await;
    assert_eq!(runs.len(), 2, "{runs:?}");
    let state = page.call("GET", "/api/state", None).await.json();
    assert_eq!(state["run_links"], links, "{state}");
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

/// One plan ID everywhere: a plan's ID is never used again, even after Clear finished and a
/// restart; each run record keeps its plan's ID, a resume's record and its feed line name both
/// plans, and `proofkin runs list` and `runs show` say them.
#[tokio::test]
async fn plan_ids_are_kept_in_run_records_and_not_reused_after_clear_finished_and_a_restart() {
    use proofkin::runs::RunRecord;

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(&home.path().join("profiles"), "boss").unwrap();
    let (page, server) = signoff_page(profile.clone(), None).await;
    let text = "retro: off\nfirst approve @me First\nsecond after first approve @me Second";
    let started = page
        .call("POST", "/api/plans", Some(json!({ "text": text })))
        .await;
    assert_eq!(started.status, 200, "{}", started.body);
    let started = started.json();
    let first_plan = started["plan"].as_u64().unwrap();
    let first = open_signoff(&page).await;
    approve_signoff(&page, &first).await;
    assert_ne!(open_signoff(&page).await, first);
    let task = format!("/api/tasks/{}", started["steps"]["second"]);
    let cancelled = page.call("DELETE", &task, None).await;
    assert_eq!(cancelled.status, 200, "{}", cancelled.body);
    let stopped = cancelled.json()["run"].as_str().unwrap().to_owned();

    let resumed = page
        .call(
            "POST",
            &format!("/api/runs/{stopped}/resume"),
            Some(json!({})),
        )
        .await;
    assert_eq!(resumed.status, 200, "{}", resumed.body);
    let resumed_plan = resumed.json()["plan"].as_u64().unwrap();
    let next = resumed.json()["run"].as_str().unwrap().to_owned();
    assert!(resumed_plan > first_plan);
    approve_signoff(&page, &open_signoff(&page).await).await;
    let runs = runs_listed(page.port, &page.token, 2).await;
    let listed = |id: &str| runs.iter().find(|r| r["id"] == id).unwrap().clone();
    assert_eq!(listed(&stopped)["plan"], first_plan);
    assert_eq!(listed(&next)["plan"], resumed_plan);
    assert_eq!(listed(&next)["resumes_plan"], first_plan);
    let record = RunRecord::load(&profile.runs_dir(), &stopped).unwrap();
    assert_eq!((record.plan, record.resumes_plan), (Some(first_plan), None));
    let record = RunRecord::load(&profile.runs_dir(), &next).unwrap();
    assert_eq!(
        (record.plan, record.resumes_plan),
        (Some(resumed_plan), Some(first_plan))
    );
    let state = page.call("GET", "/api/state", None).await.json();
    let said = format!("Resuming run {stopped} (plan {first_plan}) in plan {resumed_plan}: ");
    assert!(
        state["feed"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["text"].as_str().is_some_and(|t| t.starts_with(&said))),
        "{}",
        state["feed"]
    );

    // Clear finished lets every task go; the IDs given so far are still never used again.
    let going = tokio::time::timeout(wait(), async {
        while task_statuses(&page)
            .await
            .iter()
            .any(|(_, status)| status == "running" || status == "waiting")
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    assert!(
        going.is_ok(),
        "tasks still going: {:?}",
        task_statuses(&page).await
    );
    let highest = task_ids(&page).await.into_iter().max().unwrap();
    let cleared = page.call("DELETE", "/api/tasks", None).await;
    assert_eq!(cleared.status, 200, "{}", cleared.body);
    assert_eq!(task_ids(&page).await, Vec::<u64>::new());
    wait_kept(&profile.tasks_path(), "").await;
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    // Two agents of one profile never run at once: let this one's last save land.
    tokio::time::sleep(Duration::from_millis(1500)).await;

    let (page, server) = signoff_page(profile.clone(), None).await;
    let again = start_plan_on(&page, "only approve @me Again?").await;
    let third_plan = again["plan"].as_u64().unwrap();
    assert!(
        third_plan > highest,
        "plan {third_plan} after IDs up to {highest}"
    );
    approve_signoff(&page, &open_signoff(&page).await).await;
    let runs = runs_listed(page.port, &page.token, 3).await;
    let third = runs
        .iter()
        .find(|r| r["plan"] == third_plan)
        .unwrap_or_else(|| panic!("no run of plan {third_plan}: {runs:?}"))["id"]
        .as_str()
        .unwrap()
        .to_owned();
    page.agent.shutdown().await;
    server.stopped().await.unwrap();

    let cli = |args: &[&str]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
            .args(["runs"])
            .args(args)
            .args(["--profile", "boss"])
            .env("PROOFKIN_HOME", home.path())
            .env("PROOFKIN_SECRET_STORE", "file")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let said = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace("\r\n", "\n");
        assert!(out.status.success(), "{}", said(&out.stderr));
        said(&out.stdout)
    };
    let list = cli(&["list"]);
    let line = |id: &str| {
        list.lines()
            .find(|l| l.split_whitespace().next() == Some(id))
            .unwrap_or_else(|| panic!("run {id} isn't listed: {list}"))
            .to_owned()
    };
    assert!(
        line(&stopped).ends_with(&format!("  plan {first_plan}")),
        "{list}"
    );
    assert!(
        line(&next).ends_with(&format!("  plan {resumed_plan}, resumes plan {first_plan}")),
        "{list}"
    );
    assert!(
        line(&third).ends_with(&format!("  plan {third_plan}")),
        "{list}"
    );
    let shown = cli(&["show", &next]);
    assert!(
        shown.contains(&format!("\n- Plan {resumed_plan}\n")),
        "{shown}"
    );
    assert!(
        shown.contains(&format!(
            "It resumes evidence run {stopped} (plan {first_plan}): "
        )),
        "{shown}"
    );
    let shown = cli(&["show", &third]);
    assert!(
        shown.contains(&format!("\n- Plan {third_plan}\n")),
        "{shown}"
    );
}

/// A run the boss resumed by itself is linked with its try (`automatic`: try 1 of 2), in
/// GET /api/state and in GET /api/runs, which the page reads again as runs change; and once
/// that run stops too, the next try is listed pending in both, due 20 minutes after it.
#[tokio::test]
async fn the_state_and_the_runs_list_name_each_automatic_try_and_the_next_one() {
    use proofkin::runs::RunRecord;

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (worker, _) =
        auto_resume_worker(&profile, "worker", SecretKey::generate(), StoppingProvider).await;
    let (page, server) = signoff_page(profile.clone(), None).await;
    connect_resume_worker(&page, "worker", &worker).await;
    auto_resume_plan(&page, "work @worker:app Do it").await;
    let first = saved_resume_run(&page, 1).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    advance_resume_wait(301).await;
    let runs = saved_resume_run(&page, 2).await;
    let second = runs
        .iter()
        .find(|r| r["resumes"] == first.as_str())
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let ticket = profile.runs_dir().join(&second).join("auto-resume.pending");
    wait_until("the second try is pending", || ticket.is_file()).await;
    let run = RunRecord::load(&profile.runs_dir(), &second).unwrap();
    let links = json!([
        { "id": second, "resumes": first, "automatic": { "try_number": 1, "tries": 2 } },
        { "id": first, "resumed_by": [second] },
    ]);
    for path in ["/api/state", "/api/runs"] {
        let answer = page.call("GET", path, None).await.json();
        assert_eq!(answer["run_links"], links, "{path}: {answer}");
        let pending = answer["auto_resumes"].as_array().unwrap();
        assert_eq!(pending.len(), 1, "{path}: {answer}");
        assert_eq!(pending[0]["run"], second.as_str());
        assert_eq!(pending[0]["due_unix"], run.finished_unix + 20 * 60);
        assert_eq!(pending[0]["try_number"], 2);
        assert_eq!(pending[0]["tries"], 2);
        let reason = pending[0]["reason"].as_str().unwrap();
        assert!(reason.starts_with("work stopped on worker: "), "{reason}");
    }
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

#[tokio::test]
async fn web_pause_controls_refuse_new_work_and_let_a_waiting_step_move() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (worker, _worker_events) =
        auto_resume_worker(&profile, "worker", SecretKey::generate(), Echo).await;
    let (other, _other_events) =
        auto_resume_worker(&profile, "other", SecretKey::generate(), Echo).await;
    let (page, server) = signoff_page(profile.clone(), None).await;
    connect_resume_worker(&page, "worker", &worker).await;
    connect_resume_worker(&page, "other", &other).await;
    page.agent.trusted().save(&profile.trust_path()).unwrap();

    for paused in [true, false] {
        let response = page
            .call("PUT", "/api/pause", Some(json!({ "paused": paused })))
            .await;
        assert_eq!(response.status, 200, "{}", response.body);
        assert_eq!(response.json()["paused"], paused);
        assert_eq!(profile.reload().unwrap().config.paused, paused);
        assert_eq!(page.agent.paused(), paused);
    }

    let target = worker.id().to_string();
    let setting = format!("/api/trust/{target}/pause");
    let paused = page
        .call("PUT", &setting, Some(json!({ "paused": true })))
        .await;
    assert_eq!(paused.status, 200, "{}", paused.body);
    assert!(!worker.paused(), "the boss's pause is private");
    let refused = page
        .call(
            "POST",
            "/api/tasks",
            Some(json!({
                "target": target, "provider": "copilot", "prompt": "Do it",
            })),
        )
        .await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert_eq!(refused.json()["error"], "worker is paused by you");

    let plan = page
        .call(
            "POST",
            "/api/plans",
            Some(json!({
                "text": "retro: off\nfirst approve @me Ready?\nwork after first @worker:app Do it",
            })),
        )
        .await;
    assert_eq!(plan.status, 200, "{}", plan.body);
    let plan = plan.json();
    let signoff = open_signoff(&page).await;
    let approved = page
        .call("POST", &signoff, Some(json!({ "approved": true })))
        .await;
    assert_eq!(approved.status, 200, "{}", approved.body);
    let task_id = &plan["steps"]["work"];
    let waiting = tokio::time::timeout(wait(), async {
        loop {
            let state = page.call("GET", "/api/state", None).await.json();
            let tasks = state["tasks"].as_array().unwrap();
            if let Some(task) = tasks
                .iter()
                .find(|t| &t["id"] == task_id && t["progress"]["phase"] == "peer_paused")
            {
                return task.clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(waiting["status"], "waiting");
    assert_eq!(
        waiting["progress"]["text"],
        "waiting for worker to resume: paused by you"
    );
    assert_eq!(page.agent.pending_to(worker.id()), 0);

    let cancelled = page
        .call("DELETE", &format!("/api/tasks/{task_id}"), None)
        .await;
    assert_eq!(cancelled.status, 200, "{}", cancelled.body);
    let cancelled = cancelled.json();
    let run = cancelled["run"].as_str().unwrap();
    let path = format!("/api/runs/{run}");
    let details = page.call("GET", &path, None).await.json();
    assert_eq!(details["resume"]["reused"], json!(["first"]), "{details}");
    assert_eq!(details["resume"]["runs"], json!(["work"]), "{details}");
    assert!(
        details["resume"]["failed"][0]["places"]
            .as_array()
            .unwrap()
            .contains(&json!("@other:app"))
    );
    let resumed = page
        .call(
            "POST",
            &format!("{path}/resume"),
            Some(json!({
                "steps": { "work": { "how": "again", "on": "@other:app" } },
            })),
        )
        .await;
    assert_eq!(resumed.status, 200, "{}", resumed.body);
    let runs = saved_resume_run(&page, 2).await;
    let moved = runs.iter().find(|r| r["resumes"] == run).unwrap();
    assert_eq!(moved["steps_done"], 2);
    let done = proofkin::runs::RunRecord::load(&profile.runs_dir(), moved["id"].as_str().unwrap())
        .unwrap();
    assert_eq!(
        done.steps[1].step.target,
        proofkin::plan::Target::Peer("other".into())
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
    other.shutdown().await;
}

/// Cancelling an open step saves the same run with the first step's signed answer intact.
/// Both cards link to it, and Resume… can run just the cancelled step.
#[tokio::test]
async fn a_cancelled_plan_is_saved_and_can_be_resumed_through_the_api() {
    use proofkin::plan::StepState;
    use proofkin::runs::RunRecord;

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (page, server) = signoff_page(profile.clone(), None).await;
    let text = [
        "retro: off",
        "claim: FIRST First checked",
        "claim: SECOND Second checked",
        "first approve @me claims=FIRST First",
        "second after first approve @me claims=SECOND Second",
    ]
    .join("\n");
    let plan = page
        .call("POST", "/api/plans", Some(json!({ "text": text })))
        .await;
    assert_eq!(plan.status, 200, "{}", plan.body);
    let plan = plan.json();
    let progress = profile
        .runs_in_progress_dir()
        .join(format!("{}.json", plan["plan"]));
    let first = open_signoff(&page).await;
    let approved = page
        .call(
            "POST",
            &first,
            Some(json!({ "approved": true, "note": "keep this" })),
        )
        .await;
    assert_eq!(approved.status, 200, "{}", approved.body);
    assert_ne!(open_signoff(&page).await, first);
    let kept: Value = serde_json::from_slice(&std::fs::read(&progress).unwrap()).unwrap();
    let id = kept["run_id"].as_str().unwrap();

    let task = format!("/api/tasks/{}", plan["steps"]["second"]);
    let cancelled = page.call("DELETE", &task, None).await;
    assert_eq!(cancelled.status, 200, "{}", cancelled.body);
    assert!(!progress.exists());
    let runs = profile.runs_dir();
    let run = RunRecord::load(&runs, id).unwrap();
    assert!(matches!(
        &run.steps[0].state,
        StepState::Done {
            evidence: Some(_),
            verified: true,
            ..
        }
    ));
    assert!(matches!(&run.steps[1].state, StepState::Cancelled { by, .. } if by == "boss"));
    let checks = run.verify(Some(&runs.join(id)));
    assert_eq!(checks.len(), 1, "{checks:?}");
    assert_eq!(checks[0].0, "first");
    assert!(checks[0].1.is_ok(), "{checks:?}");
    let state = page.call("GET", "/api/state", None).await.json();
    assert_eq!(state["approvals"], json!([]));
    let tasks = state["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 2, "{state}");
    assert!(tasks.iter().all(|task| task["run"] == id), "{state}");
    assert_eq!(tasks[0]["status"], "done");
    assert_eq!(tasks[1]["status"], "cancelled");
    let path = format!("/api/runs/{id}");
    let details = page.call("GET", &path, None).await.json();
    assert_eq!(details["resume"]["reused"], json!(["first"]), "{details}");
    assert_eq!(details["resume"]["runs"], json!(["second"]), "{details}");
    assert_eq!(details["resume"]["steps"][1]["status"], "cancelled");
    assert_eq!(
        details["verdict"],
        "CANCELLED: 1/2 claims proven, 1/2 steps done"
    );

    let started = page
        .call("POST", &format!("{path}/resume"), Some(json!({})))
        .await;
    assert_eq!(started.status, 200, "{}", started.body);
    let open = open_signoff(&page).await;
    let approved = page
        .call("POST", &open, Some(json!({ "approved": true })))
        .await;
    assert_eq!(approved.status, 200, "{}", approved.body);
    let listed = runs_listed(page.port, &page.token, 2).await;
    let new = listed.iter().find(|new| new["resumes"] == id).unwrap();
    let new = RunRecord::load(&runs, new["id"].as_str().unwrap()).unwrap();
    assert_eq!(new.steps[0].state, run.steps[0].state);
    assert!(matches!(
        new.steps[1].state,
        StepState::Done { verified: true, .. }
    ));
    assert!(new.passed());
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

/// A peer can finish as Cancel is sent. Only one result wins and a late reply cannot
/// save or change the run again.
#[tokio::test]
async fn a_peer_reply_racing_cancellation_only_saves_the_plan_once() {
    use proofkin::Event;
    use proofkin::plan::StepState;
    use proofkin::runs::RunRecord;

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let gates = ["held", "racing"].map(|prompt| (prompt, Arc::new(Semaphore::new(0))));
    let worked = Arc::new(Gated {
        gates: gates
            .iter()
            .map(|(prompt, gate)| (prompt.to_string(), gate.clone()))
            .collect(),
        started: Default::default(),
        ended: Default::default(),
        stopped: Default::default(),
    });
    let mut worker = AgentConfig::new("worker", SecretKey::generate());
    worker.network = Network::Local;
    worker.bind = Some("127.0.0.1:0".parse().unwrap());
    worker
        .trust
        .allow(signoff_peer("boss", profile.identity().unwrap().public()));
    worker.executor = Some(worked.clone());
    worker.shares = ShareStore::with_data(home.path().join("data"));
    let app = home.path().join("app");
    std::fs::create_dir(&app).unwrap();
    worker
        .shares
        .add_with("app", &app, Access::ReadOnly, Default::default(), false)
        .unwrap();
    let (worker, mut events) = Agent::bind(worker).await.unwrap();
    let (page, server) = signoff_page(profile.clone(), Some(&worker)).await;
    let runs = profile.runs_dir();
    for (count, (prompt, gate)) in gates.into_iter().enumerate() {
        let mut text = format!("retro: off\nreply @worker:app {prompt}");
        if prompt == "held" {
            text.push_str("\nlater after reply @worker:app Don't start this");
        }
        let plan = page
            .call("POST", "/api/plans", Some(json!({ "text": text })))
            .await;
        assert_eq!(plan.status, 200, "{}", plan.body);
        let plan = plan.json();
        let progress = profile
            .runs_in_progress_dir()
            .join(format!("{}.json", plan["plan"]));
        tokio::time::timeout(wait(), async {
            while !worked
                .started
                .lock()
                .unwrap()
                .iter()
                .any(|text| text == prompt)
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the peer started answering");
        let kept: Value = serde_json::from_slice(&std::fs::read(&progress).unwrap()).unwrap();
        let id = kept["run_id"].as_str().unwrap();
        let step = if prompt == "held" { "later" } else { "reply" };
        let path = format!("/api/tasks/{}", plan["steps"][step]);
        let cancel = page.call("DELETE", &path, None);
        let finish = async {
            gate.add_permits(1);
            while let Some(event) = events.recv().await {
                if matches!(event, Event::TaskCompleted { .. }) {
                    return;
                }
            }
            panic!("the peer didn't finish answering");
        };
        let response = tokio::time::timeout(wait(), async {
            if prompt == "held" {
                let response = cancel.await;
                finish.await;
                response
            } else {
                tokio::join!(cancel, finish).0
            }
        })
        .await
        .expect("the cancellation and the peer's answer settled");
        assert!(matches!(response.status, 200 | 409), "{}", response.body);
        let listed = runs_listed(page.port, &page.token, count + 1).await;
        assert_eq!(listed.len(), count + 1, "{listed:?}");
        let run = RunRecord::load(&runs, id).unwrap();
        match &run.steps[0].state {
            StepState::Cancelled { by, .. } => {
                assert_eq!(by, "boss");
                assert_eq!(response.status, 200);
                if prompt == "held" {
                    assert!(matches!(
                        &run.steps[1].state,
                        StepState::Cancelled { peer: None, by } if by == "boss"
                    ));
                }
            }
            StepState::Done { verified: true, .. } => {
                assert_eq!(prompt, "racing");
                assert_eq!(response.status, 409);
            }
            other => panic!("unexpected final state: {other:?}"),
        }
        assert!(!progress.exists());
        assert_eq!(page.call("DELETE", &path, None).await.status, 409);
        let state = page.call("GET", "/api/state", None).await.json();
        assert_eq!(
            state["feed"]
                .to_string()
                .matches(&format!("Evidence run {id}:"))
                .count(),
            1
        );
    }
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

/// A run that stopped resumes through the API: its details say what resuming it reuses and
/// runs, each step as it ended and the steps it runs after, which step its failed review can
/// send its work back to and what would run then, and the other folders the plan check
/// accepts for the review to run on again (one that can't take applied work isn't one); a
/// record it would reuse that doesn't check out stops it, naming the step. POST
/// /api/runs/{id}/resume sends that work back with a note and answers as POST /api/plans
/// does, its steps showing as tasks of a run that resumes the stopped one. A run that isn't
/// there, a done step sent back and a run being resumed already are refused, saying why.
/// Once the new run ends, each run (listed, and its details) says which resumes which, and
/// its signatures check out.
#[tokio::test]
async fn a_stopped_run_resumes_through_the_api() {
    let (home, repo, web) = (tempfile::tempdir().unwrap(), git_repo(), git_repo());
    let notes = tempfile::tempdir().unwrap();
    let (boss_key, worker_key) = (SecretKey::generate(), SecretKey::generate());
    let trust = |name: &str, key: &SecretKey, access: Access, shares: &[&str]| TrustedPeer {
        name: name.into(),
        id: key.public(),
        addrs: Default::default(),
        can_delegate: true,
        can_upgrade: false,
        can_control: false,
        paused: false,
        tasks_per_hour: 100,
        access,
        shares: shares.iter().map(|&s| s.to_owned()).collect(),
        m365: None,
        own: false,
        github: None,
        agents: Vec::new(),
    };
    let gate = Arc::new(Semaphore::new(0));
    let mut worker = AgentConfig::new("worker", worker_key.clone());
    worker.network = Network::Local;
    worker.bind = Some("127.0.0.1:0".parse().unwrap());
    let boss_peer = trust(
        "boss",
        &boss_key,
        Access::WorkspaceWrite,
        &["app", "web", "notes"],
    );
    worker.trust.allow(boss_peer);
    worker.executor = Some(Arc::new(Builder(gate.clone())));
    worker.shares = ShareStore::with_data(home.path().join("data"));
    worker
        .shares
        .add_with(
            "app",
            repo.path(),
            Access::WorkspaceWrite,
            Default::default(),
            true,
        )
        .unwrap();
    // Where else the review could run: a folder that takes applied work, and one that can't.
    for (name, dir, access, worktrees) in [
        ("web", web.path(), Access::WorkspaceWrite, true),
        ("notes", notes.path(), Access::ReadOnly, false),
    ] {
        worker
            .shares
            .add_with(name, dir, access, Default::default(), worktrees)
            .unwrap();
    }
    worker.worktrees_dir = home.path().join("worktrees");
    let (worker, _we) = Agent::bind(worker).await.unwrap();

    let mut config = AgentConfig::new("boss", boss_key);
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let worker_peer = trust("worker", &worker_key, Access::ReadOnly, &["data"]);
    config.trust.allow(worker_peer);
    let (boss, events) = Agent::bind(config).await.unwrap();
    boss.connect(worker.addr()).await.unwrap();
    tokio::time::timeout(wait(), async {
        while boss.peers().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let info = UiInfo {
        profile: Profile::open_in(home.path(), "boss").unwrap(),
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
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
    let host = format!("127.0.0.1:{port}");
    let post = |path: String, body: Value| {
        let host = host.clone();
        async move {
            let body = body.to_string();
            request(port, "POST", &path, &host, Some(token), Some(&body)).await
        }
    };
    let get = |path: String| {
        let host = host.clone();
        async move {
            request(port, "GET", &path, &host, Some(token), None)
                .await
                .json()
        }
    };

    // The review fails: the work it applied has no changelog.
    let plan = serde_json::json!({
        "text": "impl @worker:app build it\nreview after impl @worker:app apply=impl review it"
    });
    let started = post("/api/plans".into(), plan).await;
    assert_eq!(started.status, 200, "{}", started.body);
    let runs = runs_listed(port, token, 1).await;
    assert_eq!(runs[0]["steps_done"], 1, "{runs:?}");
    let id = runs[0]["id"].as_str().unwrap().to_owned();
    let details = get(format!("/api/runs/{id}")).await;
    // Its graph: each step with how it ended, the review applying impl's work.
    let graph = details["graph"].as_array().unwrap();
    let shape: Vec<Value> = graph
        .iter()
        .map(|s| json!([s["id"], s["kind"], s["status"], s["apply"]]))
        .collect();
    assert_eq!(
        shape,
        [
            json!(["impl", "model", "done", null]),
            json!(["review", "model", "failed", "impl"]),
        ],
        "{details}"
    );
    assert_eq!(graph[1]["after"], json!(["impl"]), "{details}");
    let resume = &details["resume"];
    assert_eq!(resume["reused"], serde_json::json!(["impl"]), "{details}");
    assert_eq!(resume["runs"], serde_json::json!(["review"]), "{details}");
    let failed = &resume["failed"][0];
    assert_eq!(failed["step"], "review", "{details}");
    assert_eq!(failed["peer"], "worker", "{details}");
    assert_eq!(
        failed["send_back"],
        serde_json::json!(["impl"]),
        "{details}"
    );
    assert_eq!(
        resume["steps"],
        serde_json::json!([
            { "step": "impl", "status": "done", "after": [] },
            { "step": "review", "status": "failed", "after": ["impl"] },
        ]),
        "{details}"
    );
    assert_eq!(
        failed["runs_if_sent_back"],
        serde_json::json!(["impl", "review"]),
        "{details}"
    );
    assert_eq!(failed["on"], "@worker:app", "{details}");
    assert_eq!(failed["movable"], true, "{details}");
    assert_eq!(
        failed["places"],
        serde_json::json!(["@worker:web", "#any:app", "#any:web"]),
        "{details}"
    );

    // impl's work no longer matches its signed record: its details and resuming it say so,
    // naming the step.
    let patch = Profile::open_in(home.path(), "boss")
        .unwrap()
        .runs_dir()
        .join(&id)
        .join("impl.patch");
    let work = std::fs::read_to_string(&patch).unwrap();
    std::fs::write(&patch, format!("{work}\n")).unwrap();
    let tampered = format!("step impl of run {id} doesn't check out: ");
    let details = get(format!("/api/runs/{id}")).await;
    let why = details["resume"]["refused"].as_str().unwrap_or_default();
    assert!(why.starts_with(&tampered), "{details}");
    let refused = post(format!("/api/runs/{id}/resume"), serde_json::json!({})).await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    let why = refused.json()["error"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(why.starts_with(&tampered), "{why}");
    std::fs::write(&patch, work).unwrap();

    // What can't be resumed is refused, saying why.
    let refused = post("/api/runs/nope/resume".into(), serde_json::json!({})).await;
    assert_eq!(refused.status, 404, "{}", refused.body);
    assert_eq!(refused.json()["error"], "there is no run nope");
    let path = format!("/api/runs/{id}/resume");
    let done = serde_json::json!({ "steps": { "impl": { "how": "send_back" } } });
    let refused = post(path.clone(), done).await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    let why = refused.json()["error"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(
        why.starts_with(&format!("step impl of run {id} is done")),
        "{why}"
    );

    // The review's work sent back with a note: impl is done again first, once the gate
    // opens; meanwhile the run can't be resumed again.
    let ask = serde_json::json!({
        "steps": { "review": { "how": "send_back" } },
        "note": "Keep it short"
    });
    let started = post(path.clone(), ask.clone()).await;
    assert_eq!(started.status, 200, "{}", started.body);
    let started = started.json();
    assert!(started["plan"].is_u64(), "{started}");
    for step in ["impl", "review"] {
        assert!(started["steps"][step].is_u64(), "{step}: {started}");
    }
    let again = post(path.clone(), ask).await;
    assert_eq!(again.status, 409, "{}", again.body);
    let why = again.json()["error"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(
        why.contains(&format!("run {id} is being resumed by run ")),
        "{why}"
    );
    let state = get("/api/state".into()).await;
    let resuming = state["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["resumes"] == id.as_str())
        .count();
    assert_eq!(resuming, 2, "{state}");
    let active = get("/api/runs".into()).await;
    let next = &active["resuming"][0];
    assert_eq!(next["id"], started["run"], "{active}");
    assert_eq!(next["resumes"], id.as_str(), "{active}");
    assert_eq!(next["plan"], started["plan"], "{active}");
    assert_eq!(next["step_outcomes"]["review"], Value::Null, "{active}");

    // impl writes the changelog; the review passes on its new work.
    gate.add_permits(1);
    let runs = runs_listed(port, token, 2).await;
    let new = runs.iter().find(|r| r["id"] != id.as_str()).unwrap();
    let old = runs.iter().find(|r| r["id"] == id.as_str()).unwrap();
    assert_eq!(new["resumes"], id.as_str(), "{runs:?}");
    assert_eq!(new["steps_done"], 2, "{runs:?}");
    assert_eq!(new["id"], started["run"], "{runs:?}");
    assert_eq!(new["step_outcomes"]["review"], "step finished", "{runs:?}");
    let repeat = post(path, json!({})).await;
    assert_eq!(repeat.status, 409, "{}", repeat.body);
    let response = repeat.json();
    let why = response["error"].as_str().unwrap();
    assert!(why.contains(&format!("run {id}")), "{why}");
    assert!(why.contains(new["id"].as_str().unwrap()), "{why}");
    assert_eq!(
        old["resumed_by"],
        Value::Array(vec![new["id"].clone()]),
        "{runs:?}"
    );
    let details = get(format!("/api/runs/{id}")).await;
    assert_eq!(
        details["summary"]["resumed_by"],
        Value::Array(vec![new["id"].clone()]),
        "{details}"
    );
    let details = get(format!("/api/runs/{}", new["id"].as_str().unwrap())).await;
    assert_eq!(details["summary"]["resumes"], id.as_str(), "{details}");
    let signatures = details["signatures"].as_array().unwrap();
    assert!(
        !signatures.is_empty() && signatures.iter().all(|s| s["ok"] == true),
        "{details}"
    );
    boss.shutdown().await;
    worker.shutdown().await;
}

/// A task on its own can go to a squad (`#name`): its least busy member that can run
/// it, as a plan step would; it moves on to another member when that one refuses it,
/// and its card names the squad and the member that ran it.
#[tokio::test]
async fn ui_gives_tasks_to_a_squad_member_and_moves_them_when_one_refuses() {
    let home = tempfile::tempdir().unwrap();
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
    // m1 lets the boss delegate 0 tasks an hour, so it refuses them; m2 takes them.
    for (name, per_hour) in [("m1", 0), ("m2", 100)] {
        let key = SecretKey::generate();
        let mut member = AgentConfig::new(name, key.clone());
        member.network = Network::Local;
        member.bind = Some("127.0.0.1:0".parse().unwrap());
        member
            .trust
            .allow(grant("boss", boss_key.public(), true, per_hour));
        member.executor = Some(Arc::new(Echo));
        member.shares = ShareStore::with_data(home.path().join(name));
        config.trust.allow(grant(name, key.public(), false, 100));
        members.push(Agent::bind(member).await.unwrap());
    }
    let (boss, events) = Agent::bind(config).await.unwrap();
    for (member, _) in &members {
        boss.connect(member.addr()).await.unwrap();
    }
    tokio::time::timeout(wait(), async {
        while boss.peers().len() < 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let info = UiInfo {
        profile: Profile::open_in(home.path(), "boss").unwrap(),
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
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
    let host = format!("127.0.0.1:{port}");
    let post = |path: &'static str, body: &'static str| {
        let host = host.clone();
        let token = token.to_owned();
        async move { request(port, "POST", path, &host, Some(&token), Some(body)).await }
    };
    let made = post("/api/squads", r#"{"name":"devs","members":["m1","m2"]}"#).await;
    assert_eq!(made.status, 200, "{}", made.body);

    let started = post(
        "/api/tasks",
        r##"{"provider":"copilot","target":"#devs","prompt":"count the files"}"##,
    )
    .await;
    assert_eq!(started.status, 200, "{}", started.body);
    let started = started.json();
    assert_eq!(
        (&started["target"], &started["squad"]),
        (&Value::from("m1"), &Value::from("devs")),
        "both are idle: the tie goes by name"
    );
    let task = tokio::time::timeout(wait(), async {
        loop {
            let state = request(port, "GET", "/api/state", &host, Some(token), None)
                .await
                .json();
            let task = state["tasks"][0].clone();
            if task["status"] != "running" {
                return task;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the task finishes");
    assert_eq!(task["status"], "done", "{task}");
    assert_eq!(task["target"], "m2", "m1 refused it, so it moved: {task}");
    assert_eq!(task["squad"], "devs");
    assert!(
        task["output"]
            .as_str()
            .unwrap()
            .contains("echo: count the files"),
        "{task}"
    );

    // A squad that doesn't exist, or that nobody in it can run the task for, is refused.
    let unknown = post(
        "/api/tasks",
        r##"{"provider":"copilot","target":"#ops","prompt":"x"}"##,
    )
    .await;
    assert_eq!(unknown.status, 400);
    assert!(
        unknown.body.contains("no squad named ops"),
        "{}",
        unknown.body
    );
    let claude = post(
        "/api/tasks",
        r##"{"provider":"claude","target":"#devs","prompt":"x"}"##,
    )
    .await;
    assert_eq!(claude.status, 400);
    assert!(
        claude
            .body
            .contains("no online member of squad #devs can run it"),
        "{}",
        claude.body
    );
    boss.shutdown().await;
    for (member, _) in members {
        member.shutdown().await;
    }
}

fn delegating(name: &str, id: iroh::EndpointId) -> TrustedPeer {
    TrustedPeer {
        name: name.into(),
        id,
        addrs: Default::default(),
        can_delegate: true,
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

async fn wait_until(what: &str, done: impl Fn() -> bool) {
    tokio::time::timeout(wait(), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting until {what}"));
}

/// The owner picks the models and reasoning levels peers may ask this agent for in the
/// Models dialog, from those its account offers: checked, saved to profile.json and
/// applied at once (connected peers learn them). The same for a digital worker, which
/// may use its owner's settings instead.
#[tokio::test]
async fn owners_choose_the_models_peers_may_pick_in_the_ui() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "worker").unwrap();
    profile.save().unwrap();
    let (worker_key, boss_key) = (SecretKey::generate(), SecretKey::generate());
    let mut config = AgentConfig::new("worker", worker_key.clone());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.models = profile.models();
    config.executor = Some(Arc::new(Echo));
    config.shares = ShareStore::with_data(home.path().join("data"));
    config.trust.allow(delegating("boss", boss_key.public()));
    let (worker, events) = Agent::bind(config).await.unwrap();
    let mut boss = AgentConfig::new("boss", boss_key);
    boss.network = Network::Local;
    boss.bind = Some("127.0.0.1:0".parse().unwrap());
    boss.trust.allow(delegating("worker", worker_key.public()));
    let (boss, _boss_events) = Agent::bind(boss).await.unwrap();
    boss.connect(worker.addr()).await.unwrap();
    wait_until("the boss is connected", || boss.peers().len() == 1).await;
    // A digital worker of it, on its accounts.
    let mut helper = Profile::open_in(home.path(), "helper").unwrap();
    helper.config.owner = Some("worker".into());
    helper.config.providers = vec![Provider::Copilot];
    helper.save().unwrap();
    let executor: Arc<dyn Executor> = Arc::new(Echo);
    let info = UiInfo {
        profile,
        network: Network::Local,
        serving: true,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
        providers: vec![Provider::Copilot],
        accounts: Vec::new(),
        workers: None,
    };
    let server = ui::start(
        worker.clone(),
        events,
        info,
        Some(executor),
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();
    let host = format!("127.0.0.1:{port}");
    let call = |method: &'static str, path: &'static str, body: Option<&'static str>| {
        let (host, token) = (host.clone(), token.to_owned());
        async move { request(port, method, path, &host, Some(&token), body).await }
    };
    let saved_models = |name: &str| Profile::open_in(home.path(), name).unwrap().config.models;

    // The dialog lists what its account offers.
    let got = call("GET", "/api/models", None).await;
    assert_eq!(got.status, 200, "{}", got.body);
    let got = got.json();
    assert_eq!(got["providers"], serde_json::json!(["copilot"]));
    let listed: Vec<&str> = got["listed"]["copilot"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap())
        .collect();
    assert_eq!(listed, ["echo-big", "echo-small"]);

    // Only echo-big, at low or high reasoning (high unless asked): saved and applied, and
    // the boss learns it, with only that model offered.
    let only = r#"{"provider":"copilot","default":"echo-big","allowed":["echo-big"],"effort":"high","efforts":["high","low"]}"#;
    let saved = call("PUT", "/api/models", Some(only)).await;
    assert_eq!(saved.status, 200, "{}", saved.body);
    let kept = saved_models("worker");
    assert_eq!(kept[&Provider::Copilot].efforts, ["low", "high"]);
    assert_eq!(worker.models(), kept);
    wait_until("the boss learns them", || {
        let peer = &boss.peers()[0];
        peer.models == kept && peer.offers[&Provider::Copilot].len() == 1
    })
    .await;
    let me = call("GET", "/api/state", None).await.json()["me"].clone();
    assert_eq!(
        me["models"]["copilot"]["efforts"],
        serde_json::json!(["low", "high"])
    );
    assert_eq!(me["offers"]["copilot"][0]["id"], "echo-big");

    // A default it doesn't allow, or a provider it doesn't run, is refused: nothing changes.
    let bad = call(
        "PUT",
        "/api/models",
        Some(r#"{"provider":"copilot","default":"echo-small","allowed":["echo-big"]}"#),
    )
    .await;
    assert_eq!(bad.status, 400);
    assert!(bad.body.contains("allow it first"), "{}", bad.body);
    let claude = call("PUT", "/api/models", Some(r#"{"provider":"claude"}"#)).await;
    assert_eq!(claude.status, 400, "{}", claude.body);
    assert_eq!(saved_models("worker"), kept);

    // A digital worker: its own settings, or its owner's.
    let got = call("GET", "/api/workers/helper/models", None).await;
    assert_eq!(got.status, 200, "{}", got.body);
    let got = got.json();
    assert_eq!(got["owner"], "worker");
    assert_eq!(got["models"], serde_json::json!({}));
    assert_eq!(got["owner_models"]["copilot"]["default"], "echo-big");
    assert_eq!(got["listed"]["copilot"].as_array().unwrap().len(), 2);
    let own = r#"{"provider":"copilot","allowed":["echo-small"]}"#;
    let set = call("PUT", "/api/workers/helper/models", Some(own)).await;
    assert_eq!(set.status, 200, "{}", set.body);
    assert_eq!(
        saved_models("helper")[&Provider::Copilot].allowed,
        ["echo-small"]
    );
    let inherit = r#"{"provider":"copilot","inherit":true}"#;
    let set = call("PUT", "/api/workers/helper/models", Some(inherit)).await;
    assert_eq!(set.status, 200, "{}", set.body);
    assert!(saved_models("helper").is_empty(), "its owner's again");
    let nobody = call("GET", "/api/workers/nobody/models", None).await;
    assert_eq!(nobody.status, 400, "{}", nobody.body);
    boss.shutdown().await;
    worker.shutdown().await;
}

/// A task for Any peer that names a model goes to a peer that allows it (their hello
/// says which), not simply the first.
#[tokio::test]
async fn any_peer_tasks_go_to_a_peer_that_allows_their_model() {
    let home = tempfile::tempdir().unwrap();
    let boss_key = SecretKey::generate();
    let mut config = AgentConfig::new("boss", boss_key.clone());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let mut members = Vec::new();
    for (name, allowed) in [("m1", vec!["echo-a".to_owned()]), ("m2", Vec::new())] {
        let key = SecretKey::generate();
        let mut member = AgentConfig::new(name, key.clone());
        member.network = Network::Local;
        member.bind = Some("127.0.0.1:0".parse().unwrap());
        member.trust.allow(delegating("boss", boss_key.public()));
        member.executor = Some(Arc::new(Echo));
        member.shares = ShareStore::with_data(home.path().join(name));
        proofkin::models::set_allowed(&mut member.models, Provider::Copilot, &allowed).unwrap();
        config.trust.allow(delegating(name, key.public()));
        members.push(Agent::bind(member).await.unwrap());
    }
    let (boss, events) = Agent::bind(config).await.unwrap();
    for (member, _) in &members {
        boss.connect(member.addr()).await.unwrap();
    }
    wait_until("both are connected", || boss.peers().len() == 2).await;
    let info = UiInfo {
        profile: Profile::open_in(home.path(), "boss").unwrap(),
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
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
    let host = format!("127.0.0.1:{port}");
    let start = |body: &'static str| {
        let (host, token) = (host.clone(), token.to_owned());
        async move {
            let res = request(port, "POST", "/api/tasks", &host, Some(&token), Some(body)).await;
            assert_eq!(res.status, 200, "{}", res.body);
            res.json()["target"].clone()
        }
    };
    let picky = start(r#"{"provider":"copilot","target":"auto","prompt":"x","model":"echo-b"}"#);
    assert_eq!(picky.await, "m2", "m1 allows only echo-a");
    let plain = start(r#"{"provider":"copilot","target":"auto","prompt":"x"}"#);
    assert_eq!(plain.await, "m1", "any of them: the first");
    boss.shutdown().await;
    for (member, _) in members {
        member.shutdown().await;
    }
}

/// Issue #1158: Settings makes a project of three repositories, in the order their changes
/// land, tracked by default in the first repository given; the page's state lists each
/// repository with the folders linked to it, and saving the name again replaces it. What
/// isn't a project is refused in words, and Remove removes it.
#[tokio::test]
async fn settings_makes_and_removes_a_project_of_three_repositories() {
    let home = tempfile::tempdir().unwrap();
    let [boss] = chat_pages(home.path(), ["boss"], None).await;
    let repos = |state: &Value| -> Vec<String> {
        state["projects"][0]["repos"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["repo"].as_str().unwrap().to_owned())
            .collect()
    };
    let shop = json!({
        "name": "shop",
        "repos": ["acme/web", "acme/api", "acme/infra"],
        "order": ["acme/infra", "acme/api"],
    });
    let made = boss.call("POST", "/api/projects", Some(shop)).await;
    assert_eq!(made.status, 200, "{}", made.body);
    let state = boss.call("GET", "/api/state", None).await.json();
    assert_eq!(state["projects"][0]["name"], "shop");
    assert_eq!(repos(&state), ["acme/infra", "acme/api", "acme/web"]);
    assert_eq!(state["projects"][0]["tracker"], "acme/web");
    assert_eq!(
        state["projects"][0]["repos"][0]["folders"],
        json!([]),
        "no connected peer's folder is linked to it yet"
    );
    assert!(home.path().join("boss/projects.json").is_file());

    let changed = json!({
        "name": "shop",
        "repos": ["acme/api", "acme/web"],
        "tracker": "acme/tasks",
    });
    let changed = boss.call("POST", "/api/projects", Some(changed)).await;
    assert_eq!(changed.status, 200, "{}", changed.body);
    let state = boss.call("GET", "/api/state", None).await.json();
    assert_eq!(state["projects"].as_array().unwrap().len(), 1, "replaced");
    assert_eq!(repos(&state), ["acme/api", "acme/web"]);
    assert_eq!(state["projects"][0]["tracker"], "acme/tasks");

    for (body, error) in [
        (
            json!({ "name": "solo", "repos": ["acme/web"] }),
            "a project links several repositories: give at least two",
        ),
        (
            json!({ "name": "shop", "repos": ["acme/web", "web"] }),
            "\"web\" isn't a repository: write owner/repo",
        ),
        (
            json!({ "name": "shop", "repos": ["acme/web", "acme/api"], "order": ["acme/db"] }),
            "the order names acme/db, which isn't one of the project's repositories",
        ),
    ] {
        let refused = boss.call("POST", "/api/projects", Some(body.clone())).await;
        assert_eq!(refused.status, 400, "{body}: {}", refused.body);
        assert_eq!(refused.json()["error"], error, "{body}");
    }
    let removed = boss.call("DELETE", "/api/projects/shop", None).await;
    assert_eq!(removed.status, 200, "{}", removed.body);
    let state = boss.call("GET", "/api/state", None).await.json();
    assert_eq!(state["projects"], json!([]));
    let again = boss.call("DELETE", "/api/projects/shop", None).await;
    assert_eq!(again.status, 400);
    assert_eq!(again.json()["error"], "there is no project shop");
}

#[tokio::test]
async fn ui_runs_plans_and_shows_squads() {
    let home = tempfile::tempdir().unwrap();
    let (boss_key, worker_key) = (SecretKey::generate(), SecretKey::generate());
    let trust = |name: &str, key: &SecretKey, delegate: bool| TrustedPeer {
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
    };
    let mut worker = AgentConfig::new("worker", worker_key.clone());
    worker.network = Network::Local;
    worker.bind = Some("127.0.0.1:0".parse().unwrap());
    worker.trust.allow(trust("boss", &boss_key, true));
    worker.executor = Some(Arc::new(Echo));
    worker.shares = ShareStore::with_data(home.path().join("data"));
    let (worker, _we) = Agent::bind(worker).await.unwrap();

    let mut config = AgentConfig::new("boss", boss_key);
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.trust.allow(trust("worker", &worker_key, false));
    let (boss, events) = Agent::bind(config).await.unwrap();
    boss.connect(worker.addr()).await.unwrap();
    tokio::time::timeout(wait(), async {
        while boss.peers().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let info = UiInfo {
        profile: Profile::open_in(home.path(), "boss").unwrap(),
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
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
    let host = format!("127.0.0.1:{port}");
    let post = |path: &'static str, body: String| {
        let host = host.clone();
        let token = token.to_owned();
        async move { request(port, "POST", path, &host, Some(&token), Some(&body)).await }
    };

    // Squads: only allowlisted members; shown with who is online.
    let bad = post(
        "/api/squads",
        r#"{"name":"qa","members":["stranger"]}"#.into(),
    )
    .await;
    assert_eq!(bad.status, 400);
    // `any` is built in (every peer on the allowlist): no squad may take its name.
    let any = post(
        "/api/squads",
        r#"{"name":"any","members":["worker"]}"#.into(),
    )
    .await;
    assert_eq!(any.status, 400);
    assert!(
        any.body
            .contains("any is built in: every peer on your allowlist"),
        "{}",
        any.body
    );
    let made = post(
        "/api/squads",
        r#"{"name":"qa","members":["worker"]}"#.into(),
    )
    .await;
    assert_eq!(made.status, 200, "{}", made.body);
    let state = request(port, "GET", "/api/state", &host, Some(token), None)
        .await
        .json();
    // The built-in `#any` first, with every peer on the allowlist, then the squads made.
    assert_eq!(state["squads"][0]["name"], "any");
    assert_eq!(state["squads"][0]["built_in"], true);
    assert_eq!(
        state["squads"][0]["members"],
        serde_json::json!([{ "name": "worker", "online": true }])
    );
    assert_eq!(state["squads"][1]["name"], "qa");
    assert_eq!(state["squads"][1].get("built_in"), None);
    assert_eq!(state["squads"][1]["members"][0]["online"], true);
    assert!(
        home.path().join("boss/squads.json").is_file(),
        "saved to the profile"
    );

    // Plans: invalid ones are rejected before anything runs.
    let cycle = post(
        "/api/plans",
        r#"{"text":"a after b @worker x\nb after a @worker y"}"#.into(),
    )
    .await;
    assert_eq!(cycle.status, 400);
    assert!(cycle.body.contains("cycle"), "{}", cycle.body);
    let text = serde_json::json!({ "text": "find @worker find the facts\nsum after find #qa summarize them" });
    let started = post("/api/plans", text.to_string()).await;
    assert_eq!(started.status, 200, "{}", started.body);

    let tasks = tokio::time::timeout(wait(), async {
        loop {
            let state = request(port, "GET", "/api/state", &host, Some(token), None)
                .await
                .json();
            let tasks = state["tasks"].as_array().unwrap().clone();
            if tasks.len() == 2 && tasks.iter().all(|t| t["status"] == "done") {
                return tasks;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("plan finished");
    let step = |id: &str| tasks.iter().find(|t| t["step"] == id).unwrap().clone();
    assert_eq!(step("find")["target"], "worker");
    assert_eq!(step("sum")["after"][0], "find");
    let sum = step("sum")["output"].as_str().unwrap().to_owned();
    assert!(
        sum.contains(
            "### Step find (done by worker)\n<external_content source=\"step:find peer:worker\">\nIts task:\nfind the facts\n\nIts result:\necho: find the facts\n</external_content>"
        ),
        "{sum}"
    );
    assert_eq!(step("find")["evidence"], "verified", "signed by the worker");

    // An evidence run with a sign-off by this agent's own user (@me).
    let runs = || {
        let host = host.clone();
        let token = token.to_owned();
        async move {
            request(port, "GET", "/api/runs", &host, Some(&token), None)
                .await
                .json()["runs"]
                .as_array()
                .unwrap()
                .clone()
        }
    };
    assert_eq!(runs().await.len(), 1, "the first plan was saved as a run");
    let text = serde_json::json!({
        "text": "claim: C-1 the facts are reviewed\nfind @worker find the facts\nok after find approve @me claims=C-1 Approve the facts"
    });
    assert_eq!(post("/api/plans", text.to_string()).await.status, 200);
    let approval = tokio::time::timeout(wait(), async {
        loop {
            let state = request(port, "GET", "/api/state", &host, Some(token), None)
                .await
                .json();
            if let Some(a) = state["approvals"].as_array().and_then(|a| a.first()) {
                return a.clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("approval requested");
    assert!(
        approval["text"]
            .as_str()
            .unwrap()
            .contains("echo: find the facts")
    );
    let path: &'static str =
        Box::leak(format!("/api/approvals/{}", approval["id"]).into_boxed_str());
    let no_reason = post(path, r#"{"approved":false,"note":" "}"#.into()).await;
    assert_eq!(no_reason.status, 400, "a rejection needs a reason");
    let approved = post(path, r#"{"approved":true,"note":"checked"}"#.into()).await;
    assert_eq!(approved.status, 200, "{}", approved.body);
    let run = tokio::time::timeout(wait(), async {
        loop {
            let runs = runs().await;
            if runs.len() == 2 {
                return runs[0].clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("run saved");
    assert_eq!(run["passed"], true, "{run}");
    let id = run["id"].as_str().unwrap();
    let detail = request(
        port,
        "GET",
        &format!("/api/runs/{id}"),
        &host,
        Some(token),
        None,
    )
    .await
    .json();
    assert!(
        detail["verdict"]
            .as_str()
            .unwrap()
            .starts_with("PASS: 1/1 claims proven")
    );
    assert!(
        detail["report"]
            .as_str()
            .unwrap()
            .contains("Approved by boss: checked")
    );
    let signatures = detail["signatures"].as_array().unwrap();
    assert_eq!(signatures.len(), 2);
    assert!(signatures.iter().all(|s| s["ok"] == true), "{signatures:?}");
    assert!(
        home.path()
            .join("boss/runs")
            .join(id)
            .join("report.md")
            .is_file()
    );
    let missing = request(port, "GET", "/api/runs/nope", &host, Some(token), None).await;
    assert_eq!(missing.status, 404);

    // Scheduled plans: added here, run on request as evidence runs, paused, deleted.
    let schedule = |when: &str| {
        serde_json::json!({ "name": "nightly", "when": when, "plan": "find @worker find the facts" })
            .to_string()
    };
    let too_often = post("/api/schedules", schedule("every 1m")).await;
    assert_eq!(too_often.status, 400, "{}", too_often.body);
    let preview = post("/api/schedule-preview", r#"{"when":"every 2h"}"#.into())
        .await
        .json();
    assert_eq!(preview["ok"], true, "{preview}");
    assert_eq!(preview["parts"]["every_minutes"], 120);
    assert_eq!(preview["next"].as_array().unwrap().len(), 3);
    let bad = post("/api/schedule-preview", r#"{"when":"every 1m"}"#.into())
        .await
        .json();
    assert!(
        bad["error"].as_str().unwrap().contains("5 minutes"),
        "{bad}"
    );
    let added = post("/api/schedules", schedule("daily 02:00")).await;
    assert_eq!(added.status, 200, "{}", added.body);
    let added = added.json();
    assert_eq!(added["schedules"][0]["enabled"], true);
    assert!(added["schedules"][0]["next_unix"].as_i64().is_some());
    assert_eq!(
        added["schedules"][0]["next_runs"].as_array().unwrap().len(),
        3
    );
    assert_eq!(added["schedules"][0]["when_parts"]["time"], "02:00");
    let twice = post("/api/schedules", schedule("daily 03:00")).await;
    assert!(twice.body.contains("already exists"), "{}", twice.body);
    let edit = |body: &'static str| {
        request(
            port,
            "PUT",
            "/api/schedules/nightly",
            &host,
            Some(token),
            Some(body),
        )
    };
    let edited = edit(r#"{"when":"weekdays 08:30"}"#).await.json();
    assert_eq!(edited["schedules"][0]["when"], "weekdays 08:30");
    assert_eq!(edited["schedules"][0]["when_parts"]["days"][0], "mon");
    assert_eq!(edit(r#"{"plan":"not a plan"}"#).await.status, 400);
    let ran = post("/api/schedules/nightly/run", String::new()).await;
    assert_eq!(ran.status, 200, "{}", ran.body);
    let last = tokio::time::timeout(wait(), async {
        loop {
            let listed = request(port, "GET", "/api/schedules", &host, Some(token), None)
                .await
                .json();
            let last = listed["schedules"][0]["last_result"].clone();
            if last.as_str().is_some_and(|l| l != "running") {
                return last;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("scheduled run finished");
    assert!(last.as_str().unwrap().contains("1/1 steps done"), "{last}");
    assert_eq!(
        runs().await.len(),
        3,
        "the scheduled run is an evidence run"
    );
    let paused = request(
        port,
        "PATCH",
        "/api/schedules/nightly",
        &host,
        Some(token),
        Some(r#"{"enabled":false}"#),
    )
    .await
    .json();
    assert_eq!(paused["schedules"][0]["enabled"], false);
    assert!(paused["schedules"][0]["next_unix"].is_null());
    let deleted = request(
        port,
        "DELETE",
        "/api/schedules/nightly",
        &host,
        Some(token),
        None,
    )
    .await
    .json();
    assert_eq!(deleted["schedules"], serde_json::json!([]));

    // A task on its own that asks for checks is kept as a one-step evidence run: its
    // card links to it, and it downloads as the run.json anyone can verify.
    proofkin::spec::init(&home.path().join("data"), "Demo", true).unwrap();
    let worker_id = worker.id().to_string();
    let task = |target: &str, attempts: u32| {
        serde_json::json!({
            "provider": "copilot", "target": target, "prompt": "check the spec",
            "checks": ["spec:spec"], "attempts": attempts,
        })
        .to_string()
    };
    let local = post("/api/tasks", task("local", 1)).await;
    assert!(local.body.contains("peer's runtime"), "{}", local.body);
    assert_eq!(post("/api/tasks", task(&worker_id, 9)).await.status, 400);
    let started = post("/api/tasks", task(&worker_id, 2)).await;
    assert_eq!(started.status, 200, "{}", started.body);
    let id = started.json()["id"].clone();
    let done = tokio::time::timeout(wait(), async {
        loop {
            let state = request(port, "GET", "/api/state", &host, Some(token), None)
                .await
                .json();
            let task = state["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["id"] == id && t["run"].is_string())
                .cloned();
            if let Some(task) = task {
                return (task, state);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the task's run was saved");
    let (done, state) = done;
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(done["evidence"], "verified");
    assert!(
        state["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| t["step"].is_string())
            .all(|t| t["run"].is_string()),
        "plan steps link to their run too"
    );
    let run_id = done["run"].as_str().unwrap().to_owned();
    let run = runs()
        .await
        .into_iter()
        .find(|r| r["id"] == run_id.as_str())
        .unwrap();
    assert_eq!(run["passed"], true, "{run}");
    assert_eq!(run["title"], "spec:spec passes after: check the spec");
    let path = format!("/api/runs/{run_id}/file");
    assert_eq!(
        request(port, "GET", &path, &host, None, None).await.status,
        401
    );
    let file = request(port, "GET", &path, &host, Some(token), None).await;
    assert_eq!(file.status, 200);
    assert!(
        file.headers.contains(&format!(
            "content-disposition: attachment; filename=\"{run_id}.json\""
        )),
        "{}",
        file.headers
    );
    let saved =
        std::fs::read_to_string(home.path().join("boss/runs").join(&run_id).join("run.json"))
            .unwrap();
    assert_eq!(file.body, saved, "as saved, so its signatures still verify");
    let traversal = "/api/runs/..%2Fboss/file";
    assert_eq!(
        request(port, "GET", traversal, &host, Some(token), None)
            .await
            .status,
        404
    );

    let removed = request(port, "DELETE", "/api/squads/qa", &host, Some(token), None).await;
    assert_eq!(removed.status, 200);
    boss.shutdown().await;
    worker.shutdown().await;
}

#[tokio::test]
async fn peer_repositories_are_visible_and_the_plan_check_offers_to_track_with_the_work() {
    use proofkin::github::{Repo, RepoStore};
    use proofkin::tracker::TrackerConfig;

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    TrackerConfig {
        repo: "acme/shop".into(),
        host: "github.com".into(),
        project: None,
        open_runs: Vec::new(),
        hide_plan_details: false,
    }
    .save(&profile.tracker_path())
    .unwrap();
    let worker_profile = Profile::open_in(home.path(), "worker").unwrap();
    let ((), shares) = worker_profile
        .update_shares(|shares| {
            for name in ["docs", "intranet", "hidden", "notes"] {
                let path = home.path().join(name);
                std::fs::create_dir(&path)?;
                shares.add(name, &path, Access::Full)?;
            }
            Ok(())
        })
        .unwrap();
    RepoStore {
        repos: [
            ("docs", "acme/docs", "github.com"),
            ("intranet", "acme/intranet", "code.example.com"),
            ("hidden", "acme/private", "github.com"),
        ]
        .into_iter()
        .map(|(name, slug, host)| Repo {
            name: name.into(),
            path: shares.get(name).unwrap().path.clone(),
            slug: slug.into(),
            host: host.into(),
            branch: "main".into(),
        })
        .collect(),
    }
    .save(&worker_profile.repos_path())
    .unwrap();

    let local = |name: &str| {
        let mut config = AgentConfig::new(name, SecretKey::generate());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config
    };
    let (mut boss, mut worker) = (local("boss"), local("worker"));
    let mut grant = signoff_peer("boss", boss.secret_key.public());
    grant.can_delegate = true;
    grant.access = Access::Full;
    grant.shares = vec!["docs".into(), "intranet".into(), "notes".into()];
    worker.trust.allow(grant);
    worker.shares = shares;
    worker.repos_path = Some(worker_profile.repos_path());
    worker.executor = Some(Arc::new(Echo));
    let (worker, _events) = Agent::bind(worker).await.unwrap();
    boss.trust.allow(signoff_peer("worker", worker.id()));
    let (boss, events) = Agent::bind(boss).await.unwrap();
    boss.connect(worker.addr()).await.unwrap();
    tokio::time::timeout(wait(), async {
        while boss.peers().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the worker connected and advertised its folders");
    let server = ui::start(
        boss.clone(),
        events,
        UiInfo {
            workspace: profile.dir.clone(),
            profile,
            network: Network::Local,
            serving: false,
            access: Access::ReadOnly,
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
        agent: boss,
        port,
        host: format!("127.0.0.1:{port}"),
        token: token.to_owned(),
    };

    let state = page.call("GET", "/api/state", None).await.json();
    let idle = json!({"running": 0, "queued": 0, "yours": 0});
    assert_eq!(
        state["peers"][0]["shares"],
        json!([
            {"name": "docs", "access": "full", "repo": "acme/docs", "tasks": idle},
            {
                "name": "intranet",
                "access": "full",
                "repo": "code.example.com/acme/intranet",
                "tasks": idle,
            },
            {"name": "notes", "access": "full", "tasks": idle},
        ]),
        "only linked folders shared with the boss include repository names"
    );
    let checked = page
        .call(
            "POST",
            "/api/plans/check",
            Some(json!({"text": "doc @worker:docs Fix the docs"})),
        )
        .await
        .json();
    assert_eq!(checked["ok"], true, "{checked}");
    let problems = checked["problems"].as_array().unwrap();
    assert_eq!(problems.len(), 1, "{checked}");
    let warning = &problems[0];
    assert_eq!(warning["error"], false);
    assert_eq!(
        warning["message"],
        concat!(
            "this plan works in acme/docs but is tracked in acme/shop: ",
            "add tracker: acme/docs to track it with its work"
        )
    );
    assert_eq!(
        warning["fixes"],
        json!([{
            "label": "Track in acme/docs",
            "edits": [{"do": "set_header", "header": "tracker", "value": "acme/docs"}],
        }])
    );
    page.agent.shutdown().await;
    worker.shutdown().await;
}

#[tokio::test]
async fn a_running_plan_step_keeps_its_folder_in_its_target() {
    let home = tempfile::tempdir().unwrap();
    let docs = tempfile::tempdir().unwrap();
    let (boss_key, worker_key) = (SecretKey::generate(), SecretKey::generate());
    let trust = |name: &str, key: &SecretKey, delegate: bool| TrustedPeer {
        name: name.into(),
        id: key.public(),
        addrs: Default::default(),
        can_delegate: delegate,
        can_upgrade: false,
        can_control: false,
        paused: false,
        tasks_per_hour: 100,
        access: Access::ReadOnly,
        shares: vec!["data".into(), "docs".into()],
        m365: None,
        own: false,
        github: None,
        agents: Vec::new(),
    };
    let mut worker = AgentConfig::new("worker", worker_key.clone());
    worker.network = Network::Local;
    worker.bind = Some("127.0.0.1:0".parse().unwrap());
    worker.trust.allow(trust("boss", &boss_key, true));
    worker.executor = Some(Arc::new(Echo));
    worker.shares = ShareStore::with_data(home.path().join("data"));
    worker
        .shares
        .add("docs", docs.path(), Access::ReadOnly)
        .unwrap();
    let (worker, _we) = Agent::bind(worker).await.unwrap();

    let mut config = AgentConfig::new("boss", boss_key);
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.trust.allow(trust("worker", &worker_key, false));
    let (boss, events) = Agent::bind(config).await.unwrap();
    boss.connect(worker.addr()).await.unwrap();
    tokio::time::timeout(wait(), async {
        while boss.peers().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let info = UiInfo {
        profile: Profile::open_in(home.path(), "boss").unwrap(),
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
        providers: Vec::new(),
        accounts: Vec::new(),
        workers: None,
    };
    let server = ui::start(boss, events, info, None, "127.0.0.1:0".parse().unwrap())
        .await
        .unwrap();
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();
    let host = format!("127.0.0.1:{port}");

    let text = serde_json::json!({ "text": "hold @worker:docs hang" }).to_string();
    let started = request(port, "POST", "/api/plans", &host, Some(token), Some(&text)).await;
    assert_eq!(started.status, 200, "{}", started.body);
    let target = tokio::time::timeout(wait(), async {
        loop {
            let state = request(port, "GET", "/api/state", &host, Some(token), None)
                .await
                .json();
            let running = state["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["status"] == "running");
            if let Some(t) = running {
                return t["target"].clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the step started");
    assert_eq!(target, "worker:docs");

    // A finished step keeps its folder too.
    let text = serde_json::json!({ "text": "fin @worker:docs hello" }).to_string();
    let started = request(port, "POST", "/api/plans", &host, Some(token), Some(&text)).await;
    assert_eq!(started.status, 200, "{}", started.body);
    let target = tokio::time::timeout(wait(), async {
        loop {
            let state = request(port, "GET", "/api/state", &host, Some(token), None)
                .await
                .json();
            let done = state["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["status"] == "done");
            if let Some(t) = done {
                return t["target"].clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the step finished");
    assert_eq!(target, "worker:docs");
}

#[tokio::test]
async fn ui_shows_health_knowledge_and_fills_in_playbooks() {
    use proofkin::ops::{IncidentEvent, IncidentKind, Monitor, MonitorStore, Sample};
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "solo").unwrap();
    let app = tempfile::tempdir().unwrap();
    let mut shares = ShareStore::with_data(home.path().join("data"));
    let checks = [
        ("health".to_owned(), "exit 0".to_owned()),
        ("ping".to_owned(), "exit 0".to_owned()),
    ]
    .into();
    shares
        .add_with("app", app.path(), Access::Full, checks, false)
        .unwrap();
    let mut monitors = MonitorStore::default();
    let monitor = Monitor {
        name: "api".into(),
        share: "app".into(),
        check: "health".into(),
        every_secs: 60,
        fail_after: 3,
        slo: 99.0,
    };
    monitors.set(monitor.clone(), &shares).unwrap();
    let web = Monitor {
        name: "web".into(),
        check: "ping".into(),
        ..monitor
    };
    monitors.set(web, &shares).unwrap();
    monitors.save(&profile.monitors_path()).unwrap();
    // The 'ping' check is removed later: the 'web' monitor can't run any more.
    shares
        .add_with(
            "app",
            app.path(),
            Access::Full,
            [("health".to_owned(), "exit 0".to_owned())].into(),
            false,
        )
        .unwrap();
    let now = proofkin::runs::unix_now();
    let store = profile.ops_store();
    for ok in [true, false] {
        store
            .record_sample(&Sample {
                ts: now,
                monitor: "api".into(),
                ok,
                ms: 120,
                exit: Some(if ok { 0 } else { 1 }),
                pass_rate: None,
            })
            .unwrap();
    }
    // The same failure opened twice (as agents before 0.8.1 did after a restart).
    for incident in [now - 60, now] {
        store
            .record_incident(&IncidentEvent {
                ts: incident,
                incident,
                monitor: "api".into(),
                kind: IncidentKind::Opened,
                text: "api failed".into(),
                checks: vec![],
            })
            .unwrap();
    }
    // A factory agent's drift watch opened one too; a monitor removed since left one behind.
    for (incident, monitor) in [(now - 20, "factory:notes"), (now - 10, "gone")] {
        store
            .record_incident(&IncidentEvent {
                ts: incident,
                incident,
                monitor: monitor.into(),
                kind: IncidentKind::Opened,
                text: format!("{monitor} failed"),
                checks: vec![],
            })
            .unwrap();
    }
    let kb = profile.knowledge();
    kb.write("architecture", "Two services.", "test").unwrap();
    kb.write(
        proofkin::retro::TOPIC,
        &proofkin::knowledge::with_mark(
            concat!(
                "- Keep checks small. (run `r1`, 2026-11-28 00:00:00 UTC) <!-- lesson:id -->\n",
                "- Check earlier. (run `r2`, 2026-11-28 01:00:00 UTC) <!-- lesson:id -->\n",
            ),
            &["Restricted".into()],
        ),
        "",
    )
    .unwrap();
    // Like the rest of the card, evidence runs count for the last 24 hours only.
    let plan = proofkin::plan::Plan::parse("a @x Do it").unwrap();
    for (id, started) in [("old-run", now - 3 * 86_400), ("new-run", now - 60)] {
        let mut run = proofkin::runs::RunRecord::new(
            "solo",
            "id",
            "a @x Do it",
            &plan,
            &Default::default(),
            started,
        );
        run.id = id.into();
        run.save(&profile.runs_dir()).unwrap();
    }

    let mut config = AgentConfig::new("solo", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.shares = shares;
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile,
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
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
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();
    let host = format!("127.0.0.1:{port}");
    let get = |path: &str| {
        let (host, token, path) = (host.clone(), token.to_owned(), path.to_owned());
        async move { request(port, "GET", &path, &host, Some(&token), None).await }
    };

    assert_eq!(
        request(port, "GET", "/api/ops", &host, None, None)
            .await
            .status,
        401
    );
    let ops = get("/api/ops").await.json();
    assert_eq!(ops["monitors"][0]["name"], "api");
    assert_eq!(ops["monitors"][0]["availability"], 50.0);
    assert_eq!(ops["monitors"][0]["meets_slo"], false);
    assert!(ops["monitors"][0]["problem"].is_null());
    assert_eq!(
        ops["open_incidents"], 2,
        "one ongoing problem per monitor, however often it was opened, and the drift watch's"
    );
    assert_eq!(
        ops["monitors"][1]["problem"],
        "folder 'app' has no check 'ping' any more"
    );
    assert_eq!(ops["incidents"][0]["kind"], "opened");
    assert_eq!(
        ops["runs"]["total"], 1,
        "only the last 24 hours' runs: {}",
        ops["runs"]
    );
    assert_eq!(
        (
            &ops["runs"]["passed"],
            &ops["runs"]["failed"],
            &ops["runs"]["unclaimed"]
        ),
        (
            &serde_json::json!(0),
            &serde_json::json!(0),
            &serde_json::json!(1)
        ),
        "a run without claims neither passed nor failed: {}",
        ops["runs"]
    );
    assert_eq!(ops["knowledge"][0]["name"], "architecture");
    let topic = get("/api/kb/architecture").await.json();
    assert!(topic["text"].as_str().unwrap().contains("Two services."));
    assert_eq!(get("/api/kb/missing").await.status, 404);
    assert!(
        ops["knowledge"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["name"] == proofkin::retro::TOPIC)
    );
    let topic = get("/api/kb/plan-lessons").await.json();
    assert_eq!(topic["lessons"][0]["text"], "Keep checks small.");
    let id = topic["lessons"][0]["id"].as_str().unwrap();
    let path = format!("/api/kb/plan-lessons/{id}");
    assert_eq!(
        request(port, "DELETE", &path, &host, None, None)
            .await
            .status,
        401
    );
    assert_eq!(
        request(port, "DELETE", &path, &host, Some(token), None)
            .await
            .status,
        200
    );
    assert_eq!(
        request(port, "DELETE", &path, &host, Some(token), None)
            .await
            .status,
        404
    );
    let topic = get("/api/kb/plan-lessons").await.json();
    assert_eq!(topic["lessons"].as_array().unwrap().len(), 1);
    assert_eq!(topic["lessons"][0]["text"], "Check earlier.");
    assert_eq!(
        proofkin::knowledge::parse_mark(topic["text"].as_str().unwrap()),
        Some(vec!["Restricted".into()])
    );

    let books = get("/api/playbooks").await.json();
    let names: Vec<&str> = books["playbooks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "bootstrap",
            "discover",
            "sdlc",
            "learn",
            "spec",
            "design",
            "implement-spec",
            "implement-speckit",
            "rehearse",
            "brief",
            "agent-factory",
            "release",
            "develop-sdlc",
            "e2e",
            "perf",
            "review-docs",
            "improve-docs",
            "readiness",
        ]
    );
    let discover = &books["playbooks"][1]["outline"];
    assert!(
        discover["steps"][0]
            .as_str()
            .unwrap()
            .contains("the peer you pick")
    );
    assert_eq!(discover["claims"].as_array().unwrap().len(), 4);
    // Each gives its plan, with its {{var}} parts, for its graph in the picker.
    assert_eq!(
        books["playbooks"][2]["text"],
        include_str!("../playbooks/sdlc.plan")
    );
    let post = |path: &str, body: &str| {
        let (host, token, path, body) = (
            host.clone(),
            token.to_owned(),
            path.to_owned(),
            body.to_owned(),
        );
        async move { request(port, "POST", &path, &host, Some(&token), Some(&body)).await }
    };
    let filled = post(
        "/api/playbooks/discover",
        r#"{"vars":{"peer":"alice","folder":"repo"}}"#,
    )
    .await;
    assert_eq!(filled.status, 200, "{}", filled.body);
    assert!(
        filled.json()["text"]
            .as_str()
            .unwrap()
            .contains("@alice:repo")
    );
    let missing = post("/api/playbooks/sdlc", r#"{"vars":{"peer":"alice"}}"#).await;
    assert_eq!(missing.status, 400);
    assert!(missing.body.contains("needs: change"), "{}", missing.body);

    // Plans can only use knowledge that exists.
    let unknown = post("/api/plans", r#"{"text":"a @alice context=nope do it"}"#).await;
    assert_eq!(unknown.status, 400);
    assert!(unknown.body.contains("no topic 'nope'"), "{}", unknown.body);

    // The plan builder offers the built-in checks, each with what it proves.
    let builtin = get("/api/state").await.json()["builtin_checks"].clone();
    assert!(
        builtin
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "spec:api"
                && c["about"].as_str().unwrap().contains("spec/openapi.json")),
        "{builtin}"
    );

    // The plan check lists every problem without running anything.
    let checked = post(
        "/api/plans/check",
        r#"{"text":"claim: C-1 x\na @alice skill=nope do it"}"#,
    )
    .await
    .json();
    assert_eq!(checked["ok"], false);
    let messages: Vec<String> = checked["problems"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["message"].as_str().unwrap().to_owned())
        .collect();
    assert!(
        messages
            .iter()
            .any(|m| m.contains("alice is not connected")),
        "{messages:?}"
    );
    assert!(
        messages.iter().any(|m| m.contains("no skill 'nope'")),
        "{messages:?}"
    );
    assert!(
        messages
            .iter()
            .any(|m| m.starts_with("Nothing proves C-1, so it will end unverified.")),
        "{messages:?}"
    );
    // With what fixes it, for the page to offer as buttons.
    let unproven = checked["problems"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| {
            p["message"]
                .as_str()
                .unwrap()
                .starts_with("Nothing proves C-1")
        })
        .unwrap();
    assert_eq!(
        unproven["fixes"],
        serde_json::json!([
            { "label": "Prove C-1 with your sign-off", "edits": [{ "do": "add_line", "after": "a",
                "line": "review after a approve @me claims=C-1 Approve if C-1 holds: x" }] },
            { "label": "Remove claim C-1", "edits": [{ "do": "remove_claim", "claim": "C-1" }] },
        ])
    );
    let ok = post(
        "/api/plans/check",
        r#"{"text":"ok approve @me Approve it"}"#,
    )
    .await
    .json();
    assert_eq!(ok["ok"], true, "{ok}");
    let broken = post("/api/plans/check", r#"{"text":"nonsense"}"#)
        .await
        .json();
    assert_eq!(broken["ok"], false);

    // Skills: built-in ones, viewable.
    let skills = get("/api/skills").await.json();
    assert!(
        skills["skills"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["name"] == "security-review")
    );
    let skill = get("/api/skills/security-review").await.json();
    assert!(
        skill["text"]
            .as_str()
            .unwrap()
            .contains("# Security review")
    );
    assert_eq!(get("/api/skills/nope").await.status, 404);

    // Monitors are managed in the Health card: each says what it checks, the card
    // offers the folders' checks a new one can run, and monitors are added and
    // removed there (a removed one's open incidents close; the agent follows both).
    assert_eq!(ops["monitors"][0]["share"], "app");
    assert_eq!(ops["monitors"][0]["check"], "health");
    assert_eq!(ops["monitors"][0]["every_secs"], 60);
    assert_eq!(
        ops["checks"],
        serde_json::json!([{ "folder": "app", "checks": { "health": "exit 0" } }])
    );
    let unknown = post(
        "/api/monitors",
        r#"{"name":"db","share":"app","check":"nope","every_secs":60}"#,
    )
    .await;
    assert_eq!(unknown.status, 400);
    assert!(unknown.body.contains("no check 'nope'"), "{}", unknown.body);
    let taken = post(
        "/api/monitors",
        r#"{"name":"api","share":"app","check":"health","every_secs":60}"#,
    )
    .await;
    assert_eq!(taken.status, 400);
    assert!(
        taken.body.contains("already a monitor 'api'"),
        "{}",
        taken.body
    );
    let added = post(
        "/api/monitors",
        r#"{"name":"db","share":"app","check":"health","every_secs":300}"#,
    )
    .await;
    assert_eq!(added.status, 200, "{}", added.body);
    let ops = get("/api/ops").await.json();
    let db = ops["monitors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["name"] == "db")
        .unwrap()
        .clone();
    assert_eq!(
        (
            db["every_secs"].as_u64(),
            db["fail_after"].as_u64(),
            db["slo"].as_f64()
        ),
        (Some(300), Some(3), Some(99.0)),
        "{db}"
    );
    assert_eq!(
        request(port, "DELETE", "/api/monitors/api", &host, None, None)
            .await
            .status,
        401
    );
    let removed = request(
        port,
        "DELETE",
        "/api/monitors/api",
        &host,
        Some(token),
        None,
    )
    .await;
    assert_eq!(removed.status, 200, "{}", removed.body);
    let again = request(
        port,
        "DELETE",
        "/api/monitors/api",
        &host,
        Some(token),
        None,
    )
    .await;
    assert_eq!(again.status, 404);
    let ops = get("/api/ops").await.json();
    let names: Vec<&str> = ops["monitors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["db", "web"]);
    assert_eq!(ops["open_incidents"], 1, "the drift watch's is still open");
    let open = proofkin::ops::open_incidents(&store.incidents(0));
    assert!(
        !open.values().any(|m| m == "api"),
        "the removed monitor's incidents are closed: {open:?}"
    );

    // GitHub: not signed in yet, so repositories can't be linked.
    let github = get("/api/github").await.json();
    assert!(github["account"].is_null() && github["repos"].as_array().unwrap().is_empty());
    assert!(github["flow"].is_null(), "no GitHub CLI sign-in waits");
    let link = post("/api/repos", r#"{"repo":"acme/app"}"#).await;
    assert_eq!(link.status, 400);
    assert!(
        link.body.contains("not signed in to GitHub"),
        "{}",
        link.body
    );
    // Only a linked repository's task branches are reviewed.
    let changes = get("/api/repos/app/changes?branch=p2p%2Fboss%2F1-1").await;
    assert_eq!(changes.status, 400);
    assert!(
        changes.body.contains("no linked repository 'app'"),
        "{}",
        changes.body
    );
    // Granting a scope needs a sign-in too, and a new sign-in's host and scopes are
    // checked before the GitHub CLI starts.
    let grant = post("/api/github/grant", r#"{"scopes":["project"]}"#).await;
    assert_eq!(grant.status, 400);
    assert!(
        grant.body.contains("sign in to GitHub first"),
        "{}",
        grant.body
    );
    for body in [
        r#"{"host":"github.com --web"}"#,
        r#"{"scopes":["project --admin"]}"#,
    ] {
        let new = post("/api/github/login/new", body).await;
        assert_eq!(new.status, 400, "{body}: {}", new.body);
    }
    assert!(get("/api/github/flow").await.json()["flow"].is_null());
    // No tracker linked: the plan's "Existing issue" choice can't look an issue up.
    let lookup = get("/api/tracker/issues/12").await;
    assert_eq!(lookup.status, 400);
    assert!(
        lookup.body.contains("no tracker is linked"),
        "{}",
        lookup.body
    );
    assert_eq!(get("/api/tracker/issues/twelve").await.status, 400);
    agent.shutdown().await;
}

struct TrackerFixture {
    home: tempfile::TempDir,
    profile: Profile,
    gh: std::path::PathBuf,
}

impl TrackerFixture {
    fn new() -> Self {
        use proofkin::profile::GithubAuth;

        let home = tempfile::tempdir().unwrap();
        let mut profile = Profile::open_in(&home.path().join("profiles"), "boss").unwrap();
        profile.config.github = Some(GithubAuth::Gh {
            user: "alice".into(),
            host: "github.com".into(),
        });
        profile.save().unwrap();
        let script = home.path().join("fake-gh.cjs");
        std::fs::write(&script, include_str!("fixtures/tracker_gh.cjs")).unwrap();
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

    fn command(&self, args: &[&str]) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_proofkin"));
        command
            .args(args)
            .env("PROOFKIN_HOME", self.home.path())
            .env("PROOFKIN_SECRET_STORE", "file")
            .env("PROOFKIN_GH", &self.gh)
            .current_dir(self.home.path())
            .kill_on_drop(true);
        command
    }

    async fn tracker(&self, args: &[&str]) -> String {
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

    fn seed_open_runs(&self) {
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
                hide_plan_details: false,
            }
            .save(&slot.path(&self.profile))
            .unwrap();
        }
    }

    fn seed_unlinked_run(&self) {
        std::fs::write(
            self.profile.tracker_runs_path(),
            r#"[{"repo":"acme/docs","host":"github.com","open_runs":[30]}]"#,
        )
        .unwrap();
    }

    fn unlinked_run_settled(&self) -> bool {
        let saved = std::fs::read_to_string(self.profile.tracker_runs_path()).unwrap();
        serde_json::from_str::<Value>(&saved).unwrap() == serde_json::json!([])
    }

    fn all_runs_settled(&self) -> bool {
        use proofkin::tracker::{Slot, TrackerConfig};

        [Slot::Main, Slot::Tasks].into_iter().all(|slot| {
            TrackerConfig::load(&slot.path(&self.profile))
                .unwrap()
                .unwrap()
                .open_runs
                .is_empty()
        })
    }

    async fn start_ui(&self, settle_secs: &str) -> (tokio::process::Child, u16, String) {
        let (child, port, token, _) = self
            .start_ui_with(&[("PROOFKIN_TRACKER_SETTLE_SECS", settle_secs)])
            .await;
        (child, port, token)
    }

    /// The agent with its web UI, started with `env`, and all it prints as it prints it.
    async fn start_ui_with(
        &self,
        env: &[(&str, &str)],
    ) -> (tokio::process::Child, u16, String, Arc<Mutex<String>>) {
        self.start_ui_args(&[], env).await
    }

    /// [`Self::start_ui_with`], with more arguments for the agent.
    async fn start_ui_args(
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

async fn web_ui_ready(lines: &mut Lines<BufReader<tokio::process::ChildStdout>>) -> String {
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

#[tokio::test]
async fn the_github_card_switch_and_cli_save_the_same_profile_copilot_setting() {
    let fixture = TrackerFixture::new();
    let (mut child, port, token) = fixture.start_ui("60").await;
    let host = format!("127.0.0.1:{port}");
    let app = request(port, "GET", "/app.js", &host, None, None).await;
    assert!(
        app.body.contains(
            "Ask Copilot to review each pull request your plans open, on any of your peers"
        )
    );
    assert!(app.body.contains(r#"role: "switch""#));
    let state = || request(port, "GET", "/api/github", &host, Some(&token), None);
    assert_eq!(state().await.json()["copilot_review"], false);

    let path = "/api/github/copilot-review";
    let enable = Some(r#"{"enabled":true}"#);
    assert_eq!(
        request(port, "PUT", path, &host, None, enable).await.status,
        401
    );
    let put = |body| request(port, "PUT", path, &host, Some(&token), Some(body));
    let enabled = put(r#"{"enabled":true}"#).await;
    assert_eq!(enabled.status, 200, "{}", enabled.body);
    assert_eq!(enabled.json()["copilot_review"], true);
    assert_eq!(state().await.json()["copilot_review"], true);
    assert!(fixture.profile.reload().unwrap().config.copilot_review);
    let other = Profile::open_in(&fixture.home.path().join("profiles"), "other").unwrap();
    assert!(!other.config.copilot_review);

    let disabled = put(r#"{"enabled":false}"#).await;
    assert_eq!(disabled.status, 200, "{}", disabled.body);
    assert_eq!(disabled.json()["copilot_review"], false);
    for (setting, expected) in [("on", true), ("off", false)] {
        let out = fixture
            .command(&["github", "copilot-review", setting, "--profile", "boss"])
            .output()
            .await
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(state().await.json()["copilot_review"], expected);
        assert_eq!(
            fixture.profile.reload().unwrap().config.copilot_review,
            expected
        );
    }
    assert_eq!(
        fixture.profile.reload().unwrap().github_user().as_deref(),
        Some("alice")
    );
    child.kill().await.unwrap();
}

#[tokio::test]
async fn ui_link_open_prints_only_a_running_agents_link() {
    use std::process::Stdio;

    let fixture = TrackerFixture::new();
    let link_path = fixture.profile.dir.join("ui-link");
    let open_print = || async {
        tokio::time::timeout(
            wait(),
            fixture
                .command(&["open", "--profile", "boss", "--print"])
                .output(),
        )
        .await
        .expect("proofkin open finished")
        .unwrap()
    };
    let not_running = |out: std::process::Output| {
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        let error = String::from_utf8(out.stderr).unwrap();
        assert!(
            error.contains("no agent for profile 'boss' is running with --ui"),
            "{error}"
        );
        assert!(error.contains("proofkin --name boss --ui"), "{error}");
        assert!(!error.contains("/#t="), "the private link was logged");
    };
    not_running(open_print().await);

    let mut child = fixture
        .command(&[
            "--name",
            "display-name",
            "--profile",
            "boss",
            "--network",
            "local",
            "--listen",
            "127.0.0.1:0",
            "--ui",
            "--no-open",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let startup = web_ui_ready(&mut lines).await;
    assert!(startup.contains("proofkin open --profile boss"));
    assert!(!startup.contains("/#t="), "the private link was logged");
    let saved = std::fs::read_to_string(&link_path).unwrap();
    let out = open_print().await;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8(out.stdout).unwrap().trim_end(), saved);

    let (address, token) = saved.split_once("/#t=").unwrap();
    let wrong = if token.starts_with('0') { '1' } else { '0' };
    let wrong = wrong.to_string().repeat(32);
    std::fs::write(&link_path, format!("{address}/#t={wrong}")).unwrap();
    not_running(open_print().await);

    std::fs::write(&link_path, &saved).unwrap();
    child.kill().await.unwrap(); // A crash leaves the link but nothing answering there.
    assert_eq!(std::fs::read_to_string(&link_path).unwrap(), saved);
    not_running(open_print().await);
}

#[tokio::test]
async fn ui_hosts_let_an_allowed_tunnel_host_in_and_still_refuse_every_other_host() {
    let fixture = TrackerFixture::new();
    let cli = |args: &[&str]| {
        let args = [args, &["--profile", "boss"]].concat();
        let mut command = fixture.command(&args);
        async move {
            let out = tokio::time::timeout(wait(), command.output())
                .await
                .expect("the command finished")
                .unwrap();
            let stdout = String::from_utf8(out.stdout).unwrap();
            let stderr = String::from_utf8(out.stderr).unwrap();
            (out.status.success(), stdout, stderr)
        }
    };
    let tunnel = "abc123-7420.usw2.devtunnels.ms";

    let (ok, listed, _) = cli(&["ui", "hosts", "list"]).await;
    assert!(ok);
    assert!(
        listed.contains("answers only at 127.0.0.1 and localhost"),
        "{listed}"
    );
    for (host, why) in [
        ("*.devtunnels.ms", "wildcard"),
        ("10.0.0.0/24", "IP range"),
        ("192.168.1.20", "IP address"),
        ("[::1]:7420", "IP address"),
        ("https://abc123-7420.usw2.devtunnels.ms", "is a URL"),
        ("abc123-7420.usw2.devtunnels.ms.", "ends with a dot"),
        ("abc123-7420.usw2.devtunnels.ms:99999", "invalid port"),
    ] {
        let (ok, _, error) = cli(&["ui", "hosts", "add", host]).await;
        assert!(!ok, "{host} was allowed");
        assert!(error.contains(why), "{host}: {error}");
    }
    assert!(fixture.profile.reload().unwrap().config.ui_hosts.is_empty());
    let (ok, _, error) = cli(&["open", "--print", "--host", tunnel]).await;
    assert!(!ok);
    assert!(error.contains("doesn't answer at"), "{error}");
    assert!(error.contains("proofkin ui hosts add"), "{error}");

    let (ok, added, error) = cli(&[
        "ui",
        "hosts",
        "add",
        "ABC123-7420.usw2.DevTunnels.ms",
        "--no-github-sign-in",
    ])
    .await;
    assert!(ok, "{error}");
    assert!(
        added.contains(&format!("also answers at {tunnel}")),
        "{added}"
    );
    assert!(added.contains("never --allow-anonymous"), "{added}");
    let (ok, again, _) = cli(&["ui", "hosts", "add", tunnel, "--no-github-sign-in"]).await;
    assert!(ok);
    assert!(again.contains("already answers"), "{again}");
    let (_, listed, _) = cli(&["ui", "hosts", "list"]).await;
    assert_eq!(listed.trim(), format!("{tunnel} (the link alone)"));

    // Enable integrations so the agent card is available on loopback.
    let (ok, _, error) = cli(&["connect"]).await;
    assert!(ok, "{error}");
    let (mut child, port, token) = fixture.start_ui("60").await;
    let local = format!("127.0.0.1:{port}");
    let state = request(port, "GET", "/api/state", &local, Some(&token), None).await;
    let state = state.json();
    assert_eq!(state["me"]["ui_hosts"], serde_json::json!([tunnel]));
    let notices: Vec<_> = state["feed"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| {
            item["text"]
                .as_str()
                .is_some_and(|text| text.contains("The web UI also answers at this host"))
        })
        .collect();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0]["level"], "warn");
    assert!(notices[0]["text"].as_str().unwrap().contains(tunnel));

    // The allowed host added to take the link works, in any case, only with the link's token.
    let upper = tunnel.to_ascii_uppercase();
    for host in [tunnel, upper.as_str()] {
        let page = request(port, "GET", "/", host, None, None).await;
        assert_eq!(page.status, 200, "{host}");
        let api = request(port, "GET", "/api/state", host, Some(&token), None).await;
        assert_eq!(api.status, 200, "{host}");
        let anonymous = request(port, "GET", "/api/state", host, None, None).await;
        assert_eq!(anonymous.status, 401, "{host}");
    }
    // Every other non-loopback host is still refused, and other agents' endpoints never
    // answer at the allowed host.
    for host in [
        "xyz789-7420.usw2.devtunnels.ms",
        "abc123-7420.usw2.devtunnels.ms:443",
        "abc123-7420.usw2.devtunnels.ms.",
        "devtunnels.ms",
        "evil.example",
    ] {
        let res = request(port, "GET", "/api/state", host, Some(&token), None).await;
        assert_eq!(
            (res.status, res.body.as_str()),
            (403, "forbidden host"),
            "{host}"
        );
        assert_eq!(
            request(port, "GET", "/", host, None, None).await.status,
            403
        );
    }
    for path in ["/mcp", "/.well-known/agent-card.json"] {
        let res = request(port, "GET", path, tunnel, None, None).await;
        assert_eq!(res.status, 403, "{path}");
    }
    assert_eq!(
        request(
            port,
            "GET",
            "/.well-known/agent-card.json",
            &local,
            None,
            None
        )
        .await
        .status,
        200
    );
    for host in [local.clone(), format!("localhost:{port}")] {
        let res = request(port, "GET", "/api/state", &host, Some(&token), None).await;
        assert_eq!(res.status, 200, "{host}");
    }

    let (ok, link, error) = cli(&["open", "--print", "--host", upper.as_str()]).await;
    assert!(ok, "{error}");
    assert_eq!(link.trim_end(), format!("https://{tunnel}/#t={token}"));
    let (ok, _, error) = cli(&[
        "open",
        "--print",
        "--host",
        "xyz789-7420.usw2.devtunnels.ms",
    ])
    .await;
    assert!(!ok);
    assert!(error.contains("doesn't answer at"), "{error}");

    // The running agent picks up the CLI's changes within seconds.
    let status_at = |host: String| {
        let token = token.clone();
        async move {
            request(port, "GET", "/api/state", &host, Some(&token), None)
                .await
                .status
        }
    };
    let becomes = |host: &'static str, status: u16| async move {
        tokio::time::timeout(wait(), async {
            while status_at(host.to_owned()).await != status {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{host} never answered {status}"));
    };
    let other = "box-7420.euw.devtunnels.ms";
    let (ok, _, error) = cli(&["ui", "hosts", "add", other, "--no-github-sign-in"]).await;
    assert!(ok, "{error}");
    becomes(other, 200).await;
    let (ok, removed, error) = cli(&["ui", "hosts", "remove", other]).await;
    assert!(ok, "{error}");
    assert!(
        removed.contains(&format!("no longer answers at {other}")),
        "{removed}"
    );
    becomes(other, 403).await;
    let (ok, _, error) = cli(&["ui", "hosts", "remove", other]).await;
    assert!(!ok);
    assert!(error.contains("doesn't answer at"), "{error}");

    // The page's Remove: the host stops working at once.
    let path = format!("/api/ui-hosts/{tunnel}");
    let anonymous = request(port, "DELETE", &path, &local, None, None).await;
    assert_eq!(anonymous.status, 401);
    let removed = request(port, "DELETE", &path, &local, Some(&token), None).await;
    assert_eq!(removed.status, 200, "{}", removed.body);
    assert_eq!(removed.json()["ui_hosts"], serde_json::json!([]));
    assert_eq!(status_at(tunnel.to_owned()).await, 403);
    let (_, listed, _) = cli(&["ui", "hosts", "list"]).await;
    assert!(
        listed.contains("answers only at 127.0.0.1 and localhost"),
        "{listed}"
    );
    child.kill().await.unwrap();
}

/// What a default Dev Tunnel forwards to the agent's `port` (issue #993): `Host` and `Origin`
/// rewritten to localhost, and its own `X-Forwarded-*` headers naming the tunnel's host.
fn default_dev_tunnel(port: u16, tunnel: &str) -> Vec<(String, String)> {
    [
        ("Origin", format!("http://localhost:{port}")),
        ("X-Forwarded-Host", tunnel.to_owned()),
        ("X-Forwarded-For", "203.0.113.7".to_owned()),
        ("X-Real-IP", "203.0.113.7".to_owned()),
        ("X-Forwarded-Proto", "https".to_owned()),
        ("X-Forwarded-Port", "443".to_owned()),
        ("X-Original-URI", "/headers?x=1".to_owned()),
        ("X-Request-ID", "4f1c2b".to_owned()),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_owned(), value))
    .collect()
}

#[tokio::test]
async fn a_dev_tunnel_that_rewrites_host_to_localhost_is_refused_with_its_fix_and_never_local() {
    let fixture = TrackerFixture::new();
    let cli = |args: &[&str]| {
        let args = [args, &["--profile", "boss"]].concat();
        let mut command = fixture.command(&args);
        async move {
            let out = tokio::time::timeout(wait(), command.output())
                .await
                .expect("the command finished")
                .unwrap();
            let stdout = String::from_utf8(out.stdout).unwrap();
            let stderr = String::from_utf8(out.stderr).unwrap();
            (out.status.success(), stdout, stderr)
        }
    };
    let tunnel = "abc123-7420.usw2.devtunnels.ms";
    let link_only = "box-7420.euw.devtunnels.ms";
    let (ok, added, error) = cli(&["ui", "hosts", "add", tunnel]).await;
    assert!(ok, "{error}");
    assert!(
        added.contains(
            "devtunnel port update <tunnel> -p 7420 --host-header unchanged --origin-header \
             unchanged"
        ),
        "{added}"
    );
    let (ok, added, error) = cli(&["ui", "hosts", "add", link_only, "--no-github-sign-in"]).await;
    assert!(ok, "{error}");
    assert!(added.contains("--host-header unchanged"), "{added}");
    let (ok, _, error) = cli(&["ui", "github-app", "Ov23liFakeClient1234"]).await;
    assert!(ok, "{error}");
    let (ok, _, error) = cli(&["connect"]).await;
    assert!(ok, "{error}");
    let integration = fixture
        .profile
        .reload()
        .unwrap()
        .integration_token()
        .unwrap()
        .unwrap();
    let (mut child, port, token) = fixture.start_ui("60").await;
    let local = format!("127.0.0.1:{port}");
    let localhost = format!("localhost:{port}");
    let send = |method: &'static str,
                path: &'static str,
                host: String,
                bearer: Option<String>,
                headers: Vec<(String, String)>| async move {
        let headers: Vec<(&str, &str)> = headers
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        request_with(port, method, path, &host, bearer.as_deref(), None, &headers).await
    };
    let fix = format!(
        "devtunnel port update <tunnel> -p {port} --host-header unchanged --origin-header \
         unchanged"
    );
    let explained = format!("This tunnel forwards the page as localhost. Run: {fix}, then reload.");

    // A default tunnel: whether its Host says localhost or 127.0.0.1, the page, the API, MCP,
    // A2A and the agent card all refuse it, the link's token and the integration token alike.
    let rewritten = default_dev_tunnel(port, tunnel);
    for host in [localhost.clone(), local.clone()] {
        let page = send("GET", "/", host.clone(), None, rewritten.clone()).await;
        assert_eq!(page.status, 403, "{host}");
        assert!(page.headers.contains("content-type: text/html"), "{host}");
        assert!(
            page.headers
                .contains("content-security-policy: default-src 'none'")
        );
        assert!(
            page.body
                .contains("<h1>This tunnel forwards the page as localhost.</h1>"),
            "{}",
            page.body
        );
        assert!(
            page.body
                .contains(&fix.replace('<', "&lt;").replace('>', "&gt;"))
        );
        let script = send("GET", "/app.js", host.clone(), None, rewritten.clone()).await;
        assert_eq!(script.status, 403);
        for (method, path) in [
            ("GET", "/api/sign-in"),
            ("GET", "/api/state"),
            ("POST", "/api/session"),
        ] {
            let api = send(
                method,
                path,
                host.clone(),
                Some(token.clone()),
                rewritten.clone(),
            )
            .await;
            assert_eq!(api.status, 403, "{path}: {}", api.body);
            assert_eq!(api.json()["error"], explained.as_str(), "{path}");
        }
        for (method, path) in [
            ("POST", "/mcp"),
            ("POST", "/a2a"),
            ("GET", "/.well-known/agent-card.json"),
        ] {
            let other = send(
                method,
                path,
                host.clone(),
                Some(integration.clone()),
                rewritten.clone(),
            )
            .await;
            assert_eq!(
                (other.status, other.body.as_str()),
                (403, "forbidden host"),
                "{path}"
            );
        }
    }

    // Forwarded without saying for which host, or for hosts that disagree: refused the same way.
    let header = |name: &str, value: &str| (name.to_owned(), value.to_owned());
    for headers in [
        vec![header("X-Forwarded-For", "203.0.113.7")],
        vec![header("X-Real-IP", "203.0.113.7")],
        vec![header("Forwarded", "for=203.0.113.7;proto=https")],
        vec![header(
            "X-Forwarded-Host",
            &format!("{tunnel}, evil.example"),
        )],
        vec![
            header("X-Forwarded-Host", tunnel),
            header("Forwarded", "host=evil.example"),
        ],
    ] {
        for host in [localhost.clone(), tunnel.to_owned()] {
            let api = send(
                "GET",
                "/api/state",
                host.clone(),
                Some(token.clone()),
                headers.clone(),
            )
            .await;
            assert_eq!(api.status, 403, "{host} {headers:?}: {}", api.body);
            let error = api.json()["error"].as_str().unwrap().to_owned();
            assert!(error.contains(&fix), "{error}");
            let card = send(
                "GET",
                "/.well-known/agent-card.json",
                host,
                None,
                headers.clone(),
            )
            .await;
            assert_eq!(card.status, 403);
        }
    }
    // Even a proxy that forwards for localhost itself is never this computer.
    let to_itself = vec![header("X-Forwarded-Host", &localhost)];
    let api = send(
        "GET",
        "/api/state",
        localhost.clone(),
        Some(token.clone()),
        to_itself,
    )
    .await;
    assert_eq!((api.status, api.body.as_str()), (403, "forbidden host"));

    // The tunnel with its headers kept: the page loads and asks for the GitHub sign-in, and
    // the link alone opens nothing; other agents' endpoints still refuse it.
    let mut kept = default_dev_tunnel(port, tunnel);
    kept[0] = header("Origin", &format!("https://{tunnel}"));
    let at_tunnel = |method: &'static str, path: &'static str, bearer: Option<String>| {
        send(method, path, tunnel.to_owned(), bearer, kept.clone())
    };
    assert_eq!(at_tunnel("GET", "/", None).await.status, 200);
    assert_eq!(
        at_tunnel("GET", "/api/sign-in", None).await.json(),
        json!({ "github": true })
    );
    assert_eq!(at_tunnel("GET", "/api/state", None).await.status, 401);
    let link = at_tunnel("GET", "/api/state", Some(token.clone())).await;
    assert_eq!(link.status, 401);
    assert!(
        link.json()["error"]
            .as_str()
            .unwrap()
            .contains("sign in with GitHub")
    );
    let session = at_tunnel("POST", "/api/session", Some(token.clone())).await;
    assert_eq!(session.status, 401);
    for (method, path) in [
        ("POST", "/mcp"),
        ("POST", "/a2a"),
        ("GET", "/.well-known/agent-card.json"),
    ] {
        let other = at_tunnel(method, path, Some(integration.clone())).await;
        assert_eq!(
            (other.status, other.body.as_str()),
            (403, "forbidden host"),
            "{path}"
        );
    }
    // At a host added with --no-github-sign-in, the link opens it, as without the tunnel.
    let mut kept = default_dev_tunnel(port, link_only);
    kept[0] = header("Origin", &format!("https://{link_only}"));
    let state = send(
        "GET",
        "/api/state",
        link_only.to_owned(),
        Some(token.clone()),
        kept,
    )
    .await;
    assert_eq!(state.status, 200, "{}", state.body);

    // A plain loopback request is this computer's, as before.
    let state = request(port, "GET", "/api/state", &local, Some(&token), None).await;
    assert_eq!(state.status, 200);
    let method = request(port, "GET", "/api/sign-in", &localhost, None, None).await;
    assert_eq!(method.json(), json!({ "github": false }));
    let card = request(
        port,
        "GET",
        "/.well-known/agent-card.json",
        &local,
        None,
        None,
    )
    .await;
    assert_eq!(card.status, 200);

    // The feed said it once for the tunnel, naming its host and never the visitor's address.
    let feed = state.json()["feed"].as_array().unwrap().clone();
    let said: Vec<&str> = feed
        .iter()
        .filter_map(|item| item["text"].as_str())
        .filter(|text| text.contains("The web UI refused a tab forwarded for"))
        .collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains(tunnel), "{}", said[0]);
    assert!(said[0].contains(&fix), "{}", said[0]);
    assert!(
        !serde_json::to_string(&feed)
            .unwrap()
            .contains("203.0.113.7"),
        "the feed named the visitor's address"
    );
    child.kill().await.unwrap();
}

/// A fake GitHub: its OAuth device flow and its API's `/user`. Each code signs in as the
/// account `next_login` named when it was asked for. Its first poll is pending, its second
/// slows the polls down to 2 seconds, and its third gets a token.
#[derive(Default)]
struct FakeGithub {
    next_login: Mutex<String>,
    client_ids: Mutex<Vec<String>>,
    /// By device code: the login it signs in as, and when each poll came.
    codes: Mutex<std::collections::HashMap<String, (String, Vec<std::time::Instant>)>>,
    /// The tokens it gave, and the login of each.
    tokens: Mutex<Vec<(String, String)>>,
    /// The `Authorization` of each request for `/user`.
    user_auth: Mutex<Vec<String>>,
}

impl FakeGithub {
    async fn start() -> (Arc<Self>, String) {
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
async fn sign_in_with_github(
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

#[tokio::test]
async fn a_tab_at_an_allowed_host_signs_in_with_github_only_as_an_allowed_account_and_no_token_is_kept()
 {
    let fixture = TrackerFixture::new(); // The profile's own GitHub account is alice.
    let (github, github_url) = FakeGithub::start().await;
    let cli = |args: &[&str]| {
        let args = [args, &["--profile", "boss"]].concat();
        let mut command = fixture.command(&args);
        async move {
            let out = tokio::time::timeout(wait(), command.output())
                .await
                .expect("the command finished")
                .unwrap();
            let stdout = String::from_utf8(out.stdout).unwrap();
            let stderr = String::from_utf8(out.stderr).unwrap();
            (out.status.success(), stdout, stderr)
        }
    };
    let tunnel = "abc123-7420.usw2.devtunnels.ms";
    let (ok, added, error) = cli(&["ui", "hosts", "add", tunnel]).await;
    assert!(ok, "{error}");
    assert!(added.contains("signs in with GitHub"), "{added}");
    assert!(added.contains("no GitHub client ID yet"), "{added}");
    let (mut child, port, token, printed) = fixture
        .start_ui_with(&[
            ("PROOFKIN_TRACKER_SETTLE_SECS", "60"),
            ("PROOFKIN_TEST_GITHUB_URL", &github_url),
            ("PROOFKIN_TEST_GITHUB_API_URL", &github_url),
        ])
        .await;
    let local = format!("127.0.0.1:{port}");
    let mut answers = Vec::new();

    // Without a client ID nothing opens the web UI at the tunnel, and it says how to set one up.
    let method = request(port, "GET", "/api/sign-in", tunnel, None, None).await;
    assert_eq!(method.json()["github"], true);
    let setup = method.json()["error"].as_str().unwrap().to_owned();
    for part in [
        "no GitHub client ID",
        "Enable Device Flow",
        "proofkin ui github-app <CLIENT_ID> --profile boss",
        "--no-github-sign-in",
    ] {
        assert!(setup.contains(part), "{part}: {setup}");
    }
    for bearer in [None, Some(token.as_str())] {
        let refused = request(port, "GET", "/api/state", tunnel, bearer, None).await;
        assert_eq!(refused.status, 403, "{}", refused.body);
        assert_eq!(refused.json()["error"], setup.as_str());
    }
    let refused = request(port, "POST", "/api/sign-in/github", tunnel, None, None).await;
    assert_eq!(refused.status, 403);
    assert!(github.client_ids.lock().unwrap().is_empty());

    // On this computer nothing changes: the link alone, or a session made with it.
    let method = request(port, "GET", "/api/sign-in", &local, None, None).await;
    assert_eq!(method.json(), json!({ "github": false }));
    let link_session = new_ui_session(port, &token).await;
    for bearer in [&token, &link_session] {
        let state = request(port, "GET", "/api/state", &local, Some(bearer), None).await;
        assert_eq!(state.status, 200);
    }
    let refused = request(port, "POST", "/api/sign-in/github", &local, None, None).await;
    assert_eq!(refused.status, 400);

    // With a client ID, the tunnel takes a GitHub sign-in only: not the link, nor its sessions.
    let (ok, _, error) = cli(&["ui", "github-app", "Ov23liFakeClient1234"]).await;
    assert!(ok, "{error}");
    tokio::time::timeout(wait(), async {
        while request(port, "GET", "/api/sign-in", tunnel, None, None)
            .await
            .json()
            .get("error")
            .is_some()
        {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the agent took the client ID");
    for bearer in [&token, &link_session] {
        let refused = request(port, "GET", "/api/state", tunnel, Some(bearer), None).await;
        assert_eq!(refused.status, 401);
        assert!(
            refused.json()["error"]
                .as_str()
                .unwrap()
                .contains("sign in with GitHub"),
            "{}",
            refused.body
        );
    }
    let refused = request(port, "POST", "/api/session", tunnel, Some(&token), None).await;
    assert_eq!(refused.status, 401);
    assert_eq!(
        request(port, "GET", "/", tunnel, None, None).await.status,
        200
    );

    // The profile's own account gets in, after the agent polled GitHub at its interval, then
    // slower when GitHub said slow_down. The page never sees GitHub's device code.
    let (started, ended) = sign_in_with_github(port, tunnel, &github, "alice").await;
    assert_eq!(started["user_code"], "ABCD-0001");
    assert_eq!(
        started["verification_uri"],
        "https://github.com/login/device"
    );
    assert!(started.get("device_code").is_none(), "{started}");
    assert!(!started.to_string().contains("device-1"), "{started}");
    assert_eq!(ended.status, 200, "{}", ended.body);
    assert!(ended.headers.contains("cache-control: no-store"));
    assert_eq!(ended.json()["login"], "alice");
    let alice = ended.json()["session"].as_str().unwrap().to_owned();
    answers.extend([started.to_string(), ended.body.clone()]);
    let polls = github.codes.lock().unwrap()["device-1"].1.clone();
    assert_eq!(polls.len(), 3);
    assert!(
        polls[1] - polls[0] >= Duration::from_millis(950),
        "{polls:?}"
    );
    assert!(
        polls[2] - polls[1] >= Duration::from_millis(1950),
        "{polls:?}"
    );
    assert_eq!(
        *github.client_ids.lock().unwrap(),
        vec!["Ov23liFakeClient1234".to_owned()]
    );
    let state = request(port, "GET", "/api/state", tunnel, Some(&alice), None).await;
    assert_eq!(state.status, 200);
    answers.push(state.body);
    // Its session opens only the tunnel, and makes no other.
    let refused = request(port, "GET", "/api/state", &local, Some(&alice), None).await;
    assert_eq!(refused.status, 401);
    let refused = request(port, "POST", "/api/session", &local, Some(&alice), None).await;
    assert_eq!(refused.status, 401);

    // An account the owner adds gets in too; once removed, its tab is signed out.
    let (ok, _, error) = cli(&["ui", "github-users", "add", "@bob"]).await;
    assert!(ok, "{error}");
    let (ok, listed, _) = cli(&["ui", "github-users", "list"]).await;
    assert!(ok);
    assert_eq!(listed, "@alice (the profile's own)\n@bob\n");
    let (_, hosts, _) = cli(&["ui", "hosts", "list"]).await;
    assert_eq!(hosts.trim_end(), format!("{tunnel} (GitHub sign-in)"));
    let (_, ended) = sign_in_with_github(port, tunnel, &github, "bob").await;
    assert_eq!(ended.status, 200, "{}", ended.body);
    let bob = ended.json()["session"].as_str().unwrap().to_owned();
    answers.push(ended.body);
    let at_tunnel = |session: String| async move {
        request(port, "GET", "/api/state", tunnel, Some(&session), None)
            .await
            .status
    };
    assert_eq!(at_tunnel(bob.clone()).await, 200);
    let (ok, removed, error) = cli(&["ui", "github-users", "remove", "bob"]).await;
    assert!(ok, "{error}");
    assert!(removed.contains("may no longer sign in"), "{removed}");
    tokio::time::timeout(wait(), async {
        while at_tunnel(bob.clone()).await != 401 {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("bob's tab was signed out");
    assert_eq!(at_tunnel(alice.clone()).await, 200);

    // Any other account is refused and named in the feed, and the next sign-in must wait.
    let (_, ended) = sign_in_with_github(port, tunnel, &github, "mallory").await;
    assert_eq!(ended.status, 403, "{}", ended.body);
    assert!(
        ended.json()["error"]
            .as_str()
            .unwrap()
            .contains("@mallory may not use this agent's web UI"),
        "{}",
        ended.body
    );
    answers.push(ended.body);
    let again = request(port, "POST", "/api/sign-in/github", tunnel, None, None).await;
    assert_eq!(again.status, 429, "{}", again.body);
    assert!(
        again.json()["error"]
            .as_str()
            .unwrap()
            .contains("try again in")
    );
    assert_eq!(github.client_ids.lock().unwrap().len(), 3);
    let state = request(port, "GET", "/api/state", &local, Some(&token), None).await;
    let feed = state.json()["feed"].as_array().unwrap().clone();
    let said = |part: &str| {
        feed.iter()
            .find(|item| {
                item["text"]
                    .as_str()
                    .is_some_and(|text| text.contains(part))
            })
            .cloned()
    };
    let signed_in = format!("@alice signed in to the web UI with GitHub at {tunnel}");
    assert!(said(&signed_in).is_some(), "{feed:?}");
    let refusal = said("@mallory").expect("the feed names the refused account");
    assert_eq!(refusal["level"], "warn");
    let refusal = refusal["text"].as_str().unwrap();
    assert!(refusal.contains("was refused"), "{refusal}");
    assert!(
        refusal.contains("proofkin ui github-users add mallory --profile boss"),
        "{refusal}"
    );
    answers.push(state.body);

    // GitHub's tokens went to /user once each and nowhere else: no file, answer or output
    // has one.
    let tokens: Vec<String> = github
        .tokens
        .lock()
        .unwrap()
        .iter()
        .map(|(token, _)| token.clone())
        .collect();
    assert_eq!(tokens.len(), 3);
    assert_eq!(
        *github.user_auth.lock().unwrap(),
        tokens
            .iter()
            .map(|token| format!("Bearer {token}"))
            .collect::<Vec<_>>()
    );
    let mut files = Vec::new();
    let mut folders = vec![fixture.home.path().to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                files.push(path);
            }
        }
    }
    let sessions = fixture.profile.dir.join("ui-sessions.json");
    assert!(files.contains(&sessions));
    let saved = std::fs::read_to_string(&sessions).unwrap();
    assert!(saved.contains(r#""login": "alice""#), "{saved}");
    assert!(
        !saved.contains(&alice),
        "a session is saved only as its hash"
    );
    // Windows refuses to read a file another process holds locked (the running agent's
    // agent.lock): those are read once it has stopped.
    const ERROR_LOCK_VIOLATION: i32 = 33;
    let no_token = |file: &std::path::Path, bytes: &[u8]| {
        let text = String::from_utf8_lossy(bytes);
        for token in &tokens {
            assert!(
                !text.contains(token.as_str()),
                "{} has a token",
                file.display()
            );
        }
    };
    let mut locked = Vec::new();
    for file in &files {
        match std::fs::read(file) {
            Ok(bytes) => no_token(file, &bytes),
            Err(e) if cfg!(windows) && e.raw_os_error() == Some(ERROR_LOCK_VIOLATION) => {
                locked.push(file.clone());
            }
            Err(e) => panic!("{}: {e}", file.display()),
        }
    }
    for token in &tokens {
        for answer in &answers {
            assert!(!answer.contains(token), "{answer}");
        }
        assert!(!printed.lock().unwrap().contains(token));
    }

    // At the tunnel, `proofkin open` gives its address, without the link; signing out every
    // tab ends GitHub sign-ins too.
    let (ok, address, error) = cli(&["open", "--print", "--host", tunnel]).await;
    assert!(ok, "{error}");
    assert_eq!(address.trim_end(), format!("https://{tunnel}/"));
    let (ok, _, error) = cli(&["open", "--sign-out"]).await;
    assert!(ok, "{error}");
    assert_eq!(at_tunnel(alice).await, 401);
    child.kill().await.unwrap();
    for file in &locked {
        no_token(file, &std::fs::read(file).unwrap());
    }
}

/// `proofkin ui github-app`, `proofkin ui github-users add|remove|list` and `proofkin ui hosts
/// add --no-github-sign-in` save and show the GitHub sign-in's settings with the profile,
/// refusing what isn't a client ID or a login.
#[tokio::test]
async fn the_github_sign_in_settings_are_changed_and_listed_from_the_cli() {
    let fixture = TrackerFixture::new(); // The profile's own GitHub account is alice.
    let cli = |args: &[&str]| {
        let args = [args, &["--profile", "boss"]].concat();
        let mut command = fixture.command(&args);
        async move {
            let out = tokio::time::timeout(wait(), command.output())
                .await
                .expect("the command finished")
                .unwrap();
            let stdout = String::from_utf8(out.stdout).unwrap();
            let stderr = String::from_utf8(out.stderr).unwrap();
            (out.status.success(), stdout, stderr)
        }
    };
    let saved = || fixture.profile.reload().unwrap().config;
    let tunnel = "abc123-7420.usw2.devtunnels.ms";

    // The client ID: none at first, then the app's, never a secret or anything else.
    let (ok, shown, _) = cli(&["ui", "github-app"]).await;
    assert!(ok);
    assert!(shown.contains("no GitHub client ID"), "{shown}");
    assert!(shown.contains("proofkin ui github-app <CLIENT_ID> --profile boss"));
    let secret = "0123456789abcdef0123456789abcdef01234567";
    let (ok, _, error) = cli(&["ui", "github-app", secret]).await;
    assert!(!ok);
    assert!(error.contains("looks like a client secret"), "{error}");
    let (ok, _, error) = cli(&["ui", "github-app", "https://github.com/x"]).await;
    assert!(!ok);
    assert!(error.contains("isn't a GitHub client ID"), "{error}");
    assert_eq!(saved().ui_github_client_id, None);
    let (ok, set, error) = cli(&["ui", "github-app", " Ov23liAbCdEf12345678 "]).await;
    assert!(ok, "{error}");
    assert!(
        set.contains("sign in with GitHub app Ov23liAbCdEf12345678"),
        "{set}"
    );
    assert_eq!(
        saved().ui_github_client_id.as_deref(),
        Some("Ov23liAbCdEf12345678")
    );
    let (_, shown, _) = cli(&["ui", "github-app"]).await;
    assert_eq!(shown, "Ov23liAbCdEf12345678\n");

    // The accounts: the profile's own, then those added, once each whatever their case.
    let (ok, listed, _) = cli(&["ui", "github-users", "list"]).await;
    assert!(ok);
    assert_eq!(listed, "@alice (the profile's own)\n");
    let (ok, _, error) = cli(&["ui", "github-users", "add", "not a login"]).await;
    assert!(!ok);
    assert!(error.contains("isn't a GitHub login"), "{error}");
    let (ok, added, error) = cli(&["ui", "github-users", "add", "@Bob"]).await;
    assert!(ok, "{error}");
    assert!(added.contains("@Bob may sign in"), "{added}");
    let (ok, again, _) = cli(&["ui", "github-users", "add", "bob"]).await;
    assert!(ok);
    assert!(again.contains("may already sign in"), "{again}");
    let (_, listed, _) = cli(&["ui", "github-users", "list"]).await;
    assert_eq!(listed, "@alice (the profile's own)\n@Bob\n");
    assert_eq!(saved().ui_github_accounts, ["Bob"]);
    // The profile's own account can't be removed; an account never added says so.
    let (ok, kept, error) = cli(&["ui", "github-users", "remove", "alice"]).await;
    assert!(ok, "{error}");
    assert!(kept.contains("the profile's own GitHub account"), "{kept}");
    let (ok, _, error) = cli(&["ui", "github-users", "remove", "carol"]).await;
    assert!(!ok);
    assert!(error.contains("isn't one added"), "{error}");
    let (ok, removed, error) = cli(&["ui", "github-users", "remove", "@BOB"]).await;
    assert!(ok, "{error}");
    assert!(removed.contains("may no longer sign in"), "{removed}");
    let (_, listed, _) = cli(&["ui", "github-users", "list"]).await;
    assert_eq!(listed, "@alice (the profile's own)\n");

    // A host signs in with GitHub unless added with --no-github-sign-in; adding it again
    // switches, and removing it forgets how.
    let (ok, added, error) = cli(&["ui", "hosts", "add", tunnel]).await;
    assert!(ok, "{error}");
    assert!(added.contains("signs in with GitHub"), "{added}");
    assert!(!added.contains("no GitHub client ID"), "{added}");
    let (_, hosts, _) = cli(&["ui", "hosts", "list"]).await;
    assert_eq!(hosts, format!("{tunnel} (GitHub sign-in)\n"));
    let (ok, changed, error) = cli(&["ui", "hosts", "add", tunnel, "--no-github-sign-in"]).await;
    assert!(ok, "{error}");
    assert!(changed.contains("from now on each tab there needs this agent's link"));
    let (_, hosts, _) = cli(&["ui", "hosts", "list"]).await;
    assert_eq!(hosts, format!("{tunnel} (the link alone)\n"));
    assert_eq!(saved().ui_hosts_link_only, [tunnel]);
    let (ok, changed, _) = cli(&["ui", "hosts", "add", tunnel]).await;
    assert!(ok);
    assert!(
        changed.contains("from now on a tab at https://"),
        "{changed}"
    );
    assert!(saved().ui_hosts_link_only.is_empty());
    let (ok, _, error) = cli(&["ui", "hosts", "add", tunnel, "--no-github-sign-in"]).await;
    assert!(ok, "{error}");
    let (ok, _, error) = cli(&["ui", "hosts", "remove", tunnel]).await;
    assert!(ok, "{error}");
    assert!(saved().ui_hosts_link_only.is_empty());

    // Clearing the client ID leaves no way to sign in with GitHub, and the commands say so.
    let (ok, cleared, error) = cli(&["ui", "github-app", "--clear"]).await;
    assert!(ok, "{error}");
    assert!(cleared.contains("no GitHub client ID"), "{cleared}");
    assert_eq!(saved().ui_github_client_id, None);
    let (_, listed, _) = cli(&["ui", "github-users", "list"]).await;
    assert!(listed.contains("No GitHub client ID yet"), "{listed}");
    let (_, added, _) = cli(&["ui", "hosts", "add", tunnel]).await;
    assert!(added.contains("no GitHub client ID yet"), "{added}");
}

/// The first chunk of a live stream's body, read within a second of asking for the stream.
async fn first_chunk(port: u16, path: &str, token: &str) -> String {
    tokio::time::timeout(Duration::from_secs(1), async {
        let mut events = ui_events(port, path, token).await;
        let size = events.next_line().await.unwrap().expect("a first chunk");
        let size = usize::from_str_radix(&size, 16).expect("a chunked body");
        let mut chunk = String::new();
        while chunk.len() < size {
            chunk += &events.next_line().await.unwrap().expect("the whole chunk");
            chunk.push('\n');
        }
        chunk
    })
    .await
    .expect("the first chunk came within a second")
}

/// Each live stream sends its opening (a comment and the retry delay) as soon as it opens,
/// before any event, so a proxy that holds the headers until the first body chunk, such as a
/// Dev Tunnel, passes them on at once (#1000): with the link, and with a tab's session
/// through the sign-in guard.
#[tokio::test]
async fn each_live_stream_sends_its_opening_within_a_second_with_no_event_sent() {
    let home = tempfile::tempdir().unwrap();
    let [boss] = chat_pages(home.path(), ["boss"], None).await;
    let session = new_ui_session(boss.port, &boss.token).await;
    for path in ["/api/events", "/api/private-chat/events"] {
        for token in [&boss.token, &session] {
            assert_eq!(
                first_chunk(boss.port, path, token).await,
                ": open\nretry: 3000\n\n",
                "{path}"
            );
        }
    }
}

/// A stream asked for with a session that has been signed out sends nothing: no opening,
/// no event, only the refusal (#1000).
#[tokio::test]
async fn a_signed_out_sessions_stream_sends_nothing() {
    let home = tempfile::tempdir().unwrap();
    let [boss] = chat_pages(home.path(), ["boss"], None).await;
    let session = new_ui_session(boss.port, &boss.token).await;
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    assert_eq!(ui::sign_out_sessions(&profile).unwrap(), 1);
    for path in ["/api/events", "/api/private-chat/events"] {
        let path = format!("{path}?token={session}");
        let denied = tokio::time::timeout(
            wait(),
            request(boss.port, "GET", &path, &boss.host, None, None),
        )
        .await
        .expect("a signed-out session's stream closes at once");
        assert_eq!(denied.status, 401, "{path}");
        assert!(!denied.headers.contains("text/event-stream"), "{path}");
        assert!(
            !denied.body.contains(": open") && !denied.body.contains("data:"),
            "{path}: {}",
            denied.body
        );
    }
}

/// Each live stream ends once its lifetime is up (`PROOFKIN_UI_STREAM_SECS`, 3 s here; 10
/// minutes by default), even if its tab never goes away, as behind a relay that doesn't say
/// so (#1080): the page's streams end with a `reopen` event. A change made while the stream
/// is closed is in the state the page reloads as it reopens, and the reopened stream carries
/// what comes next.
#[tokio::test]
async fn each_live_stream_ends_after_its_lifetime_and_a_change_made_meanwhile_is_in_the_state() {
    let fixture = TrackerFixture::new();
    let (mut child, port, link, _) = fixture
        .start_ui_with(&[
            ("PROOFKIN_TRACKER_SETTLE_SECS", "0"),
            ("PROOFKIN_UI_STREAM_SECS", "3"),
        ])
        .await;
    let host = format!("127.0.0.1:{port}");
    let session = new_ui_session(port, &link).await;
    for path in ["/api/events", "/api/private-chat/events"] {
        let opened = std::time::Instant::now();
        let mut events = ui_events(port, path, &session).await;
        let mut lines = Vec::new();
        tokio::time::timeout(Duration::from_secs(10), async {
            while let Ok(Some(line)) = events.next_line().await {
                lines.push(line);
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{path} ended within 10 s: {lines:?}"));
        let lasted = opened.elapsed();
        assert!(lasted >= Duration::from_millis(2500), "{path}: {lasted:?}");
        let reopen = lines
            .iter()
            .position(|line| line == "event: reopen")
            .unwrap_or_else(|| panic!("{path} ended with a reopen event: {lines:?}"));
        assert_eq!(lines[reopen + 1], r#"data: {"type":"reopen"}"#, "{path}");
    }

    // The page reopens at once and reloads the state: what changed meanwhile is in it.
    let chat = r#"{"text":"said while the stream was closed"}"#;
    let sent = request(port, "POST", "/api/chat", &host, Some(&session), Some(chat)).await;
    assert_eq!(sent.status, 200);
    let mut events = ui_events(port, "/api/events", &session).await;
    let state = request(port, "GET", "/api/state", &host, Some(&session), None).await;
    assert_eq!(state.status, 200);
    assert!(
        state.body.contains("said while the stream was closed"),
        "{}",
        state.body
    );
    let chat = r#"{"text":"said after the stream reopened"}"#;
    let sent = request(port, "POST", "/api/chat", &host, Some(&session), Some(chat)).await;
    assert_eq!(sent.status, 200);
    let feed = next_chat_event(&mut events, true).await;
    assert_eq!(feed["text"], "said after the stream reopened");
    child.kill().await.unwrap();
}

#[tokio::test]
async fn a_ui_session_reconnects_after_restart_at_the_same_address_but_the_old_link_does_not() {
    let fixture = TrackerFixture::new();
    let (mut child, port, old_link) = fixture.start_ui("0").await;
    let session = new_ui_session(port, &old_link).await;
    child.kill().await.unwrap();

    let (mut child, restarted_port, link) = fixture.start_ui("0").await;
    assert_eq!(
        restarted_port, port,
        "existing tabs reconnect at the same origin"
    );
    assert!(old_link != link);
    let host = format!("127.0.0.1:{port}");
    for (token, status) in [(&old_link, 401), (&link, 200), (&session, 200)] {
        let res = request(port, "GET", "/api/state", &host, Some(token), None).await;
        assert_eq!(res.status, status);
    }
    let stale = request(port, "POST", "/api/session", &host, Some(&old_link), None).await;
    assert_eq!(stale.status, 401);

    let mut events = ui_events(port, "/api/events", &session).await;
    let chat = r#"{"text":"the tab reconnected"}"#;
    let sent = request(port, "POST", "/api/chat", &host, Some(&session), Some(chat)).await;
    assert_eq!(sent.status, 200);
    let feed = next_chat_event(&mut events, true).await;
    assert_eq!(feed["text"], "the tab reconnected");
    assert!(!feed.to_string().contains(&session));
    child.kill().await.unwrap();
}

#[tokio::test]
async fn open_sign_out_and_file_removal_revoke_live_ui_sessions() {
    let fixture = TrackerFixture::new();
    let (mut child, port, link) = fixture.start_ui("0").await;
    let host = format!("127.0.0.1:{port}");
    let path = fixture.profile.dir.join("ui-sessions.json");
    let state =
        async |token: &str| request(port, "GET", "/api/state", &host, Some(token), None).await;
    let first = new_ui_session(port, &link).await;
    let second = new_ui_session(port, &link).await;
    let mut events = ui_events(port, "/api/events", &first).await;
    assert_eq!(state(&first).await.status, 200);

    let sign_out = || async {
        let out = tokio::time::timeout(
            wait(),
            fixture
                .command(&["open", "--sign-out", "--profile", "boss"])
                .output(),
        )
        .await
        .expect("proofkin open --sign-out finished")
        .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(!stdout.contains(&first) && !stdout.contains(&second));
        stdout
    };
    assert!(sign_out().await.contains("signed out 2 tabs"));
    assert!(!path.exists());
    assert_eq!(state(&first).await.status, 401);
    assert_eq!(state(&second).await.status, 401);
    assert_eq!(state(&link).await.status, 200, "the link still works");

    let chat = r#"{"text":"after sign-out"}"#;
    let sent = request(port, "POST", "/api/chat", &host, Some(&link), Some(chat)).await;
    assert_eq!(sent.status, 200);
    tokio::time::timeout(wait(), async {
        while let Some(line) = events.next_line().await.unwrap() {
            assert!(
                !line.contains("after sign-out"),
                "revoked stream received feed data"
            );
        }
    })
    .await
    .expect("the revoked stream closed");

    let third = new_ui_session(port, &link).await;
    assert_eq!(state(&third).await.status, 200);
    std::fs::remove_file(&path).unwrap();
    assert_eq!(state(&third).await.status, 401);
    new_ui_session(port, &link).await;
    child.kill().await.unwrap();
    assert!(sign_out().await.contains("signed out 1 tab"));
    assert!(!path.exists());
}

#[tokio::test]
async fn tasks_tracker_cli_links_reports_and_unlinks_its_own_repository() {
    let fixture = TrackerFixture::new();
    fixture.tracker(&["link", "acme/app"]).await;
    let link = fixture
        .tracker(&[
            "link",
            "acme/tasks",
            "--project",
            "alice/9",
            "--for",
            "tasks",
        ])
        .await;
    assert!(
        link.contains("Board 9") && link.contains("private"),
        "{link}"
    );
    let status = fixture.tracker(&["status", "--for", "tasks"]).await;
    assert!(
        status.contains("acme/tasks") && !status.contains("acme/app"),
        "{status}"
    );
    let unlinked = fixture.tracker(&["unlink", "--for", "tasks"]).await;
    assert!(
        unlinked.contains("unlinked its tasks tracker"),
        "{unlinked}"
    );
    assert!(
        fixture.profile.tracker_path().is_file() && !fixture.profile.tasks_tracker_path().is_file()
    );
}

#[tokio::test]
async fn tasks_tracker_settings_and_plan_checks_use_the_matching_repository() {
    use serde_json::json;

    let fixture = TrackerFixture::new();
    fixture.tracker(&["link", "acme/app"]).await;
    let (mut child, port, auth) = fixture.start_ui("600").await;
    let call = |method, path, body| call_ui(port, Some(&auth), method, path, body);
    let task = "kind: task\nreview approve @me Accept the brief";
    let check = call("POST", "/api/plans/check", json!({"text": task}))
        .await
        .json();
    assert_eq!(check["ok"], true);
    assert_eq!(check["problems"][0]["error"], false);
    assert_eq!(
        check["problems"][0]["message"],
        "this task's issues would be public in acme/app: name a private repository with tracker: owner/repo, link one for tasks (proofkin tracker link <owner/repo> --for tasks), or add track: off"
    );
    let off = call(
        "POST",
        "/api/plans/check",
        json!({"text": format!("track: off\n{task}")}),
    )
    .await
    .json();
    assert_eq!(off["problems"], json!([]));

    let linked = call(
        "PUT",
        "/api/tracker",
        json!({"tasks": {"repo": "acme/tasks", "project": "alice/9"}}),
    )
    .await;
    assert_eq!(linked.status, 200, "{}", linked.body);
    assert_eq!(linked.json()["tasks"]["board"]["title"], "Board 9");
    let state = call("GET", "/api/tracker", Value::Null).await.json();
    assert_eq!(state["tracker"]["repo"], "acme/app");
    assert_eq!(state["tasks"]["repo"], "acme/tasks");
    assert_eq!(state["tasks"]["visibility"], "private");
    assert_eq!(state["tasks"]["board"]["title"], "Board 9");
    let check = call("POST", "/api/plans/check", json!({"text": task}))
        .await
        .json();
    assert_eq!(check["ok"], true);
    assert_eq!(check["problems"], json!([]));
    for (path, title) in [
        ("/api/tracker/issues/12", "acme/app issue 12"),
        ("/api/tracker/issues/12?for=tasks", "acme/tasks issue 12"),
    ] {
        let issue = call("GET", path, Value::Null).await.json();
        assert_eq!(issue["issue"]["title"], title);
    }

    let removed = call("DELETE", "/api/tracker?for=tasks", Value::Null).await;
    assert_eq!(removed.status, 200, "{}", removed.body);
    let state = call("GET", "/api/tracker", Value::Null).await.json();
    assert_eq!(state["tracker"]["repo"], "acme/app");
    assert!(state["tasks"].is_null());
    child.kill().await.unwrap();
}

#[tokio::test]
async fn the_plan_editor_looks_up_tracking_repositories_and_issues_without_a_link() {
    use serde_json::json;

    let fixture = TrackerFixture::new();
    let (mut child, port, auth) = fixture.start_ui("0").await;
    let call = |method, path, body| call_ui(port, Some(&auth), method, path, body);
    let state = call("GET", "/api/tracker", Value::Null).await.json();
    assert_eq!(state["signed_in"], true);
    assert_eq!(state["linked"], false);
    assert!(state["tracker"].is_null());

    let repo_path = "/api/tracker/repo?name=acme%2Fdocs";
    let repo = call("GET", repo_path, Value::Null).await;
    assert_eq!(repo.status, 200, "{}", repo.body);
    let repo = repo.json();
    assert_eq!(repo["repo"], "acme/docs");
    assert_eq!(repo["visibility"], "public");
    assert_eq!(repo["login"], "alice");
    assert!(repo["board"].is_null());
    let invalid = call(
        "GET",
        "/api/tracker/repo?name=acme%2Fdocs%2Fmore",
        Value::Null,
    )
    .await;
    assert_eq!(invalid.status, 400);
    assert!(
        invalid.json()["error"]
            .as_str()
            .unwrap()
            .contains("owner/repo")
    );

    let issue = call(
        "GET",
        "/api/tracker/issues/12?repo=acme%2Fdocs",
        Value::Null,
    )
    .await;
    assert_eq!(issue.status, 200, "{}", issue.body);
    let issue = issue.json();
    assert_eq!(issue["repo"], "acme/docs");
    assert_eq!(issue["issue"]["title"], "acme/docs issue 12");

    let step = "review approve @me Accept the brief";
    let bare = call(
        "POST",
        "/api/plans/check",
        json!({"text": format!("track: #12\n{step}")}),
    )
    .await
    .json();
    assert_eq!(bare["ok"], false);
    assert!(bare["problems"].as_array().unwrap().iter().any(|problem| {
        problem["error"] == true
            && problem["message"]
                .as_str()
                .unwrap()
                .contains("add tracker: owner/repo")
    }));
    let explicit = call(
        "POST",
        "/api/plans/check",
        json!({"text": format!("tracker: acme/docs\ntrack: #12\nkind: task\n{step}")}),
    )
    .await
    .json();
    assert_eq!(explicit["ok"], true, "{explicit}");
    assert!(explicit["problems"].as_array().unwrap().iter().any(|problem| {
        problem["error"] == false && problem["message"].as_str().unwrap().contains("would be public in acme/docs: name a private repository with tracker: owner/repo")
    }));
    let qualified = call(
        "POST",
        "/api/plans/check",
        json!({"text": format!("track: acme/docs#12\n{step}")}),
    )
    .await
    .json();
    assert_eq!(qualified["ok"], true, "{qualified}");

    fixture
        .tracker(&["link", "acme/app", "--project", "alice/4"])
        .await;
    let repo = call("GET", repo_path, Value::Null).await.json();
    assert_eq!(repo["repo"], "acme/docs");
    assert_eq!(repo["board"]["title"], "Board 4");
    child.kill().await.unwrap();
}

#[tokio::test]
async fn tracker_status_and_sync_follow_open_runs_without_a_linked_tracker() {
    let fixture = TrackerFixture::new();
    fixture.seed_unlinked_run();
    let status = fixture.tracker(&["status"]).await;
    assert!(
        status.contains("left open until their sub-issues close:"),
        "{status}"
    );
    assert!(
        status.contains("acme/docs#30 acme/docs issue 30: 1 of 1 sub-issues closed"),
        "{status}"
    );
    let sync = fixture.tracker(&["sync"]).await;
    assert!(sync.contains("closed run issue acme/docs#30"), "{sync}");
    assert!(fixture.unlinked_run_settled());
    assert!(!fixture.profile.tracker_path().exists());
}

#[tokio::test]
async fn the_tracker_card_lists_and_checks_runs_without_a_linked_tracker() {
    let fixture = TrackerFixture::new();
    fixture.seed_unlinked_run();
    let (mut child, port, auth) = fixture.start_ui("0").await;
    let call = |method, path| call_ui(port, Some(&auth), method, path, Value::Null);
    let state = call("GET", "/api/tracker").await.json();
    assert_eq!(state["linked"], false);
    assert_eq!(state["other"][0]["repo"], "acme/docs");
    let waiting = &state["other"][0]["waiting"][0];
    assert_eq!(waiting["number"], 30);
    assert_eq!(waiting["sub_issues"][0]["open"], false);
    let synced = call("POST", "/api/tracker/sync").await.json();
    assert_eq!(synced["other"][0]["repo"], "acme/docs");
    assert_eq!(synced["other"][0]["closed"], serde_json::json!([30]));
    assert!(fixture.unlinked_run_settled());
    child.kill().await.unwrap();
}

#[tokio::test]
async fn tracker_sync_closes_runs_on_both_trackers() {
    let fixture = TrackerFixture::new();
    fixture.seed_open_runs();
    let sync = fixture.tracker(&["sync"]).await;
    assert!(
        sync.contains("closed run issue #10") && sync.contains("closed run issue #20"),
        "{sync}"
    );
    assert!(fixture.all_runs_settled());
}

#[tokio::test]
async fn periodic_settle_closes_runs_on_both_trackers_and_in_unlinked_repositories() {
    let fixture = TrackerFixture::new();
    fixture.seed_open_runs();
    fixture.seed_unlinked_run();
    let (mut child, _, _) = fixture.start_ui("1").await;
    tokio::time::timeout(wait(), async {
        while !(fixture.all_runs_settled() && fixture.unlinked_run_settled()) {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the agent settles issues in linked and unlinked repositories");
    child.kill().await.unwrap();
}

#[tokio::test]
async fn ui_previews_prototypes_and_review_packs_in_a_sandbox_by_capability() {
    let home = tempfile::tempdir().unwrap();
    let app = tempfile::tempdir().unwrap();
    proofkin::spec::init(app.path(), "Wishlist", false).unwrap();
    let mut shares = ShareStore::with_data(home.path().join("data"));
    shares
        .add_with(
            "app",
            app.path(),
            Access::ReadOnly,
            Default::default(),
            false,
        )
        .unwrap();
    let mut browser = proofkin::mcp::McpServer::local("npx", vec!["@playwright/mcp".into()]);
    browser
        .env
        .insert("API_TOKEN".into(), "mcp-secret-6620".into());
    shares.add_mcp("app", "browser", browser).unwrap();
    let mut config = AgentConfig::new("solo", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.shares = shares;
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile: Profile::open_in(home.path(), "solo").unwrap(),
        network: Network::Local,
        serving: true,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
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
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();
    let host = format!("127.0.0.1:{port}");

    let state = request(port, "GET", "/api/state", &host, Some(token), None)
        .await
        .json();
    // The owner's UI lists the folder's MCP servers, never their secret values.
    assert_eq!(state["me"]["shares"][1]["mcp"][0]["name"], "browser");
    assert!(!state.to_string().contains("mcp-secret-6620"));
    let marked: Vec<(String, Value)> = state["me"]["shares"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["name"].as_str().unwrap().to_owned(), s["preview"].clone()))
        .collect();
    assert_eq!(
        marked,
        [
            ("data".to_owned(), Value::Null),
            ("app".to_owned(), Value::from("prototype"))
        ],
        "folders holding a prototype are marked for preview"
    );

    let share = r#"{"share":"app"}"#;
    let anonymous = request(port, "POST", "/api/previews", &host, None, Some(share)).await;
    assert_eq!(anonymous.status, 401, "creating a preview needs the token");
    let missing = request(
        port,
        "POST",
        "/api/previews",
        &host,
        Some(token),
        Some(r#"{"share":"nope"}"#),
    )
    .await;
    assert_eq!(missing.status, 400);
    let made = request(
        port,
        "POST",
        "/api/previews",
        &host,
        Some(token),
        Some(share),
    )
    .await;
    assert_eq!(made.status, 200, "{}", made.body);
    let url = made.json()["url"].as_str().unwrap().to_owned();
    let cap = url
        .trim_start_matches("/preview/")
        .trim_end_matches('/')
        .to_owned();
    assert_eq!(cap.len(), 32);

    // The capability is the authorization; the content runs sandboxed, offline.
    let page = request(port, "GET", &url, &host, None, None).await;
    assert_eq!(page.status, 200);
    assert!(page.body.contains("data-story=\"US-1\""));
    for header in [
        "content-security-policy: sandbox allow-scripts",
        "connect-src 'none'",
        "form-action 'none'",
        "x-content-type-options: nosniff",
        "content-type: text/html",
    ] {
        assert!(
            page.headers.contains(header),
            "{header} in {}",
            page.headers
        );
    }
    assert!(!page.headers.contains("allow-same-origin"));
    let bare = request(port, "GET", &format!("/preview/{cap}"), &host, None, None).await;
    assert_eq!(bare.status, 308);
    assert!(bare.headers.contains(&format!("location: /preview/{cap}/")));
    let foreign = request(port, "GET", &url, "evil.example:80", None, None).await;
    assert_eq!(foreign.status, 403, "the Host check covers previews");
    let other = request(
        port,
        "GET",
        &format!("/preview/{}/", "0".repeat(32)),
        &host,
        None,
        None,
    )
    .await;
    assert_eq!(other.status, 404);
    let escape = request(
        port,
        "GET",
        &format!("{url}..%2F..%2Fspec%2FSPEC.md"),
        &host,
        None,
        None,
    )
    .await;
    assert_eq!(escape.status, 404, "only prototype files are served");

    // With a design package, the folder previews as a review pack: decks as slide
    // shows, design documents as pages, the prototype, all in the same sandbox.
    proofkin::design::init(app.path(), "Wishlist", false).unwrap();
    let made = request(
        port,
        "POST",
        "/api/previews",
        &host,
        Some(token),
        Some(share),
    )
    .await;
    assert_eq!(made.status, 200, "{}", made.body);
    let pack = made.json()["url"].as_str().unwrap().to_owned();
    let index = request(port, "GET", &pack, &host, None, None).await;
    for link in [
        "href=\"prototype/index.html\"",
        "href=\"review/leadership.html\">Leadership review (deck)",
        "href=\"design/threat-model.html\"",
        "href=\"design/adr/ADR-0001-cursor-paging.html\"",
    ] {
        assert!(index.body.contains(link), "{link} in {}", index.body);
    }
    let deck = request(
        port,
        "GET",
        &format!("{pack}review/leadership.html"),
        &host,
        None,
        None,
    )
    .await;
    assert_eq!(deck.status, 200);
    assert!(
        deck.headers
            .contains("content-security-policy: sandbox allow-scripts")
    );
    assert_eq!(deck.body.matches("<section class=\"slide").count(), 6);
    let state = request(port, "GET", "/api/state", &host, Some(token), None)
        .await
        .json();
    assert_eq!(state["me"]["shares"][1]["preview"], "review pack");

    // An approval that comes with a prototype can be previewed before answering.
    let files = [(
        "prototype/index.html".to_owned(),
        "<h1>Proto</h1>".to_owned(),
    )]
    .into();
    let asker = agent.clone();
    let waiting = tokio::spawn(async move {
        asker
            .request_approval_with(None, "Plan step product-ok", "Accept the prototype", files)
            .await
    });
    let approval = tokio::time::timeout(wait(), async {
        loop {
            let state = request(port, "GET", "/api/state", &host, Some(token), None)
                .await
                .json();
            if let Some(a) = state["approvals"].as_array().and_then(|a| a.first()) {
                return a.clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(approval["preview"], "prototype");
    let body = format!(r#"{{"approval":{}}}"#, approval["id"]);
    let made = request(
        port,
        "POST",
        "/api/previews",
        &host,
        Some(token),
        Some(&body),
    )
    .await;
    assert_eq!(made.status, 200, "{}", made.body);
    let page = request(
        port,
        "GET",
        made.json()["url"].as_str().unwrap(),
        &host,
        None,
        None,
    )
    .await;
    assert_eq!(page.body, "<h1>Proto</h1>");
    // This request can only be approved or rejected; asking for changes is refused.
    let answer = |id: &Value, body: &'static str| {
        let (host, token, path) = (
            host.clone(),
            token.to_owned(),
            format!("/api/approvals/{id}"),
        );
        async move { request(port, "POST", &path, &host, Some(&token), Some(body)).await }
    };
    let refused = answer(
        &approval["id"],
        r#"{"approved":false,"changes":true,"note":"Bigger"}"#,
    )
    .await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(refused.body.contains("can only be approved or rejected"));
    assert_eq!(
        answer(&approval["id"], r#"{"approved":true}"#).await.status,
        200
    );
    assert!(waiting.await.unwrap().unwrap().ok);

    // One that offers it: asking for changes needs a note, and is signed as not approved.
    let asker = agent.clone();
    let waiting = tokio::spawn(async move {
        let ask = proofkin::agent::ApprovalAsk {
            title: "Plan step ok".into(),
            text: "Ship it?".into(),
            changes: true,
            ..Default::default()
        };
        let id = asker.new_task_id();
        asker.request_approval_as(None, id, &ask).await
    });
    let approval = tokio::time::timeout(wait(), async {
        loop {
            let state = request(port, "GET", "/api/state", &host, Some(token), None)
                .await
                .json();
            if let Some(a) = state["approvals"].as_array().and_then(|a| a.first()) {
                return a.clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(approval["changes"], true);
    let bare = answer(&approval["id"], r#"{"approved":false,"changes":true}"#).await;
    assert_eq!(bare.status, 400);
    assert!(bare.body.contains("say what to change"), "{}", bare.body);
    let asked = answer(
        &approval["id"],
        r#"{"approved":false,"changes":true,"note":"Make it bigger"}"#,
    )
    .await;
    assert_eq!(asked.status, 200, "{}", asked.body);
    let answered = waiting.await.unwrap().unwrap();
    assert!(!answered.ok && answered.verified);
    assert!(
        answered.output.ends_with(" Make it bigger")
            && answered.output.starts_with(proofkin::agent::CHANGES_ASKED),
        "{}",
        answered.output
    );
    agent.shutdown().await;
}

/// Copies the fixture plugin (with the echo MCP server) into `dir`.
fn fixture_plugin(dir: &std::path::Path) {
    fn copy(from: &std::path::Path, to: &std::path::Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap().flatten() {
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy(&entry.path(), &target);
            } else {
                std::fs::copy(entry.path(), target).unwrap();
            }
        }
    }
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    copy(&fixtures.join("plugin"), dir);
    std::fs::create_dir_all(dir.join("server")).unwrap();
    std::fs::copy(fixtures.join("echo_mcp.py"), dir.join("server/echo_mcp.py")).unwrap();
}

#[tokio::test]
async fn ui_offers_the_azure_data_explorer_preset_with_its_rules() {
    let home = tempfile::tempdir().unwrap();
    let app = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "owner").unwrap();
    let mut shares = profile.shares().unwrap();
    shares.add("app", app.path(), Access::Full).unwrap();
    shares.save(&profile.shares_path()).unwrap();
    let (_agent, port, token) = ui_of(home.path(), "owner").await;
    let host = format!("127.0.0.1:{port}");
    let call = |method: &'static str, body: Value| {
        let (host, token) = (host.clone(), token.clone());
        async move {
            let body = (!body.is_null()).then(|| body.to_string());
            request(
                port,
                method,
                "/api/mcp",
                &host,
                Some(&token),
                body.as_deref(),
            )
            .await
        }
    };

    let catalog = call("GET", Value::Null).await.json();
    assert_eq!(
        catalog["azure_data_explorer"],
        json!({"version": "4.0.0-beta.11", "tools": [
            "kusto_cluster_list", "kusto_cluster_get", "kusto_database_list",
            "kusto_table_list", "kusto_table_schema", "kusto_sample", "kusto_query",
        ]})
    );
    let page = include_str!("../ui/tools.js");
    assert!(page.contains(r#"["adx", "Azure Data Explorer"]"#));
    assert!(page.contains("azure_data_explorer: true"));

    let offered = call(
        "POST",
        json!({"share": "app", "name": "adx", "azure_data_explorer": true,
               "cluster_uri": "https://help.kusto.windows.net", "version": "",
               "tools": ["kusto_query", "kusto_sample"]}),
    )
    .await;
    assert_eq!(offered.status, 200, "{}", offered.body);
    let server = &offered.json()["server"];
    assert_eq!(
        server["describe"],
        "npx -y @azure/mcp@4.0.0-beta.11 server start --namespace kusto --mode all --read-only"
    );
    assert_eq!(
        server["preset"],
        "Azure Data Explorer (--azure-data-explorer), @azure/mcp 4.0.0-beta.11, only the cluster https://help.kusto.windows.net"
    );
    let cluster = "cluster-uri=https://help.kusto.windows.net,https://help.kusto.windows.net/";
    assert_eq!(
        server["rules"],
        json!([
            "--deny-arg-prefix kusto_query:query=.",
            format!("--allow-arg kusto_sample:{cluster}"),
            "--deny-arg kusto_sample:cluster",
            "--deny-arg kusto_sample:subscription",
            format!("--allow-arg kusto_query:{cluster}"),
            "--deny-arg kusto_query:cluster",
            "--deny-arg kusto_query:subscription",
        ])
    );
    let saved = profile.shares().unwrap().get("app").unwrap().mcp["adx"].clone();
    assert!(saved.preset.is_some());
    assert_eq!(saved.tools, ["kusto_query", "kusto_sample"]);
    let listed = call("GET", Value::Null).await.json();
    assert_eq!(listed["shares"][0]["mcp"][0]["rules"], server["rules"]);

    for (body, error) in [
        (
            json!({"share": "app", "name": "adx2", "azure_data_explorer": true,
                   "cluster_uri": "http://help.kusto.windows.net"}),
            "https:// address",
        ),
        (
            json!({"share": "app", "name": "adx2", "azure_data_explorer": true,
                   "command_line": "npx other-server"}),
            "its own command",
        ),
        (
            json!({"share": "app", "name": "adx2", "command_line": "npx other-server",
                   "cluster_uri": "https://help.kusto.windows.net"}),
            "only for the built-in Azure Data Explorer server",
        ),
    ] {
        let refused = call("POST", body).await;
        assert_eq!(refused.status, 400, "{}", refused.body);
        assert!(refused.body.contains(error), "{}", refused.body);
    }
    assert!(
        !profile
            .shares()
            .unwrap()
            .get("app")
            .unwrap()
            .mcp
            .contains_key("adx2")
    );
}

#[tokio::test]
async fn ui_imports_plugins_and_configures_mcp_servers_and_skills() {
    let home = tempfile::tempdir().unwrap();
    let app = tempfile::tempdir().unwrap();
    let sources = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "owner").unwrap();
    let mut shares = profile.shares().unwrap();
    shares.add("app", app.path(), Access::ReadOnly).unwrap();
    shares.save(&profile.shares_path()).unwrap();
    let mut config = AgentConfig::new("owner", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.shares = shares;
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile: profile.clone(),
        network: Network::Local,
        serving: true,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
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
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();
    let host = format!("127.0.0.1:{port}");
    let call = |method: &'static str, path: String, body: Value| {
        let (host, token) = (host.clone(), token.to_owned());
        async move {
            let body = (!body.is_null()).then(|| body.to_string());
            request(port, method, &path, &host, Some(&token), body.as_deref()).await
        }
    };
    let offered_to_peers = || {
        agent.shares().visible(&["app".into()], Access::ReadOnly)[0]
            .mcp
            .clone()
    };

    let mcp_path = "/api/mcp";
    let catalog = call("GET", mcp_path.into(), Value::Null).await.json();
    assert!(
        catalog["workiq"]["discovery"]
            .to_string()
            .contains("search_paths")
    );
    assert!(catalog["workiq"]["read"].to_string().contains("fetch"));
    assert!(
        catalog["workiq"]["write"]
            .to_string()
            .contains("create_entity")
    );
    assert_eq!(catalog["workiq"]["actions"], json!(["do_action"]));
    let mut offer_workiq = json!({
        "share": "app", "name": "workiq", "workiq": true,
        "tools": ["fetch", "do_action"]
    });
    let refused = call("POST", mcp_path.into(), offer_workiq.clone()).await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    offer_workiq["changes"] = json!(true);
    let offered = call("POST", mcp_path.into(), offer_workiq).await;
    assert_eq!(offered.status, 200, "{}", offered.body);
    assert_eq!(offered.json()["server"]["access"], "read-only");
    assert_eq!(
        offered.json()["server"]["tools"],
        json!(["fetch", "do_action"])
    );
    let edit_path = "/api/mcp/app/workiq";
    let edited = call(
        "PATCH",
        edit_path.into(),
        json!({
            "changes": false, "tools": ["fetch", "get_schema"]
        }),
    )
    .await;
    assert_eq!(edited.status, 200, "{}", edited.body);
    let persisted = profile.shares().unwrap();
    let workiq = &persisted.get("app").unwrap().mcp["workiq"];
    assert!(workiq.workiq && !workiq.changes);
    assert_eq!(workiq.tools, ["fetch", "get_schema"]);
    assert_eq!(
        call("DELETE", edit_path.into(), Value::Null).await.status,
        200
    );

    // A marketplace lists its plugins; picking one fetches it for review. Nothing
    // is kept until it is imported, and nothing in it runs.
    let market = sources.path().join("team-market");
    fixture_plugin(&market.join("plugins/echo"));
    std::fs::create_dir_all(market.join(".claude-plugin")).unwrap();
    std::fs::write(
        market.join(".claude-plugin/marketplace.json"),
        r#"{"name": "team", "plugins": [{"name": "echo-tools", "description": "Echo", "source": "./plugins/echo"},
            {"name": "elsewhere", "source": {"source": "npm", "package": "x"}}]}"#,
    )
    .unwrap();
    let listing = call(
        "POST",
        "/api/plugin-preview".into(),
        serde_json::json!({ "source": market }),
    )
    .await;
    assert_eq!(listing.status, 200, "{}", listing.body);
    let listing = listing.json();
    assert_eq!(
        (listing["kind"].as_str(), listing["name"].as_str()),
        (Some("marketplace"), Some("team"))
    );
    assert_eq!(listing["plugins"][1]["source"]["kind"], "unsupported");
    let review = call(
        "POST",
        "/api/plugin-preview".into(),
        serde_json::json!({ "token": listing["token"], "plugin": "echo-tools" }),
    )
    .await;
    assert_eq!(review.status, 200, "{}", review.body);
    let review = review.json();
    assert_eq!(
        (review["kind"].as_str(), review["market"].as_str()),
        (Some("plugin"), Some("team"))
    );
    let plugin = &review["plugin"];
    assert_eq!(plugin["name"], "echo-tools");
    assert_eq!(plugin["skills"][0]["name"], "changelog");
    let inputs = &plugin["mcp"][0]["inputs"];
    assert!(
        inputs
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["name"] == "ECHO_WORD" && i["secret"] == true),
        "{inputs}"
    );
    assert!(
        plugin["notes"][0]
            .as_str()
            .unwrap()
            .contains("hooks (they never run here)")
    );
    let listed = call("GET", "/api/plugins".into(), Value::Null).await.json();
    assert_eq!(
        listed["plugins"],
        serde_json::json!([]),
        "nothing kept before import"
    );

    let installed = call(
        "POST",
        "/api/plugins".into(),
        serde_json::json!({ "token": review["token"] }),
    )
    .await;
    assert_eq!(installed.status, 200, "{}", installed.body);
    assert_eq!(installed.json()["plugin"]["skills"][0]["use"], "changelog");
    let again = call(
        "POST",
        "/api/plugins".into(),
        serde_json::json!({ "token": review["token"] }),
    )
    .await;
    assert_eq!(again.status, 400, "a review is imported once");
    assert!(
        walkdir(home.path())
            .iter()
            .all(|p| !p.ends_with("HOOK-RAN.txt")),
        "the plugin's hook never ran"
    );
    let skills = call("GET", "/api/skills".into(), Value::Null).await.json();
    assert!(
        skills["skills"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["name"] == "changelog" && s["source"] == "plugin"),
        "{skills}"
    );

    // The plugin's agent comes with it: its own skill and the MCP server it uses.
    assert_eq!(plugin["agents"][0]["name"], "reviewer");
    let reviewer = skills["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == "reviewer")
        .unwrap_or_else(|| panic!("{skills}"))
        .clone();
    assert_eq!(
        (&reviewer["source"], &reviewer["plugin"]),
        (&Value::from("plugin"), &Value::from("echo-tools"))
    );
    assert_eq!(
        (reviewer["skills"].clone(), reviewer["mcp"].clone()),
        (
            serde_json::json!(["echo-tools.changelog"]),
            serde_json::json!(["echo"])
        )
    );
    // The profile's own agents: added, shown, used in plans and removed.
    let added = call(
        "POST",
        "/api/agents".into(),
        serde_json::json!({ "name": "", "text": "---\nname: editor\nskills: [changelog]\n---\nEdit carefully." }),
    )
    .await;
    assert_eq!(added.status, 200, "{}", added.body);
    let shown = call("GET", "/api/agents/editor".into(), Value::Null)
        .await
        .json();
    assert_eq!(shown["instructions"], "Edit carefully.");
    for (step, unknown) in [("agent=editor", false), ("agent=ghost", true)] {
        let checked = call(
            "POST",
            "/api/plans/check".into(),
            serde_json::json!({ "text": format!("a @owner:app {step} Edit it") }),
        )
        .await
        .json();
        assert_eq!(
            checked["problems"]
                .to_string()
                .contains("there is no agent"),
            unknown,
            "{step}: {checked}"
        );
    }
    let gone = call("DELETE", "/api/agents/editor".into(), Value::Null).await;
    assert_eq!(gone.status, 200, "{}", gone.body);
    let plugin_own = call("DELETE", "/api/agents/reviewer".into(), Value::Null).await;
    assert_eq!(
        plugin_own.status, 400,
        "a plugin's agent goes with its plugin"
    );

    // Offering a plugin's MCP server in a folder, with the values it needs; the
    // values stay in the profile, peers learn the name and the description.
    let offer = |values: Value| {
        serde_json::json!({
            "share": "app", "name": "echo", "plugin": "echo-tools", "access": "read-only",
            "description": "Says the word", "values": values,
        })
    };
    let missing = call("POST", "/api/mcp".into(), offer(serde_json::json!({}))).await;
    assert_eq!(missing.status, 400);
    assert!(
        missing.body.contains("needs a value for ECHO_WORD"),
        "{}",
        missing.body
    );
    let made = call(
        "POST",
        "/api/mcp".into(),
        offer(serde_json::json!({ "ECHO_WORD": "PLUM-7781", "PYTHON": "python" })),
    )
    .await;
    assert_eq!(made.status, 200, "{}", made.body);
    assert!(!made.body.contains("PLUM-7781"));
    assert_eq!(
        made.json()["server"]["plugin"]["values"],
        serde_json::json!(["ECHO_WORD", "PYTHON"])
    );
    let duplicate = call(
        "POST",
        "/api/mcp".into(),
        offer(serde_json::json!({ "ECHO_WORD": "x" })),
    )
    .await;
    assert!(
        duplicate.body.contains("already offers"),
        "{}",
        duplicate.body
    );
    assert_eq!(offered_to_peers(), ["echo"]);
    assert_eq!(
        agent.shares().visible(&["app".into()], Access::ReadOnly)[0].mcp_about["echo"],
        "Says the word"
    );
    let state = call("GET", "/api/mcp".into(), Value::Null).await;
    assert!(
        !state.body.contains("PLUM-7781"),
        "values are never sent to the page"
    );
    let state = state.json();
    assert_eq!(state["shares"][0]["mcp"][0]["name"], "echo");
    assert_eq!(state["templates"][0]["server"], "echo");

    // Pausing stops offering it; new values make it again from the template.
    let paused = call(
        "PATCH",
        "/api/mcp/app/echo".into(),
        serde_json::json!({ "paused": true }),
    )
    .await;
    assert_eq!(paused.status, 200, "{}", paused.body);
    assert!(offered_to_peers().is_empty());
    let resumed = call(
        "PATCH",
        "/api/mcp/app/echo".into(),
        serde_json::json!({ "paused": false, "values": { "ECHO_WORD": "NEW-WORD-1", "PYTHON": "" } }),
    )
    .await;
    assert_eq!(resumed.status, 200, "{}", resumed.body);
    assert_eq!(offered_to_peers(), ["echo"]);
    let saved = std::fs::read_to_string(profile.shares_path()).unwrap();
    assert!(
        saved.contains("NEW-WORD-1") && !saved.contains("PLUM-7781"),
        "{saved}"
    );
    assert!(
        saved.contains("\"PYTHON\": \"python\""),
        "a blank value keeps the current one"
    );

    // Turning the plugin off withdraws its skills and servers until it is on again.
    let off = call(
        "PATCH",
        "/api/plugins/echo-tools".into(),
        serde_json::json!({ "enabled": false }),
    )
    .await;
    assert_eq!(off.status, 200, "{}", off.body);
    assert!(offered_to_peers().is_empty());
    let skills = call("GET", "/api/skills".into(), Value::Null).await.json();
    assert!(!skills.to_string().contains("changelog"));
    call(
        "PATCH",
        "/api/plugins/echo-tools".into(),
        serde_json::json!({ "enabled": true }),
    )
    .await;
    assert_eq!(offered_to_peers(), ["echo"]);

    // An MCP configuration (VS Code format) is reviewed, then a server offered.
    let config = r#"{"inputs": [{"id": "docs-token", "description": "Docs token", "password": true}],
        "servers": {"docs": {"type": "http", "url": "https://docs.example.com/mcp",
        "headers": {"Authorization": "Bearer ${input:docs-token}"}}}}"#;
    let parsed = call(
        "POST",
        "/api/mcp/parse".into(),
        serde_json::json!({ "json": config }),
    )
    .await
    .json();
    assert_eq!(parsed["servers"][0]["name"], "docs");
    assert_eq!(parsed["servers"][0]["inputs"][0]["secret"], true);
    let docs = call(
        "POST",
        "/api/mcp".into(),
        serde_json::json!({ "share": "app", "name": "docs", "config": config, "server": "docs",
            "values": { "docs-token": "tok-5531" } }),
    )
    .await;
    assert_eq!(docs.status, 200, "{}", docs.body);
    assert_eq!(
        docs.json()["server"]["describe"],
        "https://docs.example.com/mcp [Authorization=***]"
    );

    // By hand: a command line, with the tools tasks may call.
    let web = call(
        "POST",
        "/api/mcp".into(),
        serde_json::json!({ "share": "app", "name": "web", "command_line": "npx -y \"@playwright/mcp\" --headless",
            "access": "full", "tools": ["browser_snapshot", " "] }),
    )
    .await;
    assert_eq!(web.status, 200, "{}", web.body);
    let web = web.json();
    assert_eq!(
        web["server"]["describe"],
        "npx -y @playwright/mcp --headless"
    );
    assert_eq!(
        web["server"]["tools"],
        serde_json::json!(["browser_snapshot"])
    );
    let data = call(
        "POST",
        "/api/mcp".into(),
        serde_json::json!({ "share": "data", "name": "web", "command_line": "npx x" }),
    )
    .await;
    assert_eq!(data.status, 400, "the data folder offers no servers");
    assert_eq!(
        call("DELETE", "/api/mcp/app/web".into(), Value::Null)
            .await
            .status,
        200
    );
    assert_eq!(
        call("DELETE", "/api/mcp/app/web".into(), Value::Null)
            .await
            .status,
        400
    );
    let all = call("GET", "/api/mcp".into(), Value::Null).await;
    assert!(!all.body.contains("tok-5531"));

    // The profile's own skills: named by their front matter, removable; built-ins aren't.
    let added = call(
        "POST",
        "/api/skills".into(),
        serde_json::json!({ "text": "---\nname: house-style\ndescription: How we write\n---\nWrite plainly." }),
    )
    .await;
    assert_eq!(added.json()["name"], "house-style");
    let skill = call("GET", "/api/skills/house-style".into(), Value::Null)
        .await
        .json();
    assert!(skill["text"].as_str().unwrap().contains("Write plainly."));
    let nameless = call(
        "POST",
        "/api/skills".into(),
        serde_json::json!({ "text": "No name." }),
    )
    .await;
    assert_eq!(nameless.status, 400);
    assert_eq!(
        call("DELETE", "/api/skills/house-style".into(), Value::Null)
            .await
            .status,
        200
    );
    assert_eq!(
        call("DELETE", "/api/skills/house-style".into(), Value::Null)
            .await
            .status,
        404
    );
    let built_in = call("DELETE", "/api/skills/security-review".into(), Value::Null).await;
    assert!(built_in.body.contains("built in"), "{}", built_in.body);

    // Removing the plugin removes the servers it offered, and only those.
    let removed = call("DELETE", "/api/plugins/echo-tools".into(), Value::Null).await;
    assert_eq!(removed.status, 200, "{}", removed.body);
    assert!(
        removed.body.contains("MCP server echo removed from 'app'"),
        "{}",
        removed.body
    );
    let left: Vec<String> = agent
        .shares()
        .get("app")
        .unwrap()
        .mcp
        .keys()
        .cloned()
        .collect();
    assert_eq!(left, ["docs"]);
    assert!(
        offered_to_peers().is_empty(),
        "docs needs full access; this folder allows read-only"
    );
    agent.shutdown().await;
}

/// The page follows docs/ux-guidelines.md where a machine can tell: its theme color,
/// in-page confirmations (never window.confirm), no HTML built from strings.
#[tokio::test]
async fn the_page_follows_the_ux_guidelines() {
    let home = tempfile::tempdir().unwrap();
    let mut config = AgentConfig::new("solo", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile: Profile::open_in(home.path(), "solo").unwrap(),
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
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
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let port: u16 = rest.split_once("/#t=").unwrap().0.parse().unwrap();
    let host = format!("127.0.0.1:{port}");
    let page = request(port, "GET", "/", &host, None, None).await.body;
    assert!(page.contains(r#"<meta name="theme-color""#));
    for id in [
        "confirm-dialog",
        "plan-editor",
        "tools-dialog",
        "when-repeat",
        "when-preview",
        "playbook-pick",
        "playbook-choices",
        "plan-view",
        "plan-builder",
        "worker-list",
        "worker-dialog",
        "factory-list",
        "factory-new-dialog",
        "factory-agent-dialog",
        "factory-edit-mode",
        "fpanel-releases",
        "fpanel-deployments",
        "fpanel-metrics",
        "fpanel-drift",
        "fpanel-improve",
        "fpanel-share",
        "factory-catalog-btn",
        "factory-catalog-dialog",
        "connect",
        "connect-toggle",
        "tunnel",
        "standin",
        "standin-toggle",
        "standin-open",
        "standin-try-open",
        "standin-dialog",
        "check-options",
        "attempts",
        "run-download",
        "pr-proof",
        "clear-tasks-btn",
        "add-monitor-btn",
        "monitor-dialog",
        "team-dialog",
        "models-dialog",
        "branch-dialog",
        "pr-changes",
        "resume-dialog",
        "run-resume",
        "invite-dialog",
        "invite-open",
        "invite-list",
        "invite-command",
        "invite-copy",
        "docs-open",
        "docs-dialog",
        "docs-frame",
        "docs-review",
        "docs-review-docs",
        "docs-review-start",
        "docs-findings",
        "docs-findings-list",
        "docs-improve",
        "ideas-panel",
        "ideas-list",
        "idea-new-btn",
        "idea-new-dialog",
        "idea-dialog",
        "idea-stages",
        "idea-graph",
        "idea-pause",
        "new-repo-btn",
        "repo-new-dialog",
        "repo-new-done",
        "repo-new-link",
    ] {
        assert!(page.contains(&format!(r#"id="{id}""#)), "{id}");
    }
    for id in [
        "invite-error",
        "invite-copy-error",
        "invite-list-error",
        "docs-error",
        "docs-review-error",
        "idea-new-error",
        "idea-error",
        "repo-new-error",
    ] {
        assert!(page.contains(&format!(r#"class="form-error" id="{id}" role="alert""#)));
    }
    // Playbooks need explaining, so they're picked from cards, not a native dropdown.
    assert!(!page.contains(r#"<select id="playbook""#));
    for prefix in ["plan", "plan-editor"] {
        for (setting, label) in [
            ("model", "Model"),
            ("effort", "Reasoning"),
            ("kind", "Kind"),
        ] {
            let id = format!("{prefix}-{setting}");
            assert!(
                page.contains(&format!(r#"<label for="{id}">{label}"#)),
                "{id}"
            );
            assert!(page.contains(&format!(r#"<select id="{id}""#)), "{id}");
        }
    }
    let confirm = regex::Regex::new(r"\bconfirm\(").unwrap();
    let html =
        regex::Regex::new(r"\.(inner|outer)HTML\b|insertAdjacentHTML|document\.write").unwrap();
    // Every dialog closes with Escape (and a stray backdrop click never loses input).
    let app = request(port, "GET", "/app.js", &host, None, None)
        .await
        .body;
    let guarded = regex::Regex::new(r"for \(const id of \[([^\]]+)\]\) guardDialog")
        .unwrap()
        .captures(&app)
        .expect("app.js guards its dialogs")[1]
        .to_owned();
    let dialogs = regex::Regex::new(r#"<dialog[^>]*\bid="([^"]+)""#).unwrap();
    assert!(dialogs.captures_iter(&page).count() >= 10);
    for d in dialogs.captures_iter(&page) {
        assert!(
            guarded.contains(&format!("\"#{}\"", &d[1])),
            "{} isn't guarded",
            &d[1]
        );
    }
    // One name, one meaning: the page's scripts share one scope, where a second
    // declaration of a function silently replaces the first, and a const, let or class
    // of a name declared before stops the later script (a SyntaxError).
    let declared = regex::Regex::new(
        r"(?m)^(?:(?:async )?function\*? (\w+)\(|(?:const|let|var|class) (\w+)\b)",
    )
    .unwrap();
    let mut declarations = std::collections::HashMap::new();
    let version = env!("CARGO_PKG_VERSION");
    for script in [
        "/app.js",
        "/markdown.js",
        "/md-preview.js",
        "/models.js",
        "/branches.js",
        "/resume.js",
        "/task-clear.js",
        "/plan-family.js",
        "/m365.js",
        "/link.js",
        "/menu.js",
        "/avatars.js",
        "/layout.js",
        "/tools.js",
        "/plan-text.js",
        "/plan-graph.js",
        "/plan-designer.js",
        "/plan-colors.js",
        "/plan-suggest.js",
        "/plan-tree.js",
        "/chat-audience.js",
        "/plan-builder.js",
        "/workers.js",
        "/factory.js",
        "/factory-share.js",
        "/connect.js",
        "/tunnel.js",
        "/standin.js",
        "/settings.js",
        "/develop.js",
        "/docs.js",
        "/idea.js",
        "/repo-skill.js",
        "/start.js",
    ] {
        let url = format!("{script}?v={version}");
        assert!(
            page.contains(&format!(r#"<script src="{url}" defer>"#)),
            "{url}"
        );
        let js = request(port, "GET", &url, &host, None, None).await;
        assert_eq!(js.status, 200, "{script}");
        assert!(js.headers.contains("cache-control: no-store"), "{script}");
        assert!(
            js.headers.contains("content-type: text/javascript"),
            "{script}"
        );
        assert!(
            !confirm.is_match(&js.body),
            "{script} asks with window.confirm"
        );
        assert!(
            !html.is_match(&js.body),
            "{script} builds HTML from strings"
        );
        for name in declared
            .captures_iter(&js.body)
            .filter_map(|c| c.get(1).or_else(|| c.get(2)).map(|m| m.as_str().to_owned()))
        {
            if let Some(first) = declarations.insert(name.clone(), script) {
                panic!("{name} is declared in {first} and again in {script}");
            }
        }
    }
    let guide = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/ux-guidelines.md"),
    )
    .unwrap();
    assert!(guide.contains("## Definition of done"));
    // Below 1180 px the conversation keeps the window's height and stays in view, so
    // its composer never scrolls off; empty states read as sentences.
    let stylesheet = format!("/app.css?v={version}");
    assert!(page.contains(&format!(r#"<link rel="stylesheet" href="{stylesheet}">"#)));
    let css = request(port, "GET", &stylesheet, &host, None, None).await;
    assert_eq!(css.status, 200);
    assert!(css.headers.contains("cache-control: no-store"));
    let css = css.body;
    let narrow = css
        .split("@media (max-width: 1180px)")
        .nth(1)
        .and_then(|rest| rest.split("@media").next())
        .unwrap();
    assert!(
        narrow.contains(".main { position: sticky;") && narrow.contains("height: calc(100vh"),
        "{narrow}"
    );
    assert!(css.contains(".list li.empty { display: block; }"));
    // Times show their day unless it's today (lists span days); counts agree.
    let stamp = app
        .split("function stamp(ms) {")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .expect("app.js formats times with stamp()");
    assert_eq!(
        app.matches("clock(").count(),
        1 + stamp.matches("clock(").count(),
        "only stamp() shows a time on its own (it adds the day when it isn't today)"
    );
    assert!(!app.contains("length} steps`"), "\"1 steps\"");
    // A new agent shows its first steps in place of the empty conversation.
    assert!(app.contains("function getStartedNode()"));
    agent.shutdown().await;
}

#[test]
fn running_task_cards_show_activity_and_warn_after_ten_minutes_without_events() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("task_activity.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the task card tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Finished plans and tasks in the Tasks card each have a checkbox (running and waiting
/// ones don't); once one is ticked a bar offers Clear selected (N), Select failed and Select
/// all finished. Clearing asks once, sends only their IDs and keeps the rest, focus and
/// the screen reader's status; a refusal shows inline and keeps the picks; Clear finished
/// clears the done and cancelled ones, is disabled saying why while none can go and says the
/// failed ones stay until they are picked; the head counts the failed ones and offers Select
/// failed; a failed plan a going resume takes up has no checkbox, and once something is
/// selected the bar says where it's resumed, to clear it with that run; a plan and the runs that resume it clear together, from one
/// checkbox on its outer card (tests/task_clear.test.cjs, run in node).
#[test]
fn finished_plans_and_tasks_can_be_picked_and_cleared_in_the_tasks_card() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/task_clear.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the task clearing tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A plan's resumes show inside its card (a second resume inside the first), titled with how
/// they started; the outer card sums up the newest run; an earlier run's failed step shows
/// resumed, linking to the run that took it up; an earlier run has no Resume…, only one
/// "Resumed in plan N" link to the run that resumed it, running or done, and only the newest
/// offers Resume… once it stopped; a pending automatic resume says when,
/// which try and why, with Resume now, which two quick clicks start once
/// (tests/plan_family.test.cjs, run in node).
#[test]
fn a_plans_resumes_nest_in_its_card_and_only_the_newest_run_offers_resume() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_family.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the plan family tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The composer's Develop tab (ui/develop.js): after Plan in its radio group; a new session
/// with This agent's providers (Codex not usable), Run task's models and the tracker's folder,
/// or, under Runs on, a peer that serves the provider chosen (not on standby, as in Run task),
/// with Run task's models for it and its folders linked to a repository,
/// Ask me first or Act on its own; the running turn's live status and Cancel turn; approval
/// cards that approve, reject with a note (an error inline, keeping it) or, for a plan, open
/// the plan editor, whose Run approves it; what the session made; and Delete session; the
/// cards of review_pull_request, resume_run, run_plan_after and cancel_retry; the cards of the
/// release tools, which always ask, the release events and the live checks waiting for the
/// peers' upgrade; and Tasks' Waiting to start with Cancel (tests/develop.test.cjs, run in
/// node).
#[test]
fn the_develop_tab_runs_lead_sessions_and_answers_their_requests() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/develop.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Develop tab tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Plan step badges and chips name and color waits, with text contrast in both themes.
/// Pull request cards show when the wait began and the last maintenance round's report, and
/// list the review threads their rounds leave for a person (#1213); a model's activity shows
/// only while one works (tests/step_waits.test.cjs, run in node).
#[test]
fn pull_request_step_cards_say_whether_they_run_or_wait_and_since_when() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/step_waits.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the step card tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A step card's progress line says how long its text has gone on and, for a check, how long
/// it usually takes on its member, the whole check again for the fails-without-the-change
/// phase; past twice that and 10 minutes over, it warns in the warning style; without history
/// only the elapsed time shows (tests/progress_time.test.cjs, run in node).
#[test]
fn step_progress_lines_say_how_long_a_check_runs_and_warn_when_it_runs_long() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/progress_time.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the step card tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The web UI's audit log folds a delegated sign-off's note (it can run to pages) and keeps
/// it open across reloads, and shows an automatic merge as one, not as a peer's task, also
/// for entries from before merges were flagged (tests/audit_panel.test.cjs, run in node).
#[test]
fn the_audit_log_folds_sign_off_notes_and_shows_automatic_merges() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/audit_panel.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the audit log tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The plan editor (ui/plan-text.js) keeps plans valid: its palette puts each part
/// where the plan syntax expects it, the plan check's fixes change the text as they
/// say, and the builder's model writes back the plan it read, each edit changing only
/// its own options (among them a step's Microsoft 365 sources, `workiq=`, and a
/// `@workiq` step's agent). The cases (tests/plan_text.test.cjs) run in node, which
/// loads the script as the page does.
#[test]
fn the_plan_editor_keeps_plans_valid() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_text.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the plan editor's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The plan editor's tokenizer (ui/plan-text.js tokenize) splits each plan line into the
/// parts the plan parser reads, with where each starts and ends, for the plan's colors:
/// headers and their values, claims and their ids, step names, after and the steps it
/// names, step kinds, targets, options (an unknown key marked, and what to do from it on),
/// issue references and comments; lines indented under a step or about: are its text.
/// typingAt says what is typed at the caret, for the suggestions: a target after @ or #,
/// an issue in issue= or track:, a known option's value, a step name in after or apply=,
/// an option key in a step's options, a header or step at a line's start, a step's kind.
/// The cases (tests/plan_tokens.test.cjs) run in node, which loads the script as the page
/// does.
#[test]
fn the_plan_editor_splits_plan_lines_into_their_parts_and_says_what_is_typed_at_the_caret() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_tokens.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the plan tokenizer's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Runs one section of the plan graph's cases (tests/plan_graph.test.cjs) in node, which
/// loads ui/plan-text.js and ui/plan-graph.js as the page does, on the small fake page of
/// tests/fake-page.cjs.
fn plan_graph_cases(section: &str) {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_graph.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the plan graph's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A plan's text gives its graph: a node per step with its kind (model, squad, approval,
/// pull request, team, availability, Microsoft 365), where it runs, its model (its own or
/// the plan's, none for a sign-off, team or pull request step) and checks; an arrow per
/// `after`, and an `apply` as one dashed "apply" arrow; layers left to right, the steps
/// that can run at once in one column. A playbook's plan draws too.
#[test]
fn the_plan_graph_draws_after_apply_approval_team_and_pull_request_steps_from_the_plan_text() {
    plan_graph_cases("text");
}

/// A 30-step plan, with a wide fan-out, joins and applies, lays out with no two nodes
/// overlapping, every node inside the drawing and every arrow going to a later column.
#[test]
fn the_plan_graph_lays_out_a_30_step_plan_without_overlapping_nodes() {
    plan_graph_cases("large");
}

/// A running plan's steps (as GET /api/tasks gives them) show their status on their nodes
/// and in their accessible names: waiting, running with its activity, paused, done, failed,
/// skipped, cancelled, and resumed in the plan that runs it again; with links to their
/// issue and pull request, and Enter or a click showing the step's task. Drawn again as
/// the steps move on, focus stays on its step.
#[test]
fn a_running_plans_statuses_show_on_its_graph_nodes() {
    plan_graph_cases("live");
}

/// Tab goes through the graph's nodes in plan order and the arrow keys follow its arrows;
/// the zoom keys zoom and fit; the plan check's problems mark their steps; the table view
/// lists the same steps and stays chosen when the graph is drawn again.
#[test]
fn the_plan_graph_is_keyboard_navigable_and_has_a_table_view() {
    plan_graph_cases("keys");
}

/// Every label of the plan graph (names, lines, marks, badges, links) has no outline (#1168).
#[test]
fn the_plan_graphs_labels_have_no_outline() {
    plan_graph_cases("labels");
}

/// Runs one section of the workflow designer's cases (tests/plan_designer.test.cjs) in node,
/// which loads ui/plan-text.js, ui/plan-graph.js and ui/plan-designer.js as the page does, on
/// the small fake page of tests/fake-page.cjs, with `input` on its stdin; returns its output.
fn plan_designer_cases(section: &str, input: &str) -> String {
    use std::io::Write;
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_designer.test.cjs");
    let mut child = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("node must be installed to run the plan designer's tests");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(
        stdout.lines().last() == Some(&format!("ok: {section}")),
        "{stdout}"
    );
    stdout.into_owned()
}

/// Each edit on the plan's graph rewrites its text as expected and keeps its comments and
/// the lines it didn't change: a step of each kind added or deleted, two steps connected
/// (after) or their arrow removed, what a step applies, and each option of the side panel
/// (where it runs, provider, model, effort, checks and attempts, timeout, issue, skills,
/// context, its Markdown instructions, its name); refused edits (a loop, a step after
/// itself, a name taken) say why. The plan check's problems go on their steps, and undo and
/// redo go back and forth through the edits.
#[test]
fn each_graph_edit_rewrites_the_plan_text_and_keeps_its_comments() {
    plan_designer_cases("edits", "");
}

/// Every playbook's plan, and a plan with comments, blank lines, odd spacing and an unnamed
/// step, goes from text to graph to text byte for byte unchanged; an arrow drawn and
/// removed again gives the same graph.
#[test]
fn a_plan_goes_from_text_to_graph_and_back_unchanged() {
    plan_designer_cases("roundtrip", "");
}

/// The designer from the keyboard: Enter on a step edits it in the side panel (each field
/// labelled, errors under their field keeping what was typed, Escape back to the step);
/// Add step adds one of the chosen kind after it; the panel's Runs after boxes draw and
/// remove arrows, and dragging from a step's handle is a shortcut for them; Delete deletes
/// a step and focus moves on; Ctrl+Z, Ctrl+Y and Ctrl+Shift+Z (and the buttons) undo and
/// redo; problems show on their nodes and in the panel; text typed draws it again.
#[test]
fn the_plan_designer_edits_steps_from_the_keyboard_with_undo_and_redo() {
    plan_designer_cases("editor", "");
}

/// An edit on the graph that breaks a plan the check accepts (a step on a peer that isn't
/// connected) gets the check's problem (POST /api/plans/check) on that step's node and in
/// the side panel, not on the others.
#[tokio::test]
async fn a_graph_edit_that_breaks_the_plan_shows_the_checks_problem_on_its_node() {
    let home = tempfile::tempdir().unwrap();
    let [boss] = chat_pages(home.path(), ["boss"], None).await;
    let printed = plan_designer_cases("break", "");
    let edit: Value = serde_json::from_str(printed.lines().next().unwrap()).unwrap();
    let before = boss
        .call(
            "POST",
            "/api/plans/check",
            Some(json!({ "text": edit["before"] })),
        )
        .await;
    assert_eq!(before.status, 200, "{}", before.body);
    assert_eq!(before.json()["ok"], true, "{}", before.body);
    let after = boss
        .call(
            "POST",
            "/api/plans/check",
            Some(json!({ "text": edit["after"] })),
        )
        .await;
    assert_eq!(after.status, 200, "{}", after.body);
    let after = after.json();
    assert_eq!(after["ok"], false, "{after}");
    plan_designer_cases(
        "marks",
        &json!({ "text": edit["after"], "check": after }).to_string(),
    );
}

/// Runs one section of Plan it's cases (tests/plan_tree.test.cjs) in node, which loads
/// ui/plan-tree.js as the page does and gives it board items as GET /api/tracker/items
/// answers them.
fn plan_tree_cases(section: &str) {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_tree.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run Plan it's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Plan it on a board item makes a step for each open issue at the bottom of its open
/// sub-issue tree (an issue with open sub-issues is worked through them; closed ones are
/// left out), each with `issue=` on `#any:<folder>`, and `after` the steps for the issues
/// it needs (blocked-by or "Needs #N", its own or an ancestor's), so siblings that need
/// nothing of each other run in parallel.
#[test]
fn plan_it_makes_a_step_per_open_leaf_issue_after_the_steps_for_what_it_needs() {
    plan_tree_cases("steps");
}

/// Plan it's plan starts with a comment that says its waves ("3 waves: #836, #837 → #838
/// → #839, #840") and the needs that point outside the plan and are still open; closed and
/// merged ones aren't said.
#[test]
fn plan_it_says_its_waves_and_the_open_needs_outside_the_plan() {
    plan_tree_cases("notes");
}

/// Plan it refuses a cycle of needs, naming its issues and what each needs; it reads at
/// most three levels of sub-issues and makes at most 20 steps (those that run first),
/// and says in the plan what it left out.
#[test]
fn plan_it_refuses_a_cycle_and_stops_at_three_levels_and_twenty_steps() {
    plan_tree_cases("limits");
}

/// Draft with a model… from a board item gets the item's tree and needs as text: each
/// issue, its state, what it needs, and what Plan it would make of them.
#[test]
fn draft_with_a_model_from_a_board_item_gets_its_tree_and_needs() {
    plan_tree_cases("draft");
}

/// An issue's open sub-issues split into units of work by what they need: one sub-issue is
/// one unit, sub-issues that need nothing of each other are several, and a chain through a
/// third sub-issue (or through the issues under them) is one. What a running plan works on
/// or a run made for its step is left out (a failed plan's issue isn't), and Plan it says so.
#[test]
fn plan_it_splits_open_sub_issues_into_units_by_what_they_need() {
    plan_tree_cases("units");
}

/// Runs one section of Board items' cases (tests/board_items.test.cjs) in node, on a fake
/// board that GET /api/tracker/items answers.
fn board_items_cases(section: &str) {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/board_items.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the Board items tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Board items shows each item on one line on a fake board, with its open sub-issues in
/// nested lists three levels down (a closed one only above an open one, and "N closed
/// hidden"), each a link (reached by Tab in tree order) with its board status and open
/// needs; Show closed sub-issues shows them all and is remembered; items with every
/// sub-issue done go last; the filter keeps matching items and sub-issues and the counts
/// follow it; a tree with more than 5 open sub-issues starts closed and opens with its
/// toggle. Plan it and Draft with a model… on the item's line work on the tree; a cycle
/// shows in its row and an error in the dialog.
#[test]
fn board_items_show_each_issues_sub_issue_tree_with_statuses_and_needs() {
    board_items_cases("shown");
}

/// Each open sub-issue in Board items has its own Plan… menu button, named for it, with
/// Plan it and Draft with a model…, which plan just its open tree and what it needs.
#[test]
fn board_items_plan_each_open_sub_issue_on_its_own() {
    board_items_cases("subs");
}

/// A parent in Board items has Plan it only when its open sub-issues are one unit of work;
/// otherwise its line says they are separate pieces of work, and those that need one
/// another show together with one Plan it that plans just them.
#[test]
fn board_items_plan_a_parent_only_when_its_open_sub_issues_are_one_unit() {
    board_items_cases("units");
}

/// In Board items, an issue a running plan works on and a run's step issue have no Plan it,
/// say which plan has them with a link to its card, and are left out of their parent's
/// plan; one whose plan failed or was cancelled can be planned again and says so.
#[test]
fn board_items_never_plan_work_a_plan_has_again() {
    board_items_cases("claims");
}

/// Runs one section of the plan colors' cases (tests/plan_colors.test.cjs) in node, which
/// loads ui/plan-text.js and ui/plan-colors.js as the page does, on a small fake page.
fn plan_colors_cases(section: &str) {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_colors.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the plan colors' tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A plan is colored as it is typed, in the composer's Plan mode and the plan editor's Text
/// view: a layer behind the browser's own text box shows its text with each part the
/// tokenizer finds in its color, in the box's place, size, font, padding and wrapping,
/// scrolled and resized with it and redrawn however its text changes. An unknown option
/// key, a refused step name or claim id and each problem the plan check reports (on the
/// line of its step, claim, parse error or header) are underlined, and say what is wrong
/// at the caret, under the box, and in its tooltip on hover. Off, the box is as it was.
#[test]
fn plan_text_boxes_color_each_part_behind_the_text_box_and_underline_the_checks_problems() {
    plan_colors_cases("layer");
}

/// The plan's colors are the theme's variables, and each part's color, the caret, the
/// placeholder and what is said at the caret meet WCAG AA contrast on the text box in the
/// light theme, the dark theme and the system's dark theme; what is wrong is underlined
/// (meeting the 3:1 of a UI part), an error unlike a warning, so color never says it alone,
/// and the colors leave every letter's width as it is.
#[test]
fn plan_colors_come_from_the_theme_and_meet_wcag_aa_contrast_in_light_and_dark() {
    plan_colors_cases("contrast");
}

/// Without ui/plan-colors.js, without the tokenizer, or when the layer fails to draw or to
/// be placed, the plan's text box shows its own text and takes typing as before: only the
/// script's class makes its text transparent, the page's boxes are plain, app.js reaches
/// the colors only once their script loaded, and forced colors get the plain box.
#[test]
fn a_plan_text_box_stays_plain_and_works_without_the_plan_colors() {
    plan_colors_cases("fallback");
}

/// Hovering a colored part of a plan shows what it means in the box's tooltip, with what is
/// wrong there; with the focus, what the part at the caret means is said under the box (not
/// announced at each move, but read with the box through aria-describedby): a header, an
/// option key, a step kind, a step's name and those it waits for, who runs or signs off a
/// step, a claim and the issues. Off, it goes.
#[test]
fn hovering_or_focusing_a_plan_part_shows_what_it_means() {
    plan_colors_cases("meanings");
}

/// Runs one section of Write / Preview's cases (tests/md_preview.test.cjs) in node, which
/// loads ui/markdown.js, ui/md-preview.js and the code of ui/app.js and ui/tools.js that
/// makes and shows the Markdown text boxes, on a small fake page.
fn md_preview_cases(section: &str) {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/md_preview.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run Write / Preview's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The chat composer, a sign-off's note, the skill editor and the plan editor's Describe
/// tab (its goal and its note) each have a Write / Preview switch, and each preview is
/// what the page shows of that text later, drawn by the page's own code (the audit log's
/// note, View skill without its front matter, a task's card, a message's bubble), all
/// through markdownShown and renderMarkdown, the one renderer. Labels still name the boxes.
#[test]
fn markdown_text_boxes_have_a_preview_switch_that_shows_the_text_as_it_is_shown_later() {
    md_preview_cases("boxes");
}

/// The switch is Write | Preview at the box's top left: one radio group named for what it
/// previews, its two labeled options' aria-checked saying which shows (by click or
/// script), one of them in the tab order, each naming Ctrl+Shift+P; the preview is a named
/// region in the tab order with its own id; the checked option differs from the other in
/// more than color, and the options, the preview's text, code, tables, bubble and focus
/// ring meet WCAG AA in the light, dark and system dark themes, and forced colors.
#[test]
fn the_write_preview_switch_is_a_radio_group_with_its_state_and_meets_wcag_aa_contrast() {
    md_preview_cases("toggle");
}

/// Ctrl+Shift+P switches to the preview from the box and back from the preview (and from
/// either option), moving the focus and keeping the browser's own shortcut from running,
/// whatever the keyboard layout; the arrow keys move between Write and Preview; other keys,
/// other modifiers and typing with an input method don't switch, and only the box with the
/// focus switches.
#[test]
fn ctrl_shift_p_switches_between_writing_and_preview() {
    md_preview_cases("keys");
}

/// Switching to the preview and back, by keys or by the switch, keeps the text, the cursor
/// and selection (with its direction) and the box's scroll position; the preview opens in
/// the box's size, as far down as the box was; text a script sets redraws the preview, an
/// emptied box (sent or saved) and a script's focus go back to writing.
#[test]
fn switching_to_the_preview_and_back_keeps_the_text_cursor_and_scroll_position() {
    md_preview_cases("keeps");
}

/// Under each Markdown box a muted hint, tied to the box by aria-describedby next to its
/// other descriptions, says Markdown works (bold, italic, a link, code) and Ctrl+Shift+P
/// previews; only the chat composer's adds that `@` mentions a peer and `#` links an issue.
/// In Plan mode the composer, and the plan editor's Text view, show instead that plans are
/// colored as you type, that Ctrl+Space suggests at the caret, and that `@`, `#` and `key=`
/// suggest what to type; the hints meet
/// WCAG AA on every background they sit on in the light, dark and system dark themes.
#[test]
fn markdown_and_plan_boxes_say_what_they_take_in_a_muted_hint() {
    md_preview_cases("hints");
}

/// Runs one section of the chat Markdown cases (tests/chat_markdown.test.cjs) in node, which
/// loads ui/markdown.js, ui/md-preview.js, ui/avatars.js and the code of ui/app.js that
/// draws chat messages, links them and sends them, on a small fake page.
fn chat_markdown_cases(section: &str) {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/chat_markdown.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the chat Markdown tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Peers' chat messages (and yours, public and private) show in the feed as Markdown,
/// drawn by renderMarkdown through feedNode: bold, code, lists, code blocks and the
/// message's own line breaks, inside its bubble; a message without text is an empty bubble.
#[test]
fn peers_chat_messages_show_as_markdown_in_the_feed() {
    chat_markdown_cases("feed");
}

/// @name of a peer the page knows (the allowlist's names, connected peers' and this
/// agent's) is a chip that keeps the name as text, in the hue its avatar starts with;
/// other @names, e-mail addresses and code stay text; the chips meet WCAG AA in the light,
/// dark and system dark themes; messages redraw when the known names change.
#[test]
fn mentions_of_known_peers_are_chips_in_their_avatar_color_and_meet_wcag_aa() {
    chat_markdown_cases("chips");
}

/// #N in a message links to issue N of the linked tracker's repository, opening a new tab
/// and named for the issue; without a linked tracker, or with a repository name that isn't
/// one, #N stays text, and messages redraw when the tracker is linked.
#[test]
fn issue_numbers_in_chat_link_to_the_linked_trackers_issues() {
    chat_markdown_cases("issues");
}

/// HTML in a chat message, even around a mention or an issue number, stays text: the only
/// elements in a bubble are those renderMarkdown builds, with textContent.
#[test]
fn html_in_a_chat_message_stays_text() {
    chat_markdown_cases("html");
}

/// The chat composer's Write / Preview shows the message as the feed will: the same bubble,
/// chips and issue links, drawn by the same code.
#[test]
fn the_chat_composers_preview_matches_the_message_in_the_feed() {
    chat_markdown_cases("preview");
}

/// Sending a message that mentions peers posts it to the same recipients as without the
/// mentions: public messages stay public, private ones go to their conversation only.
#[test]
fn mentions_leave_a_messages_recipients_unchanged() {
    chat_markdown_cases("recipients");
}

/// Runs one section of the chat composer's cases (tests/chat_compose.test.cjs) in node, which
/// loads ui/markdown.js, ui/md-preview.js, ui/avatars.js, ui/plan-text.js, ui/models.js and
/// ui/plan-suggest.js, and the code of ui/app.js that wires them to the chat composer and the
/// other Markdown text boxes, on a small fake page.
fn chat_compose_cases(section: &str) {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/chat_compose.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the chat composer tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Typing @ in the chat composer, where a word starts, suggests the names a message shows as
/// chips: the peers, online first, each saying whether it is online and whether it is a
/// digital worker, and this agent; not folders, @workiq or @me. Typing narrows them; an
/// e-mail address, code and a fenced block suggest nothing.
#[test]
fn typing_at_in_the_chat_composer_suggests_peers_and_agents() {
    chat_compose_cases("mentions");
}

/// Typing # in the chat composer suggests the squads and the issues of the plans in Tasks,
/// with their titles: #N in the linked tracker's repository (the link a message shows),
/// owner/repo#N otherwise; a number or words of a title narrow them.
#[test]
fn typing_hash_in_the_chat_composer_suggests_squads_and_issues() {
    chat_compose_cases("hashes");
}

/// The chat's suggestions are the plan editor's combobox: Up and Down choose; Enter, Tab or
/// a click types the choice in with the browser's undo, a space after unless punctuation
/// follows, without sending the message; Esc closes the list; closed, Enter sends; the
/// mention shows as a chip in the preview.
#[test]
fn choosing_a_chat_suggestion_inserts_it_without_sending_the_message() {
    chat_compose_cases("choosing");
}

/// Ctrl+B (Cmd+B) in every text box with Write / Preview wraps the selection in ** and
/// unwraps it again, keeping the words selected and spaces outside; with nothing selected
/// it types the marks around the caret; undo takes it back; the preview shows it bold; other
/// keys, an input method and a read-only box are left alone.
#[test]
fn ctrl_b_wraps_the_selection_in_bold_marks_in_every_markdown_box() {
    chat_compose_cases("bold");
}

/// Ctrl+I (Cmd+I) in every text box with Write / Preview wraps the selection in * and
/// unwraps it again, apart from bold's marks; the preview shows it in italics, and stars
/// between words stay text.
#[test]
fn ctrl_i_wraps_the_selection_in_italic_marks_in_every_markdown_box() {
    chat_compose_cases("italic");
}

/// Ctrl+K (Cmd+K) in every text box with Write / Preview makes the selected text a Markdown
/// link with its address selected to type over, or a selected address a link to it; the
/// preview shows a link opening a new tab; only web addresses become links.
#[test]
fn ctrl_k_makes_the_selection_a_markdown_link() {
    chat_compose_cases("link");
}

/// Pasting a web address over selected text in a box with Write / Preview makes the text a
/// link to it, with the browser's undo; any other paste is the browser's own.
#[test]
fn pasting_a_url_over_selected_text_makes_a_link() {
    chat_compose_cases("paste");
}

/// Runs one section of the plan suggestions' cases (tests/plan_suggest.test.cjs) in node,
/// which loads ui/plan-text.js, ui/models.js and ui/plan-suggest.js as the page does, on a
/// small fake page.
fn plan_suggest_cases(section: &str) {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_suggest.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the plan suggestions' tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// After @ where a step's who-runs-it goes, the suggestions are the peers (online ones
/// first), the folders the connected ones share with you, @workiq and @me, after # the
/// squads (#any also in each folder), each saying whether it is online; only those the
/// step's kind takes (a sign-off a person, a pull request a folder, online, pause and
/// offline a peer), narrowed by what is typed. Other kinds of suggestions (issues, option
/// values, step names) plug into the same list by what the tokenizer says is typed.
#[test]
fn typing_a_target_in_a_plan_suggests_the_peers_their_folders_and_the_squads() {
    plan_suggest_cases("choices");
}

/// The suggestions follow the ARIA combobox pattern: the text box is the combobox, the list
/// its listbox, the active choice its aria-activedescendant, their number said to screen
/// readers. Up and Down move, Enter or Tab inserts (and neither runs the plan, starts a
/// line or moves the focus), Esc closes the list but not the dialog, a click picks; the
/// choice is typed with the browser's editing, so undo takes it back; keys are left alone
/// while an IME composes; the list sits under the line being typed and closes when the
/// caret or the focus leaves; in the composer it is on only in Plan mode.
#[test]
fn plan_suggestions_take_up_down_enter_tab_and_esc_as_a_combobox_and_keep_undo() {
    plan_suggest_cases("keys");
}

/// The page loads the suggestions after the tokenizer and reaches them only once they
/// loaded, in the composer and the plan editor's Text view, from the peers, folders,
/// squads, issues of plans in Tasks, skills and models it knows (a step's folder as the plan
/// builder finds it); without the script or the tokenizer, or when the list fails, the text
/// box takes its keys as before; the list's colors meet WCAG AA in the light and dark
/// themes and the active choice is marked by more than its color.
#[test]
fn plan_suggestions_come_from_the_page_and_leave_a_plain_text_box_without_them() {
    plan_suggest_cases("page");
}

/// After # in issue= or track:, the suggestions are the issues of the plans in Tasks, the
/// newest plan first (its issue, then its steps'), each with its title as GitHub said it
/// or as the tracker titles it (the run's title, the step's text, "Sign-off: …", "Pull
/// request"), #N in the plan's repository and owner/repo#N in another, narrowed by the
/// number, the repository or words of the title; Enter or Tab inserts one, undo takes it
/// back.
#[test]
fn typing_an_issue_in_a_plan_suggests_the_issues_of_the_plans_in_tasks_with_their_titles() {
    plan_suggest_cases("issues");
}

/// After a known option key's =, the suggestions are its values for the step's target:
/// verify= the checks and mcp= the MCP servers of the folder it runs in, skill= and skills=
/// your skills, model= the models its peers let it pick for its provider, effort= the
/// levels they allow for the step's (or the plan's) model; not those the list has already.
/// A list's value is inserted without a space, so a comma may follow.
#[test]
fn typing_an_option_value_in_a_plan_suggests_the_folders_checks_skills_models_and_efforts() {
    plan_suggest_cases("values");
}

/// In after (and after each comma) the suggestions are the plan's other steps not listed
/// yet, each with who runs it and what it does; after apply= the steps with work to start
/// from that the step runs after, or for a @workiq step the earlier ones that can propose
/// changes, as the plan check takes them.
#[test]
fn typing_after_or_apply_in_a_plan_suggests_the_plans_step_names() {
    plan_suggest_cases("steps");
}

/// Typing a word in a step's options suggests the option keys that step takes, filtered by
/// what is typed and by its kind (a pr step only a pull request's keys, a sign-off no
/// model's) and leaving out those it has; at the start of a line a new step and the header
/// lines the plan may still have; after a step's name (and its after list) the step kinds.
/// Each choice says what it means, in words shared with the plan check's (GRAMMAR's
/// meanings), and choosing a key inserts key= and opens its values.
#[test]
fn typing_in_a_plan_suggests_option_keys_header_lines_and_step_kinds_with_their_meaning() {
    plan_suggest_cases("grammar");
}

/// Ctrl+Space opens the suggestions at the caret, even with nothing typed yet (where they
/// don't open by themselves), and says so when there are none; the box names the key in
/// aria-keyshortcuts, keeping the others, only while it suggests. With Shift, Alt or Meta,
/// or during IME composition, the key is left to the browser.
#[test]
fn ctrl_space_opens_the_plan_suggestions_at_the_caret() {
    plan_suggest_cases("ctrlspace");
}

#[test]
fn chat_page_keeps_private_audiences_fixed_and_blocks_unavailable_recipients() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/chat_audience.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the chat audience tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

#[test]
fn the_feed_removes_ignored_refusals_but_keeps_allowlisted_ones_without_buttons() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/feed_refusals.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the feed refusal tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The feed's notices link the GitHub issues, pull requests and evidence runs they name, in
/// short (and link nothing else), cut long text with Show more, and filter messages and
/// activity; a public message's avatar is its sender's, and a name that isn't the one it was
/// allowlisted as says so (tests/feed_notices.test.cjs, run in node).
#[test]
fn feed_notices_link_github_and_runs_cut_long_text_and_filter() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/feed_notices.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the feed notice tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Each agent, digital worker, squad and factory agent has an avatar of its own, drawn from its
/// key: the same every time, mirrored, two near hues, its shape from its kind; this agent's is
/// also the tab's icon (tests/avatars.test.cjs, run in node).
#[test]
fn avatars_are_unique_per_key_and_shaped_by_kind() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/avatars.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the avatar tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The Documents view (#1040) lists a shared design package's documents, README first,
/// and serves them only inside the documents sandbox: an opaque origin (no
/// allow-same-origin) with no network, under its own content security policy. The page
/// that asked gets their paths, never their text; in the sandbox's page the text is inert
/// JSON data, so markup in a document can't end its element. The reader's files come from
/// /docs-sandbox/ under the same policy, and nothing else does.
#[tokio::test]
async fn the_documents_view_lists_a_design_packages_documents_and_serves_them_in_the_sandbox() {
    let home = tempfile::tempdir().unwrap();
    let app = tempfile::tempdir().unwrap();
    proofkin::spec::init(app.path(), "Wishlist", false).unwrap();
    proofkin::design::init(app.path(), "Wishlist", false).unwrap();
    std::fs::write(
        app.path().join("README.md"),
        "# Wishlist\n\n</script><script>steal()</script><img src=x onerror=steal()>\n",
    )
    .unwrap();
    let empty = tempfile::tempdir().unwrap();
    std::fs::write(empty.path().join("notes.txt"), "not a document").unwrap();
    let mut shares = ShareStore::with_data(home.path().join("data"));
    for (name, path) in [("app", app.path()), ("empty", empty.path())] {
        shares
            .add_with(name, path, Access::ReadOnly, Default::default(), false)
            .unwrap();
    }
    let mut config = AgentConfig::new("solo", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.shares = shares;
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile: Profile::open_in(home.path(), "solo").unwrap(),
        network: Network::Local,
        serving: true,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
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
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();
    let host = format!("127.0.0.1:{port}");

    let share = r#"{"share":"app"}"#;
    let anonymous = request(port, "POST", "/api/documents", &host, None, Some(share)).await;
    assert_eq!(anonymous.status, 401, "opening documents needs the token");
    let made = request(
        port,
        "POST",
        "/api/documents",
        &host,
        Some(token),
        Some(share),
    )
    .await;
    assert_eq!(made.status, 200, "{}", made.body);
    let answer = made.json();
    assert_eq!(answer["source"], "shared folder app");
    let paths: Vec<&str> = answer["documents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p.as_str().unwrap())
        .collect();
    assert_eq!(paths[0], "README.md", "{paths:?}");
    assert_eq!(paths[1], "spec/SPEC.md", "{paths:?}");
    for path in [
        "design/architecture.md",
        "design/workflows.md",
        "design/threat-model.md",
        "design/adr/ADR-0001-cursor-paging.md",
        "review/leadership.md",
    ] {
        assert!(paths.contains(&path), "{path} in {paths:?}");
    }
    assert!(
        !paths.iter().any(|p| p.starts_with("prototype/")),
        "{paths:?}"
    );
    // Their text reaches only the sandbox.
    assert!(!made.body.contains("steal()"), "{}", made.body);
    assert!(!made.body.contains("Member"), "{}", made.body);

    let url = answer["url"].as_str().unwrap().to_owned();
    assert!(url.starts_with("/preview/") && url.ends_with('/'), "{url}");
    let page = request(port, "GET", &url, &host, None, None).await;
    assert_eq!(page.status, 200);
    let policy = proofkin::docs::DOCS_CSP.to_ascii_lowercase();
    let policy_of = |headers: &str| {
        headers
            .lines()
            .find_map(|l| l.strip_prefix("content-security-policy: "))
            .map(|p| p.trim().to_owned())
    };
    assert_eq!(
        policy_of(&page.headers),
        Some(policy.clone()),
        "{}",
        page.headers
    );
    for directive in [
        "sandbox allow-scripts;",
        "default-src 'none'",
        "connect-src 'none'",
        "form-action 'none'",
        "frame-src 'none'",
    ] {
        assert!(page.headers.contains(directive), "{directive}");
    }
    assert!(!page.headers.contains("allow-same-origin"));
    assert!(page.headers.contains("x-content-type-options: nosniff"));
    // The documents are data, and the only scripts are the reader's.
    assert!(
        page.body
            .contains(r#"<script type="application/json" id="docs-data">"#)
    );
    assert_eq!(page.body.matches("<script").count(), 4, "{}", page.body);
    for script in ["markdown.js", "mermaid.min.js", "docs-reader.js"] {
        assert!(
            page.body.contains(&format!(
                r#"<script src="/docs-sandbox/{script}" defer></script>"#
            )),
            "{script}"
        );
    }
    assert!(!page.body.contains("<script>steal()"));
    assert!(!page.body.contains("<img src=x"));
    assert!(
        page.body
            .contains(r"\u003c/script\u003e\u003cscript\u003esteal()")
    );
    assert!(
        page.body.contains("M[Member]:::actor"),
        "Mermaid source as data"
    );

    for (file, kind) in [
        ("docs-reader.js", "text/javascript"),
        ("markdown.js", "text/javascript"),
        ("mermaid.min.js", "text/javascript"),
        ("docs-reader.css", "text/css"),
    ] {
        let served = request(
            port,
            "GET",
            &format!("/docs-sandbox/{file}"),
            &host,
            None,
            None,
        )
        .await;
        assert_eq!(served.status, 200, "{file}");
        assert_eq!(policy_of(&served.headers), Some(policy.clone()), "{file}");
        assert!(
            served.headers.contains(&format!("content-type: {kind}")),
            "{file}"
        );
    }
    let reader = request(
        port,
        "GET",
        "/docs-sandbox/docs-reader.js",
        &host,
        None,
        None,
    )
    .await;
    assert!(reader.body.contains(r#"securityLevel: "strict""#));
    for file in ["app.js", "..%2Fapp.js", "index.html"] {
        let other = request(
            port,
            "GET",
            &format!("/docs-sandbox/{file}"),
            &host,
            None,
            None,
        )
        .await;
        assert_eq!(other.status, 404, "{file}");
    }

    // The page shows the sandbox in a frame that is sandboxed as well.
    let index = request(port, "GET", "/", &host, None, None).await.body;
    let start = index.find(r#"<iframe id="docs-frame""#).expect("the frame");
    let frame = &index[start..start + index[start..].find('>').unwrap()];
    assert!(frame.contains(r#"sandbox="allow-scripts""#), "{frame}");
    assert!(frame.contains(r#"referrerpolicy="no-referrer""#), "{frame}");
    assert!(!frame.contains("allow-same-origin"), "{frame}");

    // What it can't show, it says.
    for (body, error) in [
        (r#"{"share":"empty"}"#, proofkin::docs::NONE_HERE.to_owned()),
        (
            r#"{"share":"nope"}"#,
            "this agent shares no folder 'nope'".to_owned(),
        ),
        (r#"{"run":"nope"}"#, "there is no run nope".to_owned()),
        (r#"{"run":"../data"}"#, "invalid run".to_owned()),
        (
            r#"{"project":"nope"}"#,
            "there is no project nope: create it with proofkin project create or in Settings"
                .to_owned(),
        ),
        (
            "{}",
            "give a run, a shared folder, a linked repository with a branch or pull request, \
             or a project"
                .to_owned(),
        ),
    ] {
        let refused = request(
            port,
            "POST",
            "/api/documents",
            &host,
            Some(token),
            Some(body),
        )
        .await;
        assert_eq!(refused.status, 400, "{body}: {}", refused.body);
        assert_eq!(refused.json()["error"], error, "{body}");
    }
    let unlinked = request(
        port,
        "POST",
        "/api/documents",
        &host,
        Some(token),
        Some(r#"{"repo":"nope","pull":12}"#),
    )
    .await;
    assert!(unlinked.status >= 400, "{}", unlinked.body);
    agent.shutdown().await;
}

/// Each Mermaid block of a document becomes a diagram (title, a description and its source
/// for screen readers, Open large, Copy SVG and Copy Mermaid source), and a block that
/// doesn't parse shows its error and its source; Mermaid runs with securityLevel strict.
/// Script in a document or a diagram can't reach the page or the network: markup stays
/// text, links become text, the diagram's SVG loses scripts, handlers, frames and links
/// out, and the reader's code has no request, message or other window to use. The cases
/// (tests/docs_reader.test.cjs) run in node with a stub renderer, on the fake page.
#[test]
fn the_documents_reader_draws_mermaid_blocks_and_keeps_their_script_in_the_sandbox() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/docs_reader.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Documents view's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A model's review of the documents (#1041): POST /api/documents answers whether the
/// folder has review/ai-review.md and its findings (id, severity, the document and section,
/// the suggestion, whether the product should change, the line the improve-docs playbook
/// names it by, and the checks of its document), as text; the sandbox gets them as data,
/// beside the documents. A folder without a review has no findings.
#[tokio::test]
async fn the_documents_view_answers_the_reviews_findings_with_their_documents() {
    let home = tempfile::tempdir().unwrap();
    let app = tempfile::tempdir().unwrap();
    proofkin::spec::init(app.path(), "Wishlist", false).unwrap();
    proofkin::design::init(app.path(), "Wishlist", false).unwrap();
    let plain = tempfile::tempdir().unwrap();
    std::fs::write(plain.path().join("README.md"), "# Notes\n").unwrap();
    let mut shares = ShareStore::with_data(home.path().join("data"));
    for (name, path) in [("app", app.path()), ("plain", plain.path())] {
        shares
            .add_with(name, path, Access::ReadOnly, Default::default(), false)
            .unwrap();
    }
    let mut config = AgentConfig::new("solo", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.shares = shares;
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile: Profile::open_in(home.path(), "solo").unwrap(),
        network: Network::Local,
        serving: true,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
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
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();
    let host = format!("127.0.0.1:{port}");
    let open = |body: &'static str| {
        let host = host.clone();
        async move {
            request(
                port,
                "POST",
                "/api/documents",
                &host,
                Some(token),
                Some(body),
            )
            .await
        }
    };

    let made = open(r#"{"share":"app"}"#).await;
    assert_eq!(made.status, 200, "{}", made.body);
    let answer = made.json();
    assert_eq!(answer["review"], true);
    assert!(
        answer["documents"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("review/ai-review.md"))
    );
    let findings = answer["findings"].as_array().unwrap();
    let summary: Vec<(&str, &str, &str)> = findings
        .iter()
        .map(|f| {
            (
                f["id"].as_str().unwrap(),
                f["severity"].as_str().unwrap(),
                f["document"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            ("F1", "inconsistent", "design/architecture.md"),
            ("F2", "unclear", "design/workflows.md"),
            ("F3", "missing", "spec/SPEC.md"),
        ]
    );
    let f1 = &findings[0];
    assert_eq!(f1["place"], "Components");
    assert_eq!(f1["product"], false);
    assert_eq!(f1["checks"], serde_json::json!(["design:arch"]));
    assert!(!f1["suggestion"].as_str().unwrap().is_empty());
    assert!(
        f1["named"]
            .as_str()
            .unwrap()
            .starts_with("F1 (inconsistent, design/architecture.md › Components): "),
        "{}",
        f1["named"]
    );
    assert_eq!(findings[2]["product"], true);
    assert_eq!(findings[2]["checks"], serde_json::json!(["spec:spec"]));

    // In the sandbox they are data beside the documents, never markup.
    let url = answer["url"].as_str().unwrap().to_owned();
    let page = request(port, "GET", &url, &host, None, None).await;
    assert_eq!(page.status, 200);
    let data_start = page
        .body
        .find(r#"<script type="application/json" id="docs-data">"#)
        .unwrap();
    let data = &page.body[data_start..];
    let data = &data[data.find('>').unwrap() + 1..data.find("</script>").unwrap()];
    let data: serde_json::Value = serde_json::from_str(data).unwrap();
    assert_eq!(data["review"], "review/ai-review.md");
    assert_eq!(data["findings"].as_array().unwrap().len(), 3);
    assert_eq!(data["findings"][0]["id"], "F1");

    // A folder without a review: nothing to pick.
    let plain = open(r#"{"share":"plain"}"#).await;
    assert_eq!(plain.status, 200, "{}", plain.body);
    assert_eq!(plain.json()["review"], false);
    assert_eq!(plain.json()["findings"], serde_json::json!([]));
    agent.shutdown().await;
}

/// The review's findings show beside their documents in the sandboxed reader (how many in
/// the tree, each with its severity, where it is, its suggestion and a way to its section;
/// on the review itself all of them, each opening its document), and the page lists them to
/// pick: Improve with none picked says so and opens nothing; the picked ones fill in the
/// improve-docs playbook (in plan mode, named one by one, with the checks of their
/// documents and the folder they came from); Review with a model fills in review-docs with
/// the documents chosen. The cases (tests/docs_findings.test.cjs) run in node on the fake
/// page with app.js's own playbook fill step.
#[test]
fn the_review_findings_show_beside_their_documents_and_the_picked_ones_fill_in_improve() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/docs_findings.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Documents view's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Task and step text shows as Markdown: backticks become code, lists and blank-line
/// paragraphs become list items and paragraphs, and markup in the text stays text. The
/// cases (tests/markdown.test.cjs) run in node, which loads ui/markdown.js as the page does.
#[test]
fn task_text_shows_as_markdown_and_markup_stays_text() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/markdown.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Markdown tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The Run task form and the plan builder offer what a worker lets peers pick: the
/// models it allows, else all its account offers (by name only when it lists none), what
/// several allow together, and the reasoning levels it allows that the model supports,
/// with its defaults as the model takes them. The squad dialog and card say what a peer
/// takes as a squad member, or why it takes no steps (it only delegates, or shares no
/// folder). The chat composer keeps explicit picks and previews the current question without
/// replacing the dropdowns or emptying the preview while it checks. Peer updates refresh the
/// preview only if the set of context sources changes. The cases (tests/models.test.cjs) run
/// in node, which loads ui/models.js as the page does.
#[test]
fn task_forms_offer_the_models_and_levels_the_worker_allows() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/models.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the model list tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The GitHub card says where each task branch's work is and offers what fits it: only
/// Delete branch when deleting it loses nothing (its work on the repository's branch, or a
/// pull request merged it as it is), so nothing is left to review; Review changes and
/// Delete branch once its pull request or its issues are closed, which don't make it safe:
/// the confirmation says what would be lost; and Open PR while there is work to merge.
/// Review changes reads the diff into its files' lines by the hunks' counts. The cases
/// (tests/branches.test.cjs) run in node, which loads ui/branches.js as the page does.
#[test]
fn task_branches_say_whether_deleting_them_loses_work() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/branches.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the task branch tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

#[test]
fn the_signoff_card_lists_work_and_renders_the_patch_as_text() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/signoff_changes.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the sign-off changes tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

#[test]
fn step_cards_offer_the_right_retry_or_link_to_the_resumed_run() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/step_retry.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the step retry tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A pull request step's card offers **Address review comments** while its handling of the
/// review threads doesn't go on by itself (#1388), beside its other action, and the button
/// asks the step through `POST /api/pr/address-reviews`, saying "Asking…" meanwhile, the
/// server's answer as a toast and its refusal inline. The cases
/// (tests/address_reviews.test.cjs) run in node on ui/app.js's own functions.
#[test]
fn the_pull_request_card_offers_address_review_comments_while_its_review_handling_stopped() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/address_reviews.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Address review comments tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A pull request step's card offers **Try the merge again** only while the boss left its
/// merge to its owner, and the button asks the boss through `POST /api/pr/merge`, saying
/// "Merging…" meanwhile and the server's refusal inline (#1132). The cases
/// (tests/merge_retry.test.cjs) run in node on ui/app.js's own functions.
#[test]
fn try_the_merge_again_shows_only_on_a_merge_left_to_its_owner() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/merge_retry.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the merge retry tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// `proofkin pr merge <number|url> --profile boss` asks the profile's running web UI, where
/// its plans run, to try again a merge the boss left to its owner (#1132); with none running
/// it fails and says how to start one.
#[test]
fn proofkin_pr_merge_needs_the_running_web_ui_of_the_profile() {
    let home = tempfile::tempdir().unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
        .args(["pr", "merge", "7", "--profile", "boss"])
        .env("PROOFKIN_HOME", home.path())
        .env("PROOFKIN_SECRET_STORE", "file")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(
        stderr.contains("no web UI of 'boss' is running")
            && stderr.contains("to ask the boss to try a merge again"),
        "{stderr}"
    );
}

/// A running pull request step's card says what its pull request still needs approved and
/// by whom (#1126): the approvals required and given, each code-owned path's owners or who
/// approved it, when they were asked (a time titled with its stamp), stale approvals, the
/// last push, who couldn't be asked and what couldn't be read, or GitHub's decision. The
/// cases (tests/approvals.test.cjs) run in node on ui/app.js's own functions.
#[test]
fn the_pull_request_card_shows_what_it_still_needs_approved_and_by_whom() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/approvals.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the approvals line tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// `proofkin pr approvals <number|url> --profile boss` asks the profile's running web UI,
/// where its plans run, what a pull request still needs approved (#1126); with none running
/// it fails and says how to start one.
#[test]
fn proofkin_pr_approvals_needs_the_running_web_ui_of_the_profile() {
    let home = tempfile::tempdir().unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
        .args(["pr", "approvals", "7", "--profile", "boss"])
        .env("PROOFKIN_HOME", home.path())
        .env("PROOFKIN_SECRET_STORE", "file")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(
        stderr.contains("no web UI of 'boss' is running")
            && stderr.contains("to show a pull request's approvals"),
        "{stderr}"
    );
}

/// The Resume… dialog lists what resuming a stopped run reuses and what runs, each with why,
/// as each failed step goes on: run again where it ran or on another folder, or its work sent
/// back, so that the steps it builds on and the steps after them run again. It asks for just
/// that, with a note only when work is sent back. A plan's card offers Resume… once its run
/// ended with a step failed, cancelled or not run. While a run resuming it goes, the card
/// says so; then it links that run. The evidence run offers Resume…, or says why the run
/// can't be resumed (a team run led for a peer's team step is that peer's to resume). The
/// cases (tests/resume.test.cjs) run in node, which loads ui/resume.js as the page does.
#[test]
fn the_resume_dialog_lists_what_it_reuses_and_runs_as_each_failed_step_goes_on() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/resume.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Resume… dialog's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A stopped run offers Resume… on its plan's card in Tasks and in its evidence run, whose
/// line also links the run it resumes and the runs that resume it. The dialog lists what
/// resuming reuses and runs, then each failed step's choice and a note, labelled above and
/// hinted below. It closes with Escape and Cancel, shows a refusal in the server's words, and
/// starts the run through POST /api/runs/{id}/resume, its button saying so meanwhile.
#[tokio::test]
async fn a_stopped_run_offers_resume_on_its_card_and_evidence_run_through_a_dialog() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, _) = solo_ui(home.path()).await;
    let host = format!("127.0.0.1:{port}");
    let page = request(port, "GET", "/", &host, None, None).await.body;
    let at = |needle: &str| page.find(needle).expect(needle);
    let start = at(r#"<dialog id="resume-dialog""#);
    let dialog = &page[start..start + page[start..].find("</dialog>").unwrap()];
    for words in [
        r#"<div class="resume-lists" id="resume-lists" aria-live="polite"></div>"#,
        r#"<div class="resume-failed" id="resume-failed"></div>"#,
        r#"<span>Note <span class="muted">(optional)</span></span>"#,
        r#"<textarea id="resume-note" rows="3" maxlength="4000""#,
        r#"<span class="muted small" id="resume-note-hint">Told to the steps done again"#,
        r#"<p class="form-error" id="resume-error" role="alert"></p>"#,
        r#"<button type="button" class="btn" id="resume-cancel">Cancel</button>"#,
        r#"<button type="submit" class="btn primary" id="resume-submit">Resume run</button>"#,
    ] {
        assert!(dialog.contains(words), "{words}: {dialog}");
    }
    let before = |a: &str, b: &str| dialog.find(a).unwrap() < dialog.find(b).unwrap();
    assert!(before("<span>Note", "<textarea") && before("<textarea", r#"id="resume-note-hint""#));
    assert!(before("resume-cancel", "resume-submit"));
    let start = at(r#"<dialog id="run-dialog""#);
    let run = &page[start..start + page[start..].find("</dialog>").unwrap()];
    assert!(
        run.contains(r#"<p id="run-resume" class="run-resume" hidden></p>"#),
        "{run}"
    );
    // An element the script looks up that isn't on the page stops it: the dialog's are in
    // it, the evidence run's line in that dialog.
    let js = request(port, "GET", "/resume.js", &host, None, None)
        .await
        .body;
    let ids = regex::Regex::new(r##""#([\w-]+)"##)
        .unwrap()
        .captures_iter(&js)
        .map(|c| c[1].to_owned())
        .collect::<std::collections::BTreeSet<_>>();
    assert!(ids.len() >= 12, "{ids:?}");
    for id in &ids {
        let there = match id.as_str() {
            "run-resume" => run,
            id if id.starts_with("resume-") => dialog,
            _ => page.as_str(),
        };
        assert!(
            there.contains(&format!(r#"id="{id}""#)),
            "#{id} isn't where the script looks for it"
        );
    }
    let app = request(port, "GET", "/app.js", &host, None, None)
        .await
        .body;
    let guarded = regex::Regex::new(r"for \(const id of \[([^\]]+)\]\) guardDialog")
        .unwrap()
        .captures(&app)
        .expect("app.js guards its dialogs")[1]
        .to_owned();
    assert!(guarded.contains("\"#resume-dialog\""), "{guarded}");
    assert!(
        js.contains(r##"$("#resume-cancel").addEventListener("click", () => dialog.close());"##),
        "Cancel doesn't close the dialog"
    );
    // The card offers it and links the runs, the evidence run says it, and the page sets
    // the dialog up.
    for wired in [
        "planResumeParts(",
        "resumeCardLine(resume)",
        "renderRunResume(id, run);",
        "initResumeDialog();",
    ] {
        assert!(app.contains(wired), "{wired}");
    }
    // It starts the run, saying so meanwhile; a refusal shows in the server's words.
    for words in [
        r#"api(`/api/runs/${encodeURIComponent(run)}/resume`, { method: "POST""#,
        r#"button.textContent = "Resuming…";"#,
        r##"$("#resume-error").textContent = err.message;"##,
    ] {
        assert!(js.contains(words), "{words}");
    }
    agent.shutdown().await;
}

/// The page words Microsoft 365 content plainly: a label Work IQ gave no information for
/// reads "no label information", never the internal `unknown` (in a run's counts and sources
/// and an import's result); a `@workiq` step's task reads as Microsoft 365 Copilot's (or its
/// agent's) through Work IQ, not a provider's; a topic imported from Microsoft 365 shows its
/// labels and who it may go to in the Knowledge list; and a route's error shows as a
/// sentence. The cases (tests/m365.test.cjs) run in node, which loads ui/m365.js as the page
/// does.
#[test]
fn the_page_words_microsoft_365_labels_and_work_iq_steps_plainly() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/m365.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Microsoft 365 wording tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The agent factory's Deployments tab says why it can't deploy before anything is sent:
/// with no folder to offer and a release that names none, it says to share one and Deploy is
/// disabled; with folders offered, none ticked and a release that names none, it refuses
/// before it sends; its hint says where a deployment works (the folders ticked, else those
/// its release names); and the route's refusal shows in its words. Evaluate shows how the
/// last evaluation ended until another starts, with the way to its report, and approving a
/// release there redraws Deployments at once. The cases (tests/factory.test.cjs) run in
/// node, which loads ui/factory.js as the page does, on a fake page.
#[test]
fn the_deploy_form_says_why_it_cant_deploy_before_it_sends() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/factory.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the agent factory's page tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Runs the factory's actual views in the Node page harness, including both Configure
/// modes, the import and confirmation dialogs, and light and dark text colors.
#[test]
fn factory_views_have_accessible_names_roles_focus_and_text_contrast() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/factory.test.cjs");
    let out = std::process::Command::new("node")
        .arg(cases)
        .arg("--accessibility")
        .output()
        .expect("node must be installed to run the agent factory's page tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The Agent factory card keeps its title on one line, with New agent (primary) and From
/// peers (with its count) on a row under it. Each agent is one button that opens it, named by
/// its name and state, with no separate Open; its line says only what needs attention (a
/// failed evaluation, blueprint errors) or, when all is well, its release and recommended
/// model, never "No problems". Retired agents are collapsed under Retired (N), after the
/// others, and a redraw or a closed dialog keeps focus on the agent it was on, opening Retired
/// if it went there. The cases (tests/factory.test.cjs --list) run in node on a fake page.
#[test]
fn the_factory_list_opens_each_agent_with_one_button_and_says_what_needs_attention() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/factory.test.cjs");
    let out = std::process::Command::new("node")
        .arg(cases)
        .arg("--list")
        .output()
        .expect("node must be installed to run the agent factory's page tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The Agent factory's From peers opens Agents from peers: Published to you keeps what peers
/// publish (what each is for, the access it asks, its evaluation on its publisher's accounts,
/// Import after its report choice), and Shared by you lists your agents published to peers,
/// with their releases and to whom, each with Change sharing, which opens it at Share. The
/// empty states say how an agent gets there (a peer chooses Share on it while connected) and
/// how to share yours. The keyboard starts at Close, and a redraw keeps focus on the agent
/// it was on. The cases (tests/factory.test.cjs --catalog) run in node on a fake page.
#[test]
fn agents_from_peers_lists_what_peers_publish_and_what_you_share() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/factory.test.cjs");
    let out = std::process::Command::new("node")
        .arg(cases)
        .arg("--catalog")
        .output()
        .expect("node must be installed to run the agent factory's page tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The pasted link must be for this agent. The browser then exchanges it and stores the
/// session only; a rejected link leaves an existing sign-in alone (tests/link.test.cjs).
#[test]
fn the_page_exchanges_only_this_agents_link_and_stores_the_session() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/link.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the UI link and session tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Connected peers distinguishes busy and off-slot work, colors waits on GitHub or its
/// team apart from waits for its owner, and shows your task progress.
#[test]
fn peer_badges_show_work_waiting_outside_task_slots() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("peer-load.test.cjs"))
        .arg(root.join("ui").join("app.js"))
        .output()
        .expect("node must be installed to run the peer badge tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A peer card's machine line shows the processors, memory and disk space its agent
/// reports, every number in its tooltip, and says when an older agent reported none.
#[test]
fn peer_cards_show_machine_resources_or_that_none_are_reported() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("machine-resources.test.cjs"))
        .arg(root.join("ui").join("app.js"))
        .output()
        .expect("node must be installed to run the machine resources tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The connected peers list groups peers by machine, older agents last: each machine shows
/// its CPU, memory available out of total, disk free, tasks out of its budget (the one its
/// agents report, or the sum of their slots), checks out of its check slots, and a warning
/// chip for each floor or ceiling it crosses (tests/machine-groups.test.cjs, run in node).
#[test]
fn peers_are_grouped_by_machine_with_its_resources_budget_and_warnings() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("machine-groups.test.cjs"))
        .arg(root.join("ui").join("app.js"))
        .output()
        .expect("node must be installed to run the machine group tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Each machine under Peers shows its last hour of CPU, memory and disk as small charts
/// (a bar per two minutes, a gap where no sample fell, the range in words), what each check
/// typically costs each of its peers by folder, and its older peers with the release to
/// upgrade to, as text only (tests/machine-charts.test.cjs, run in node; issue #1112).
#[test]
fn machine_groups_show_the_hours_charts_check_costs_and_upgrade_notes() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("machine-charts.test.cjs"))
        .arg(root.join("ui").join("app.js"))
        .output()
        .expect("node must be installed to run the machine chart tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Each machine under Peers shows the boss's capacity proposal for each of its peers (#1114):
/// what it suggests, the evidence it saw, the limits it changes, when, and whether it was
/// applied within the owner's ranges, sent to the owner or not sent, as text only
/// (tests/capacity-proposal.test.cjs, run in node).
#[test]
fn the_machine_card_shows_the_bosss_capacity_proposal_with_its_evidence() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("capacity-proposal.test.cjs"))
        .arg(root.join("ui").join("app.js"))
        .output()
        .expect("node must be installed to run the capacity proposal tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A connected peer whose folder's Rust toolchain will fail its Cargo checks shows a warning
/// chip for that folder in its words ("app: Rust 1.93.1, needs 1.94: its clippy and test
/// checks will fail"), as text, with where its owner finds the fix; a peer that reports none
/// shows nothing (tests/peer-toolchain.test.cjs, run in node).
#[test]
fn a_peer_whose_rust_will_fail_a_folders_checks_shows_a_warning_chip() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("peer-toolchain.test.cjs"))
        .arg(root.join("ui").join("app.js"))
        .output()
        .expect("node must be installed to run the peer toolchain tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// #1205: a connected peer whose folder's repository GitHub refuses its account (SAML single
/// sign-on with the authorization link, an IP allow list) shows a warning chip for that folder
/// in the words its agent sent, as text, with where its owner checks again; a peer that
/// reports none shows nothing (tests/peer-github.test.cjs, run in node).
#[test]
fn a_peer_whose_repository_github_refuses_shows_what_to_do_in_a_warning_chip() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("peer-github.test.cjs"))
        .arg(root.join("ui").join("app.js"))
        .output()
        .expect("node must be installed to run the peer GitHub tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The Machine limits dialog shows the limits a controlled peer reports exactly, sends them
/// back with each empty field at its default, and names a field that is wrong (a ceiling
/// outside 1 to 100%, a budget under one task) without sending anything
/// (tests/peer-limits.test.cjs, run in node).
#[test]
fn the_machine_limits_dialog_shows_and_sends_a_peers_limits_and_names_a_wrong_field() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("peer-limits.test.cjs"))
        .arg(root.join("ui").join("app.js"))
        .output()
        .expect("node must be installed to run the machine limits dialog tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

#[test]
fn peer_cards_offer_upgrades_only_to_older_peers_that_support_and_allow_them() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("peer-upgrade.test.cjs"))
        .arg(root.join("ui").join("app.js"))
        .output()
        .expect("node must be installed to run the peer upgrade card tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A peer card says how long its upgrade request waited and, while the peer drains, how many
/// of this boss's steps it has left; Upgrade now, offered only with control permission, asks
/// first and then asks the peer to upgrade now (tests/peer-upgrade-drain.test.cjs).
#[test]
fn peer_cards_say_how_long_an_upgrade_waited_and_offer_upgrade_now_with_control() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("peer-upgrade-drain.test.cjs"))
        .arg(root.join("ui").join("app.js"))
        .output()
        .expect("node must be installed to run the peer upgrade card tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A connected peer's card is compact: its name, how busy it is and its version. Details (a
/// button with aria-expanded and aria-controls) shows its endpoint id, providers, machine,
/// upgrade hints and buttons, keeps focus as the list redraws, and leaves the other cards
/// compact (tests/peer-compact.test.cjs, run in node on ui/index.html's peers card).
#[test]
fn a_compact_peer_card_shows_its_details_when_expanded() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("peer-compact.test.cjs"))
        .output()
        .expect("node must be installed to run the compact peer card tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Runs one section of the page layout's cases (tests/layout.test.cjs) in node, on ui/layout.js.
fn layout_cases(section: &str) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("layout.test.cjs"))
        .arg(section)
        .output()
        .expect("node must be installed to run the page layout tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The side panes collapse to their rails and expand, any pane is maximized (one at a time, a
/// collapsed one expanding to fill the page), and the borders resize within their limits and
/// the room there is; the layout is kept in the browser's storage and read back, broken or
/// out-of-range layouts take the defaults, and Reset forgets it.
#[test]
fn the_side_panes_collapse_maximize_and_resize_and_the_layout_is_kept_until_reset() {
    layout_cases("state");
}

/// On ui/index.html's own layout: the kept layout comes back; each pane and card has a button
/// with aria-expanded, aria-controls and a name, and the borders are separators with their
/// size; clicks, arrow keys, drags and the narrow screen's tabs change, show and keep the
/// layout; Skip to message box shows it; Reset layout clears what was kept.
#[test]
fn the_layout_controls_are_buttons_that_change_show_and_save_the_layout() {
    layout_cases("page");
}

/// Runs one part of the Settings page's cases (tests/settings.test.cjs) in node, on
/// ui/index.html, ui/settings.js and the parts of ui/app.js and the other scripts it shows.
fn settings_cases(part: &str) {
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

/// Each section of the Settings page, in the issue's order, has its heading and link; each
/// setting shows its name, what it does and its value now, and its controls save through the
/// same API as before (keep awake, upgrades, pause, peers, share limits and pull requests,
/// models, merge, Work IQ's budget, the stand-in, workers, hosts, Connect and retention).
#[test]
fn the_settings_page_sections_show_their_settings_and_save_through_the_same_api() {
    settings_cases("sections");
}

/// The header's gear and `#settings/<section>` open the page at that section, with focus on its
/// heading; the search filters settings by name, says how many match, and Escape or a section's
/// link clears it; closing returns to the main page and the gear.
#[test]
fn settings_deep_links_open_their_section_and_search_finds_a_setting() {
    settings_cases("routes");
}

/// The main page keeps the peers, feed, composer and tasks with no configuration cards, and its
/// links to settings (Set up GitHub and the others) each open a section that exists.
#[test]
fn the_main_page_has_no_configuration_cards_and_its_links_open_their_settings() {
    settings_cases("main");
}

/// This agent › Limits (#1107) shows the owner's limits and ranges and a boss's change in
/// effect ("Set by release-boss: tasks at once: 3 (within your range 1 to 4)"), with Reset to
/// my values; it saves only what changed, says "Saving…" while it saves, and shows a wrong
/// value inline in the agent's words.
#[test]
fn the_limits_setting_shows_the_bosss_change_within_the_owners_range_and_resets_it() {
    settings_cases("limits");
}

/// This agent › Pull request reviews (#1127) lists the repositories this agent reviews, for
/// whom and how, and the GitHub account it posts with (never approving); it opts in per
/// repository and allowlisted peer (none checked: off by default) with a skill and model, an
/// agent role or Copilot code review, names what's missing inline, says "Saving…" while it
/// saves, shows the agent's refusal inline keeping what was typed, and Stop asks first.
#[test]
fn the_pull_request_reviews_setting_opts_in_per_repository_and_peer() {
    settings_cases("reviews");
}

/// This agent › Limits (#1114) lists a controlling boss's capacity proposal with its evidence;
/// Apply sends who proposed it and makes it the owner's limits, saying "Applying…" and showing
/// a refusal inline in the agent's words; Dismiss drops it.
#[test]
fn the_limits_setting_offers_the_bosss_capacity_proposal_with_its_evidence_to_apply() {
    settings_cases("proposals");
}

/// Runs one part of the peer review cases (tests/peer-reviews.test.cjs) in node, on
/// ui/app.js's own functions.
fn peer_review_ui_cases(part: &str) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("peer-reviews.test.cjs"))
        .arg(part)
        .output()
        .expect("node must be installed to run the peer review tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A running pull request step's card has a line per peer reviewing it (#1127):
/// "belton-devbox reviewing (claude-opus-5.5, code-review), 3 min", then what it posted
/// (comments or changes requested, never an approval) with a link to its review, a
/// re-review's round, or why it couldn't.
#[test]
fn the_pull_request_card_shows_its_peer_reviewer_and_the_reviews_state() {
    peer_review_ui_cases("card");
}

/// The Peers card badges a peer that reviews pull requests for this agent (#1127), with the
/// repositories, engine, model and GitHub login in its title; other peers have no badge.
#[test]
fn the_peers_card_badges_peers_that_review_pull_requests() {
    peer_review_ui_cases("badge");
}

/// The reviewing peer's audit log shows each review it did for a peer (#1127), in words,
/// with a link to the review when one was posted.
#[test]
fn the_audit_log_shows_each_review_done_for_a_peer() {
    peer_review_ui_cases("audit");
}

/// This agent › Pull request reviews (#1128) adds approving per repository and peer, off by
/// default: ask or auto, with never-approve paths and limits shown only then and wrong limits
/// named inline; the list says how it approves for whom, and Stop approving asks first, then
/// turns approving off while it goes on reviewing.
#[test]
fn the_pull_request_reviews_setting_sets_approving_per_repository_and_peer() {
    settings_cases("approve");
}

/// Issue #1209: in This agent › Pull request reviews, while automatic approvals are forbidden
/// the auto choice is disabled and the form says by what (the agent's refusal shows inline);
/// "Post a comment, not an approval" shows only with auto and is sent as `comment_only`; turning
/// auto on for another person's agent asks first, naming that person's GitHub login (Cancel sends
/// nothing), and sends the confirmation; the list says it comments, never approving.
#[test]
fn the_reviews_form_refuses_forbidden_auto_offers_comment_only_and_confirms_other_people() {
    settings_cases("approve-policy");
}

/// Issue #1198: GitHub and the tracker › Merging is one card with three switches
/// (`role="switch"`, `aria-checked`) named by their setting, each reading out its state and a
/// plain description; they set their setting; the merge queue's is disabled, saying why, while
/// automatic merges are off; Hold all merges says who held them, since when and how many pull
/// requests are ready and waiting, and turning it off asks first.
#[test]
fn the_merging_card_switches_show_their_state_and_set_it() {
    settings_cases("merging");
}

/// Issue #1198: the Merging card lists each held pull request (linked) with its plan, step, who
/// held it and when; Release… asks first, then releases only that one (a refusal inline in the
/// server's words); with none held it says how to hold one.
#[test]
fn the_held_pull_requests_list_shows_each_hold_and_releases_one_after_asking() {
    settings_cases("held");
}

/// Runs one part of the peer approval cases (tests/peer-approvals.test.cjs) in node, on
/// ui/app.js's own functions.
fn peer_approval_ui_cases(part: &str) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("peer-approvals.test.cjs"))
        .arg(part)
        .output()
        .expect("node must be installed to run the peer approval tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A running pull request step's card has a line per approval asked of a peer (#1128):
/// "src/: belton-devbox approves automatically: reviewing, 2 min", then approved with a link,
/// or declined or timed out with the reason, as a warning.
#[test]
fn the_pull_request_card_says_who_approves_what_and_the_state() {
    peer_approval_ui_cases("card");
}

/// The Peers card badges a peer that approves pull requests for this agent (#1128):
/// "approves PRs" automatically, "approves if asked" when its owner decides; a peer that only
/// reviews has none.
#[test]
fn the_peers_card_badges_peers_that_approve_automatically_or_by_asking() {
    peer_approval_ui_cases("badge");
}

/// A peer's request to approve a pull request waits in the owner's Approvals (#1128) with
/// what code checked and a link to it, answered with Approve or Decline, a note optional.
#[test]
fn approval_requests_from_peers_wait_in_approvals_for_approve_or_decline() {
    peer_approval_ui_cases("approvals");
}

/// The approving peer's audit log shows each approval and decline (#1128), in words, with a
/// link to the approving review.
#[test]
fn the_audit_log_shows_each_approval_and_decline_for_a_peer() {
    peer_approval_ui_cases("audit");
}

/// Runs one part of the capacity limits' cases (tests/capacity-limits.test.cjs) in node.
fn capacity_cases(part: &str) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("capacity-limits.test.cjs"))
        .arg(part)
        .output()
        .expect("node must be installed to run the capacity limits tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The node UI tests load ui/app.js through one loader (tests/app-loader.cjs, #1293): a section
/// of the page runs with the helpers it calls from elsewhere in app.js, which no test names, and
/// a fake a test defines after the loader replaces the page's own function.
#[test]
fn a_sliced_app_js_function_calls_helpers_from_outside_its_slice() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("app-loader.test.cjs"))
        .output()
        .expect("node must be installed to run the app.js loader's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The boss's Machine limits… dialog shows each limit with its owner's value and range,
/// refuses a value past it naming the range, and keeps today's form for an older peer.
#[test]
fn the_machine_limits_dialog_shows_the_owners_ranges_and_accepts_only_values_within_them() {
    capacity_cases("dialog");
}

/// A peer's card says "1/3 busy · 2 of 10 queued" and when its queue is full; an older peer's
/// keeps "2 queued"; a grant's scope decides its availability menu and Machine limits….
#[test]
fn a_peer_card_says_how_much_of_its_queue_waits_and_shows_what_its_grant_covers() {
    capacity_cases("card");
}

/// The Allowlist dialog's two toggles say what a control grant covers (availability, limits
/// or both) and send it; an existing grant has both.
#[test]
fn the_allowlist_dialog_scopes_a_control_grant_to_availability_or_limits() {
    capacity_cases("grant");
}

#[test]
fn the_allowlist_dialog_only_offers_peer_permissions_in_change_mode() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("peer-permissions.test.cjs"))
        .arg(root.join("ui"))
        .output()
        .expect("node must be installed to run the peer permissions dialog tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

#[test]
fn peer_and_worker_menus_show_availability_and_confirm_offline_now() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("availability.test.cjs"))
        .arg(root.join("ui").join("app.js"))
        .arg(root.join("ui").join("workers.js"))
        .output()
        .expect("node must be installed to run the availability menu tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

#[test]
fn peer_cards_offer_local_pause_only_for_work_and_keep_resume() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("peer-pause.test.cjs"))
        .arg(root.join("ui").join("app.js"))
        .output()
        .expect("node must be installed to run the peer pause card tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A peer card without control (#1216) says, under its actions, that the peer doesn't let this
/// boss set its availability or its limits, with the command on the peer that allows it, beside
/// the boss's own Pause, whose title says it only stops this boss's new work; a peer with
/// control shows Availability and Machine limits… and no hint; a grant for its limits only (or
/// its availability only) names the one missing (tests/peer-control-hint.test.cjs, run in node
/// on ui/index.html's peers card).
#[test]
fn a_peer_card_says_why_availability_or_machine_limits_are_missing_and_what_pause_does() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("peer-control-hint.test.cjs"))
        .output()
        .expect("node must be installed to run the peer control hint tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

#[test]
fn peer_cards_and_local_settings_show_the_sign_in_service() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("peer-service.test.cjs"))
        .arg(root.join("ui").join("app.js"))
        .output()
        .expect("node must be installed to run the service card tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

#[test]
fn this_agent_shows_the_allowed_web_ui_hosts_each_with_remove() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("ui_hosts.test.cjs"))
        .arg(root.join("ui").join("app.js"))
        .output()
        .expect("node must be installed to run the web UI host tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Runs one section of tests/action_rows.test.cjs in node on ui/app.css (#1116).
fn action_rows_cases(section: &str) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("action_rows.test.cjs"))
        .arg(root.join("ui").join("app.css"))
        .arg(section)
        .output()
        .expect("node must be installed to run the action row tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

#[test]
fn buttons_never_break_inside_a_word_and_list_actions_do_not_shrink() {
    action_rows_cases("stylesheet");
}

#[test]
fn in_a_narrow_pane_remove_host_stays_on_one_line_and_the_host_name_wraps() {
    action_rows_cases("narrow");
}

/// In a narrow pane the Tasks head's actions wrap below its title, buttons whole (#1262).
#[test]
fn in_a_narrow_pane_the_tasks_heads_actions_wrap_below_its_title_with_one_line_labels() {
    action_rows_cases("head");
}

/// The icons' outline never reaches text in an inline SVG; the plan graph's text has none (#1168).
#[test]
fn text_in_an_inline_svg_never_inherits_the_icon_outline() {
    action_rows_cases("svgtext");
}

/// Runs one section of tests/peers_full_view.test.cjs in node on ui/app.css (#1240).
fn peers_full_view_cases(section: &str) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("peers_full_view.test.cjs"))
        .arg(root.join("ui").join("app.css"))
        .arg(section)
        .output()
        .expect("node must be installed to run the peers full view tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// With the Peers pane maximized on a wide page, the machines stand side by side in a grid of
/// more than one column, each a column with its agents; in the sidebar, one column (#1240).
#[test]
fn a_maximized_peers_pane_lays_the_machines_side_by_side_and_the_sidebar_in_one_column() {
    peers_full_view_cases("grid");
}

/// The maximized peers pane's cards have no 960 px cap, and a machine's history charts are as
/// wide as its column there; the sidebar keeps its charts as they were (#1240).
#[test]
fn a_maximized_peers_pane_has_no_width_cap_and_its_charts_follow_their_column() {
    peers_full_view_cases("width");
}

/// The page at a host that needs a GitHub sign-in: why it asks, the code with the link to
/// github.com/login/device, what happens next, Cancel, the agent's refusals in its words, and
/// focus where the next step is (tests/github_sign_in.test.cjs, run in node).
#[test]
fn the_github_sign_in_page_shows_the_code_where_to_enter_it_and_why() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("github_sign_in.test.cjs"))
        .arg(root.join("ui").join("app.js"))
        .output()
        .expect("node must be installed to run the GitHub sign-in page tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

#[test]
fn the_page_says_when_it_cant_reach_the_agent() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("api_errors.test.cjs"))
        .arg(root.join("ui").join("app.js"))
        .output()
        .expect("node must be installed to run the web UI request tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

#[test]
fn the_page_loads_its_panels_only_once_signed_in() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("session_start.test.cjs"))
        .arg(root.join("ui").join("app.js"))
        .output()
        .expect("node must be installed to run the web UI sign-in tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

#[test]
fn the_page_reloads_on_a_version_change_unless_it_has_unsaved_text() {
    reconnect_case("different-version");
}

#[test]
fn the_page_reconnects_on_the_same_version_without_a_reload_or_banner() {
    reconnect_case("same-version");
}

fn reconnect_case(case: &str) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("ui_reconnect.test.cjs"))
        .arg(root.join("ui").join("app.js"))
        .arg(case)
        .output()
        .expect("node must be installed to run the web UI reconnect tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Through a relay that never passes the stream on (a wedged Dev Tunnel port, #1080), the
/// page still loads its state as it starts; within 6 s its pill says "Live updates delayed:
/// refreshing every 10 s", it reads the state every 10 s and tries a new stream every 30 s;
/// once one opens the refreshing stops and the pill is live again. An open stream silent for
/// two keepalive periods counts as delayed too (tests/stream_delay.test.cjs).
#[test]
fn a_stream_that_never_opens_still_loads_the_state_and_refreshes_until_one_opens() {
    stream_delay_case("never-opens");
}

/// While live updates are delayed, a hidden tab reads nothing; shown again, it refreshes at
/// once and every 10 s from then on (tests/stream_delay.test.cjs).
#[test]
fn refreshing_while_live_updates_are_delayed_pauses_while_the_tab_is_hidden() {
    stream_delay_case("hidden");
}

/// When the agent ends a stream (its `reopen` event), the page opens the stream and the
/// private chat's again at once and reloads them, so a change made while the stream was
/// closed shows (tests/stream_delay.test.cjs).
#[test]
fn the_page_reopens_a_stream_the_agent_ended_and_reloads_the_state() {
    stream_delay_case("reopen");
}

fn stream_delay_case(case: &str) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("stream_delay.test.cjs"))
        .arg(root.join("ui").join("app.js"))
        .arg(case)
        .output()
        .expect("node must be installed to run the web UI live update tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Through a Dev Tunnel the stream opens with its first events, before GET /api/state answers:
/// a peers event with an older peer that takes upgrade requests waits, nothing throws, and the
/// peer's card renders with the boss's name once the state arrives (tests/early_events.test.cjs).
#[test]
fn a_peers_event_before_the_page_state_waits_and_renders_once_it_loads() {
    early_events_case("early-peers");
}

#[test]
fn held_task_events_only_apply_if_newer_than_the_page_state() {
    early_events_case("early-tasks");
}

#[tokio::test]
async fn the_state_watermark_separates_earlier_and_later_task_events() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (page, server) = signoff_page_with_executor(profile, None, Some(Arc::new(Echo))).await;
    let mut events = page.events("/api/events").await;
    let id = run_echo_task(&page, "snapshot").await;
    let mut previous = 0;
    let mut next = async || {
        let event = next_chat_event(&mut events, false).await;
        let seq = event["seq"].as_u64().expect("sequence on a live event");
        assert!(seq > previous, "{event}");
        previous = seq;
        (seq, event)
    };
    let done_seq = loop {
        let (seq, event) = next().await;
        if event["type"] == "task" && event["task"]["id"] == id && event["task"]["status"] == "done"
        {
            break seq;
        }
    };
    let snapshot = page.call("GET", "/api/state", None).await.json();
    let snapshot_seq = snapshot["seq"].as_u64().expect("sequence on the state");
    assert_eq!(snapshot["tasks"][0]["id"], id);
    assert_eq!(snapshot["tasks"][0]["status"], "done");
    assert!(done_seq <= snapshot_seq);

    assert_eq!(page.call("DELETE", "/api/tasks", None).await.status, 200);
    loop {
        let (seq, event) = next().await;
        if event["type"] == "tasks" {
            assert_eq!(event["tasks"], json!([]));
            assert!(seq > snapshot_seq);
            break;
        }
    }
    drop(events);
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

/// The connected peer cards render while the page has no state for this agent (state.me unset):
/// the upgrade hint names the setting and the command without the boss's name.
#[test]
fn peer_cards_render_without_this_agents_state() {
    early_events_case("cards-without-me");
}

fn early_events_case(case: &str) {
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

/// The web UI lists the built-in `#any` where it lists squads: first in the Squads card, as
/// every peer on your allowlist with who is online and no Change… or Remove (a squad of your
/// own named any, saved before `#any` was built in, says it hides it and offers only Remove);
/// in Run task's Run on; and in the plan builder's peer choices, in its data folder and in
/// each other folder a worker shares. Under each member, the card says how long its checks
/// typically take, once an evidence run says. The cases (tests/squads.test.cjs) run in node,
/// which loads ui/models.js and the Squads card's code from ui/app.js as the page does.
#[test]
fn the_squads_card_and_peer_choices_list_the_built_in_any() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/squads.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the squad list tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The Squads card's members say how long their checks typically take, by folder: `GET
/// /api/state` sends it with each member the evidence runs saved in the profile say
/// something about, and nothing with the others.
#[tokio::test]
async fn squad_members_say_how_long_their_checks_typically_take() {
    use proofkin::evidence::{CheckResult, Evidence, EvidenceKind};
    use proofkin::plan::{Plan, SquadStore, StepState};
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "solo").unwrap();
    let mut squads = SquadStore::default();
    squads.set("dev", vec!["w1".into(), "w2".into()]).unwrap();
    squads.save(&profile.squads_path()).unwrap();
    // A run whose step w1 ran in its folder app, where its test check passed in 12 s.
    let text = "fix #dev:app verify=test fix it";
    let plan = Plan::parse(text).unwrap();
    let w1 = SecretKey::generate();
    let mut evidence = Evidence::new(EvidenceKind::Task, "w1", w1.public(), w1.public(), 1);
    evidence.share = Some("app".into());
    evidence.checks = vec![CheckResult {
        name: "test".into(),
        command: "cargo test".into(),
        exit_code: Some(0),
        passed: true,
        fails_without_change: false,
        millis: 12_000,
        output: String::new(),
        cost: None,
    }];
    let state = StepState::Done {
        peer: "w1".into(),
        output: "fixed".into(),
        evidence: Some(evidence.sign("fixed", &w1)),
        verified: true,
        patch: None,
        model: None,
        note: None,
    };
    let states = std::collections::BTreeMap::from([("fix".to_owned(), state)]);
    let run = proofkin::runs::RunRecord::new("solo", "id", text, &plan, &states, 0);
    run.save(&profile.runs_dir()).unwrap();

    let (agent, port, token) = solo_ui(home.path()).await;
    let host = format!("127.0.0.1:{port}");
    let state = request(port, "GET", "/api/state", &host, Some(&token), None)
        .await
        .json();
    let dev = state["squads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "dev")
        .cloned()
        .unwrap();
    assert_eq!(
        dev["members"],
        json!([
            { "name": "w1", "online": false, "checks": "in app: test 12 s" },
            { "name": "w2", "online": false },
        ])
    );
    agent.shutdown().await;
}

/// A signed-out tab says so at its top, in an alert that stays in view while it scrolls and is hidden
/// until then, with the New link field and its Open button, and leaves the focus where it
/// was. The rest of the page keeps what it last showed, dimmed and inert under it, and sends
/// nothing more: api() and a run's download refuse before they fetch, the health panel's
/// refresh and the GitHub sign-in poll stop, and the event stream isn't opened again.
#[tokio::test]
async fn a_signed_out_tab_shows_the_banner_and_stops_its_requests() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, _) = solo_ui(home.path()).await;
    let host = format!("127.0.0.1:{port}");
    let page = request(port, "GET", "/", &host, None, None).await.body;
    let top = page.split("<body>").nth(1).unwrap().trim_start();
    assert!(top.starts_with(r#"<section class="session-banner""#));
    let banner = top.split("</section>").next().unwrap();
    let tag = banner.split('>').next().unwrap();
    assert!(
        tag.contains(r#"role="alert""#) && tag.ends_with(" hidden"),
        "{tag}"
    );
    for part in [
        r#"<h2 id="session-h">This tab is signed out</h2>"#,
        "Its sign-in ended: it went unused for 7 days, or every tab was signed out.",
        "Run <code>proofkin open --profile solo</code>, open the link the agent printed",
        "(it ends with #t=…), or paste it here.",
        r#"<label for="session-link">New link</label>"#,
        r#"<input type="text" id="session-link" inputmode="url""#,
        r#"placeholder="http://127.0.0.1:7420/#t=…""#,
        r#"<button type="submit" class="btn primary" id="session-open">Open</button>"#,
        r#"<p class="form-error" id="session-error" role="alert"></p>"#,
    ] {
        assert!(banner.contains(part), "{part}");
    }
    let css = request(port, "GET", "/app.css", &host, None, None)
        .await
        .body;
    let fixed = body_of(&css, ".session-banner {");
    assert!(fixed.contains("position: fixed; top: 0;"), "{fixed}");
    assert!(css.contains(".session-ended > [inert] {"));
    let app = request(port, "GET", "/app.js", &host, None, None)
        .await
        .body;
    // The page exchanges its link as it loads; requests made meanwhile wait for that.
    let sign_in = body_of(&app, "const signIn = (() => {");
    assert!(sign_in.contains("exchangeLink(link)"), "{sign_in}");
    assert!(sign_in.contains("showAuthError();"), "{sign_in}");
    assert!(body_of(&app, "async function api(path, options = {}) {").contains("await signIn;"));
    let start = body_of(&app, "async function startSession() {");
    assert!(start.find("await signIn;").unwrap() < start.find("connectEvents();").unwrap());
    assert!(
        body_of(&app, "async function openNewLink(e) {")
            .contains("await exchangeLink(link.token);")
    );
    assert!(body_of(&app, "function connectEvents() {").contains("loadState().catch("));
    let ended = body_of(&app, "function showAuthError() {");
    for part in [
        "clearInterval(opsRefresh);",
        "clearTimeout(ghFlowTimer);",
        ".inert = true;",
        r#"classList.add("session-ended")"#,
        r##"$("#session-banner").hidden = false;"##,
    ] {
        assert!(ended.contains(part), "{part}");
    }
    assert!(!ended.contains(".focus("), "the banner moves the focus");
    assert!(!ended.contains("#feed"), "the feed keeps what it showed");
    for part in [
        "opsRefresh = setInterval(",
        r##"$("#session-form").addEventListener("submit", openNewLink);"##,
    ] {
        assert!(app.contains(part), "{part}");
    }
    // Each way out asks first, and stops once the session has ended.
    let guard = regex::Regex::new(r"if \(authLost\) (throw|return)\b").unwrap();
    for (head, out) in [
        ("async function api(path, options = {}) {", "fetch("),
        ("async function downloadRun(id, button) {", "fetch("),
        ("function pollGhFlow() {", "setTimeout("),
        ("function connectEvents() {", "new EventSource("),
    ] {
        let body = body_of(&app, head);
        let asks = guard.find(body).expect(head).start();
        assert!(asks < body.find(out).expect(head), "{head}");
    }
    agent.shutdown().await;
}

/// No count shows a number before its list has loaded, so a page that never loads (its sign-in
/// ended) shows no zeros as if they were data: each badge starts empty, with no
/// label, and takes no room until its list fills it.
#[tokio::test]
async fn no_count_shows_a_number_before_its_list_loads() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, _) = solo_ui(home.path()).await;
    let host = format!("127.0.0.1:{port}");
    let page = request(port, "GET", "/", &host, None, None).await.body;
    let count = regex::Regex::new(r#"<span class="count\b[^"]*"([^>]*)>([^<]*)</span>"#).unwrap();
    let badges: Vec<_> = count.captures_iter(&page).collect();
    assert!(badges.len() >= 9, "{}", badges.len());
    for badge in &badges {
        assert!(
            badge[2].trim().is_empty() && !badge[1].contains("aria-label"),
            "{}",
            &badge[0]
        );
    }
    let css = request(port, "GET", "/app.css", &host, None, None)
        .await
        .body;
    assert!(css.contains(".count:empty { display: none; }"));
    agent.shutdown().await;
}

/// In Plan mode a short window never squeezes "What is a plan?" to a sliver: in the composer's
/// column the explanation keeps its height (open, up to 280 px, then it scrolls in itself;
/// closed, its summary line), and the composer, a column with a maximum height, scrolls as a
/// whole to the plan's text box and Run plan. A box that scrolls in itself is the first a flex
/// column shrinks, down to its padding, so no rule that styles the explanation, in any window,
/// may let it shrink or set its height.
#[tokio::test]
async fn the_plan_explanation_keeps_its_height_and_the_composer_scrolls_instead() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, _) = solo_ui(home.path()).await;
    let host = format!("127.0.0.1:{port}");
    let page = request(port, "GET", "/", &host, None, None).await.body;
    let composer = page
        .split(r#"<form class="composer" id="composer""#)
        .nth(1)
        .and_then(|rest| rest.split("</form>").next())
        .expect("the page has the composer");
    for part in [
        r#"<div id="plan-explain" class="plan-explain""#,
        r#"<textarea id="composer-input""#,
        r#"<button type="submit" class="btn primary" id="send-btn""#,
    ] {
        assert!(composer.contains(part), "{part}");
    }
    let css = request(port, "GET", "/app.css", &host, None, None)
        .await
        .body;
    let column = styles_of(&css, "composer");
    for (property, value) in [
        ("display", "flex"),
        ("flex-direction", "column"),
        ("overflow-y", "auto"),
    ] {
        let always = (true, property.to_owned(), value.to_owned());
        assert!(
            column.contains(&always),
            "{property}: {value} in {column:?}"
        );
    }
    assert!(
        column
            .iter()
            .any(|(always, property, _)| *always && property == "max-height"),
        "{column:?}"
    );
    let explain = styles_of(&css, "plan-explain");
    for (property, value) in [("max-height", "280px"), ("overflow", "auto")] {
        let always = (true, property.to_owned(), value.to_owned());
        assert!(
            explain.contains(&always),
            "{property}: {value} in {explain:?}"
        );
    }
    let no_shrink = |property: &str, value: &str| {
        matches!(
            (property, value),
            ("flex", "none" | "0 0 auto") | ("flex-shrink", "0")
        )
    };
    assert!(
        explain
            .iter()
            .any(|(always, property, value)| *always && no_shrink(property, value)),
        "the explanation can shrink: {explain:?}"
    );
    for (_, property, value) in &explain {
        let keeps = match property.as_str() {
            "flex" | "flex-shrink" => no_shrink(property, value),
            "flex-basis" | "height" | "block-size" => false,
            "max-height" | "max-block-size" => value == "280px",
            _ => true,
        };
        assert!(keeps, "the explanation can shrink: {property}: {value}");
    }
    agent.shutdown().await;
}

/// The block of `script` (JavaScript or CSS) that opens with `head`, up to its `}` at the
/// start of a line.
fn body_of<'a>(script: &'a str, head: &str) -> &'a str {
    script
        .split(head)
        .nth(1)
        .and_then(|rest| rest.split("\n}").next())
        .unwrap_or_else(|| panic!("no {head}"))
}

/// The declarations of every rule in the stylesheet `css` that styles the element of class or
/// id `name` itself (not what is inside it, nor its pseudo-elements), media queries included,
/// in order: whether each applies in every window (outside any @media), its property and its
/// value.
fn styles_of(css: &str, name: &str) -> Vec<(bool, String, String)> {
    let css = regex::Regex::new(r"(?s)/\*.*?\*/")
        .unwrap()
        .replace_all(css, "")
        .into_owned();
    let rule = regex::Regex::new(r"([^{}]+)\{([^{}]*)\}").unwrap();
    let named = regex::Regex::new(&format!(r"[.#]{}(?:[^\w-]|$)", regex::escape(name))).unwrap();
    let (mut depth, mut end) = (0, 0);
    let mut styles = Vec::new();
    for found in rule.captures_iter(&css) {
        let whole = found.get(0).unwrap();
        // What lies between two rules opens and closes the @media blocks around them.
        let between = &css[end..whole.start()];
        depth += between.matches('{').count() as isize - between.matches('}').count() as isize;
        end = whole.end();
        let styled = selector_subjects(&found[1])
            .iter()
            .any(|subject| named.is_match(subject) && !subject.contains("::"));
        if styled {
            for (property, value) in found[2].split(';').filter_map(|d| d.split_once(':')) {
                let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
                styles.push((depth == 0, property.trim().to_owned(), value));
            }
        }
    }
    styles
}

/// What each selector of a CSS selector list styles: its last compound selector, without
/// attribute selectors and the arguments of pseudo-classes (`.a:has(.b) > .c, .d .e` styles
/// `.c` and `.e`).
fn selector_subjects(selectors: &str) -> Vec<String> {
    let (mut depth, mut combinator) = (0, false);
    let mut subjects = vec![String::new()];
    for c in selectors.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            _ if depth > 0 => {}
            ',' => {
                subjects.push(String::new());
                combinator = false;
            }
            ' ' | '\n' | '\r' | '\t' | '>' | '+' | '~' => combinator = true,
            _ => {
                let subject = subjects.last_mut().unwrap();
                if std::mem::take(&mut combinator) {
                    subject.clear();
                }
                subject.push(c);
            }
        }
    }
    subjects
}

fn walkdir(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(walkdir(&path));
        } else {
            found.push(path);
        }
    }
    found
}

/// The owner's model, as the Plan editor's Describe view has it draft a plan: it keeps each
/// prompt, and answers with prose around a plan whose first one has a step on a peer that
/// isn't connected.
#[derive(Default)]
struct Planner {
    prompts: std::sync::Mutex<Vec<String>>,
    listing: Option<DraftListing>,
}

const DRAFT_LIST_ERROR: &str = "the account's model list is unavailable";

struct DraftListing {
    calls: AtomicUsize,
    release: Semaphore,
    fail_first: bool,
}

impl Planner {
    fn with_listing(fail_first: bool) -> Arc<Self> {
        Arc::new(Self {
            listing: Some(DraftListing {
                calls: AtomicUsize::new(0),
                release: Semaphore::new(0),
                fail_first,
            }),
            ..Self::default()
        })
    }
}

#[async_trait]
impl Executor for Planner {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn list_models(&self, provider: Provider) -> anyhow::Result<Vec<Offered>> {
        assert_eq!(provider, Provider::Copilot);
        if let Some(listing) = &self.listing {
            let call = listing.calls.fetch_add(1, Ordering::Relaxed);
            listing.release.acquire().await.unwrap().forget();
            if listing.fail_first && call == 0 {
                anyhow::bail!(DRAFT_LIST_ERROR);
            }
        }
        Ok(["claude-opus-5.5", "planner-1"]
            .into_iter()
            .map(|id| Offered {
                id: id.into(),
                name: id.into(),
                ..Default::default()
            })
            .collect())
    }

    async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> anyhow::Result<Ran> {
        assert_eq!(ctx.access, Access::ReadOnly, "a draft only reads");
        let mut prompts = self.prompts.lock().unwrap();
        prompts.push(task.prompt.clone());
        let plan = if task.prompt.contains("Keep this run off GitHub") {
            "// Not tracked: the owner asked.\ntrack: off\nok approve @me Ship the fix?"
        } else if prompts.len() == 1 {
            "fix @ghost:app Fix the bug"
        } else {
            "ok approve @me Ship the fix?"
        };
        Ok(Ran::new(
            format!("Here is the plan.\n\n```plan\n{plan}\n```\n\nReview it first."),
            task.model.clone(),
        )
        .with_effort(task.effort.clone()))
    }
}

async fn plan_draft_ui(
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

async fn plan_ui_get(port: u16, token: &str, path: &str) -> Value {
    let host = format!("127.0.0.1:{port}");
    // The UI must answer promptly even when the test holds model listing open.
    let response = tokio::time::timeout(
        Duration::from_secs(5),
        request(port, "GET", path, &host, Some(token), None),
    )
    .await
    .expect("the request answers without waiting for a model list");
    assert_eq!(response.status, 200, "{}", response.body);
    response.json()
}

async fn wait_for_draft_me(port: u16, token: &str, ready: impl Fn(&Value) -> bool) -> Value {
    tokio::time::timeout(wait(), async {
        loop {
            let me = plan_ui_get(port, token, "/api/state").await["me"].clone();
            if ready(&me) {
                return me;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("the model listing reached the UI state")
}

#[tokio::test]
async fn describe_lists_models_in_the_background_once_on_a_delegating_agent() {
    let home = tempfile::tempdir().unwrap();
    let planner = Planner::with_listing(false);
    let listing = planner.listing.as_ref().unwrap();
    let (_, agent, port, token) = plan_draft_ui(home.path(), planner.clone()).await;
    let options = || plan_ui_get(port, &token, "/api/plans/draft");

    let first = options().await;
    assert_eq!(first["listing"], serde_json::json!(["copilot"]));
    let me = plan_ui_get(port, &token, "/api/state").await["me"].clone();
    assert_eq!(me["providers"], serde_json::json!([]));
    assert_eq!(me["offers"], serde_json::json!({}));
    assert_eq!(options().await["listing"], first["listing"]);

    listing.release.add_permits(1);
    let me = wait_for_draft_me(port, &token, |me| me["offers"]["copilot"].is_array()).await;
    let ids: Vec<_> = me["offers"]["copilot"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| model["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["claude-opus-5.5", "planner-1"]);
    assert!(options().await.get("listing").is_none());
    assert_eq!(listing.calls.load(Ordering::Relaxed), 1);
    agent.shutdown().await;
}

#[tokio::test]
async fn describe_reports_failed_model_listings_and_retries_when_reopened() {
    let home = tempfile::tempdir().unwrap();
    let planner = Planner::with_listing(true);
    let listing = planner.listing.as_ref().unwrap();
    let (_, agent, port, token) = plan_draft_ui(home.path(), planner.clone()).await;
    let options = || plan_ui_get(port, &token, "/api/plans/draft");

    assert_eq!(options().await["listing"], serde_json::json!(["copilot"]));
    listing.release.add_permits(1);
    let me = wait_for_draft_me(port, &token, |me| {
        me["model_lists"]["list_errors"]["copilot"].is_string()
    })
    .await;
    assert_eq!(
        me["model_lists"]["list_errors"]["copilot"],
        DRAFT_LIST_ERROR
    );
    assert!(me["model_lists"].get("listing").is_none());
    assert!(me["offers"]["copilot"].is_null());

    let retry = options().await;
    assert_eq!(retry["list_errors"]["copilot"], DRAFT_LIST_ERROR);
    assert_eq!(retry["listing"], serde_json::json!(["copilot"]));
    listing.release.add_permits(1);
    let me = wait_for_draft_me(port, &token, |me| me["offers"]["copilot"].is_array()).await;
    assert!(me["model_lists"].get("list_errors").is_none());
    let cached = options().await;
    assert!(cached.get("listing").is_none());
    assert!(cached.get("list_errors").is_none());
    assert_eq!(listing.calls.load(Ordering::Relaxed), 2);
    agent.shutdown().await;
}

/// `POST /api/plans/draft` has the chosen model write a plan: the model is told what
/// the check found wrong and writes it again. The answer has the plan with its problems,
/// provider, model, effort and tries, and the draft is recorded in the activity and audit
/// (with the goal's hash, not its text). Drafting starts no task and no run; a request
/// without a goal, or for a provider the profile isn't signed in to, is refused.
#[tokio::test]
async fn the_owner_drafts_a_plan_with_the_profiles_model_through_the_api() {
    let home = tempfile::tempdir().unwrap();
    let planner = Arc::new(Planner::default());
    let (profile, agent, port, token) = plan_draft_ui(home.path(), planner.clone()).await;
    let host = format!("127.0.0.1:{port}");
    let call = |method: &'static str, body: Value| {
        let (host, token) = (host.clone(), token.to_owned());
        async move {
            let body = (!body.is_null()).then(|| body.to_string());
            request(
                port,
                method,
                "/api/plans/draft",
                &host,
                Some(&token),
                body.as_deref(),
            )
            .await
        }
    };

    let options = call("GET", Value::Null).await;
    assert_eq!(options.status, 200, "{}", options.body);
    assert_eq!(options.json()["providers"][0]["provider"], "copilot");
    assert_eq!(options.json()["max_goal"], 4000);

    let goal = "Fix the login bug, then let me sign it off";
    let drafted = call(
        "POST",
        serde_json::json!({ "goal": goal, "model": "planner-1", "effort": "low" }),
    )
    .await;
    assert_eq!(drafted.status, 200, "{}", drafted.body);
    let drafted = drafted.json();
    assert_eq!(
        drafted["plan"],
        format!("// Drafted by copilot (planner-1): {goal}\nok approve @me Ship the fix?\n")
    );
    assert!(
        drafted["problems"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["error"] == false),
        "{drafted}"
    );
    assert_eq!(drafted["provider"], "copilot");
    assert_eq!(drafted["model"], "planner-1");
    assert_eq!(drafted["effort"], "low");
    assert_eq!(drafted["tries"], 2);
    assert!(drafted.get("goal_sha256").is_none(), "{drafted}");
    assert!(drafted.get("untracked").is_none(), "{drafted}");
    {
        let prompts = planner.prompts.lock().unwrap();
        assert_eq!(prompts.len(), 2);
        assert!(prompts[0].contains(goal), "{}", prompts[0]);
        assert!(
            prompts[1].contains("ghost is not connected"),
            "{}",
            prompts[1]
        );
    }

    let state = request(port, "GET", "/api/state", &host, Some(&token), None)
        .await
        .json();
    assert_eq!(
        state["tasks"],
        serde_json::json!([]),
        "drafting starts no task"
    );
    assert!(
        state["feed"].as_array().unwrap().iter().any(|f| f["text"]
            .as_str()
            .unwrap_or_default()
            .starts_with(concat!(
                "Drafted a plan with copilot's model (planner-1) at low reasoning ",
                "in 2 tries for owner: 0 errors"
            ))),
        "{}",
        state["feed"]
    );
    assert!(
        !profile.runs_dir().exists()
            || std::fs::read_dir(profile.runs_dir())
                .unwrap()
                .next()
                .is_none(),
        "drafting starts no run"
    );
    let audit = AuditLog::read(&profile.audit_path(), 10).unwrap();
    let entry = audit
        .iter()
        .find(|e| e.origin.as_deref() == Some("a plan draft"))
        .expect("the draft is in the audit");
    assert_eq!(entry.peer, "owner");
    assert_eq!(entry.model.as_deref(), Some("planner-1 (low reasoning)"));
    assert_eq!(entry.attempts, Some(2));
    assert_eq!(
        entry.prompt_sha256,
        proofkin::evidence::sha256_hex(goal.as_bytes())
    );

    let empty = call("POST", serde_json::json!({ "goal": "  " })).await;
    assert_eq!(empty.status, 400);
    assert!(
        empty.json()["error"]
            .as_str()
            .unwrap()
            .contains("say what the plan should do"),
        "{}",
        empty.body
    );
    let unsigned = call(
        "POST",
        serde_json::json!({ "goal": goal, "provider": "claude" }),
    )
    .await;
    assert_eq!(unsigned.status, 409);
    assert!(
        unsigned.json()["error"]
            .as_str()
            .unwrap()
            .contains("proofkin auth login claude --profile owner"),
        "{}",
        unsigned.body
    );
    assert_eq!(planner.prompts.lock().unwrap().len(), 2);
    agent.shutdown().await;
}

#[tokio::test]
async fn an_untracked_draft_is_preserved_and_describe_shows_the_notice() {
    let home = tempfile::tempdir().unwrap();
    let (_, agent, port, token) = plan_draft_ui(home.path(), Arc::new(Planner::default())).await;
    let host = format!("127.0.0.1:{port}");
    let response = request(
        port,
        "POST",
        "/api/plans/draft",
        &host,
        Some(&token),
        Some(r#"{"goal":"Keep this run off GitHub","model":"planner-1"}"#),
    )
    .await;
    assert_eq!(response.status, 200, "{}", response.body);
    let drafted = response.json();
    assert_eq!(drafted["untracked"], true, "{drafted}");
    assert_eq!(
        drafted["plan"],
        "// Drafted by copilot (planner-1): Keep this run off GitHub\n\
         // Not tracked: the owner asked.\ntrack: off\nok approve @me Ship the fix?\n"
    );

    let app = request(port, "GET", "/app.js", &host, None, None).await;
    assert_eq!(app.status, 200);
    assert!(app.body.contains("drafted.untracked"));
    assert!(app.body.contains(proofkin::plan_draft::UNTRACKED_NOTICE));
    assert!(app.body.contains("toast(result + tracking,"));
    agent.shutdown().await;
}

/// Calls the web UI's API at `port` with `token`: `method` on `path`, with `body` (none if
/// null).
async fn designer_call(port: u16, token: &str, method: &str, path: &str, body: Value) -> Response {
    let host = format!("127.0.0.1:{port}");
    let body = (!body.is_null()).then(|| body.to_string());
    request(port, method, path, &host, Some(token), body.as_deref()).await
}

/// Describe a workflow (README, "Designing a workflow"): in the graph view, what the owner
/// says goes to the profile's model as Draft with a model sends it (POST /api/plans/draft,
/// here a fake model that answers again once the check finds a problem), and the plan it
/// drafts replaces the one on the graph, drawn as its graph to review, edit and run, its
/// first step focused; Undo brings the old plan back, and a failed draft keeps what was
/// typed and says why.
#[tokio::test]
async fn describing_a_workflow_gives_a_plan_shown_as_its_graph() {
    let home = tempfile::tempdir().unwrap();
    let planner = Arc::new(Planner::default());
    let (_, agent, port, token) = plan_draft_ui(home.path(), planner.clone()).await;
    let goal = "Fix the login bug, then let me sign it off";
    let drafted = designer_call(
        port,
        &token,
        "POST",
        "/api/plans/draft",
        json!({ "goal": goal, "model": "planner-1" }),
    )
    .await;
    assert_eq!(drafted.status, 200, "{}", drafted.body);
    let drafted = drafted.json();
    assert_eq!(drafted["tries"], 2);
    assert!(planner.prompts.lock().unwrap()[0].contains(goal));
    plan_designer_cases("describe", &json!({ "drafted": drafted }).to_string());

    // The graph view's form sends the owner's words to that same request.
    let host = format!("127.0.0.1:{port}");
    let builder = request(port, "GET", "/plan-builder.js", &host, None, None).await;
    assert!(
        builder
            .body
            .contains(r#"describe: (goal) => api("/api/plans/draft""#),
        "{}",
        builder.body
    );
    agent.shutdown().await;
}

/// The owner's model, as Improve this workflow asks it for changes: it keeps each prompt,
/// and first suggests changing a step the plan doesn't have, then a change, an addition and
/// a removal that fit.
#[derive(Default)]
struct Improver {
    prompts: std::sync::Mutex<Vec<String>>,
}

const IMPROVED_PLAN: &str = "claim: C-1 It works\n\
    build @alice:app verify=test claims=C-1 Build it\n\
    docs after build @alice:app Write the docs\n\
    notes after build @alice:app Write the release notes\n";

#[async_trait]
impl Executor for Improver {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn list_models(&self, _: Provider) -> anyhow::Result<Vec<Offered>> {
        Ok(Vec::new())
    }

    async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> anyhow::Result<Ran> {
        assert_eq!(ctx.access, Access::ReadOnly, "improving only reads");
        let mut prompts = self.prompts.lock().unwrap();
        prompts.push(task.prompt.clone());
        let answer = if prompts.len() == 1 {
            json!({ "suggestions": [
                { "kind": "change", "step": "ghost", "line": "ghost @alice:app Boo", "why": "?" },
            ] })
        } else {
            json!({ "suggestions": [
                {
                    "kind": "change",
                    "step": "docs",
                    "line": "docs @alice:app Write the docs",
                    "why": "It doesn't need the build: it can run beside it",
                },
                {
                    "kind": "add",
                    "step": "ok",
                    "line": "ok after build,docs approve @me Ship it?",
                    "why": "A sign-off before it ships",
                },
                { "kind": "remove", "step": "notes", "why": "The docs step writes them" },
            ] })
        };
        Ok(Ran::new(
            format!("Here is what I suggest.\n\n```json\n{answer:#}\n```\n"),
            task.model.clone(),
        )
        .with_effort(task.effort.clone()))
    }
}

/// Improve this workflow (README, "Designing a workflow"): the profile's model (a fake one)
/// reads the plan and suggests changes (POST /api/plans/improve); a suggestion that doesn't
/// fit the plan (a step it hasn't) goes back to the model, which answers again. Improving
/// changes nothing: on the graph view each suggestion shows marked (added, removed,
/// changed), and the plan changes only by the ones the owner accepts, one by one, each
/// undoable; rejected ones leave it as it was. A plan that doesn't read is refused.
#[tokio::test]
async fn improving_a_workflow_applies_only_the_suggestions_the_owner_accepts() {
    let home = tempfile::tempdir().unwrap();
    let improver = Arc::new(Improver::default());
    let (profile, agent, port, token) = plan_draft_ui(home.path(), improver.clone()).await;
    let improve = |body: Value| {
        let token = token.clone();
        async move { designer_call(port, &token, "POST", "/api/plans/improve", body).await }
    };

    let improved = improve(json!({ "plan": IMPROVED_PLAN, "model": "planner-1" })).await;
    assert_eq!(improved.status, 200, "{}", improved.body);
    let improved = improved.json();
    assert_eq!(improved["tries"], 2, "{improved}");
    assert_eq!(improved["provider"], "copilot");
    assert_eq!(improved["model"], "planner-1");
    assert_eq!(improved["run"], Value::Null, "the plan never ran");
    let kinds: Vec<&str> = improved["suggestions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["change", "add", "remove"]);
    {
        let prompts = improver.prompts.lock().unwrap();
        assert_eq!(prompts.len(), 2);
        assert!(
            prompts[0].contains("notes after build @alice:app"),
            "{}",
            prompts[0]
        );
        assert!(prompts[0].contains("run in parallel"), "{}", prompts[0]);
        assert!(
            prompts[1].contains("the plan has no step ghost"),
            "{}",
            prompts[1]
        );
    }
    let state = designer_call(port, &token, "GET", "/api/state", Value::Null)
        .await
        .json();
    assert_eq!(state["tasks"], json!([]), "improving starts no task");
    assert!(
        state["feed"].as_array().unwrap().iter().any(|f| f["text"]
            == "copilot's model (planner-1) suggested 3 changes to a plan for owner in 2 \
                tries; nothing changes until they accept one"),
        "{}",
        state["feed"]
    );
    assert!(
        !profile.runs_dir().exists()
            || std::fs::read_dir(profile.runs_dir())
                .unwrap()
                .next()
                .is_none(),
        "improving starts no run"
    );

    plan_designer_cases(
        "improve",
        &json!({ "text": IMPROVED_PLAN, "improved": improved }).to_string(),
    );

    let broken = improve(json!({ "plan": "fix after nothing @alice:app Fix" })).await;
    assert_eq!(broken.status, 400);
    assert!(
        broken.body.contains("doesn't read as a plan"),
        "{}",
        broken.body
    );
    let empty = improve(json!({ "plan": " " })).await;
    assert_eq!(empty.status, 400);
    assert_eq!(improver.prompts.lock().unwrap().len(), 2);
    agent.shutdown().await;
}

/// Save as a playbook (README, "Designing a workflow"): the graph view's form sends the plan
/// with its {{variables}}, a name and a description (POST /api/playbooks); the playbook is
/// kept in the profile and offered with the built-in ones (GET /api/playbooks) with its
/// variables, filled in like them (POST /api/playbooks/<name>). A name saved already is a
/// conflict unless replaced; a built-in name, a bad variable or a plan that doesn't read is
/// refused; a saved playbook can be removed, a built-in one can't.
#[tokio::test]
async fn a_plan_saved_as_a_playbook_is_offered_with_its_variables() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        plan_draft_ui(home.path(), Arc::new(Planner::default())).await;
    let call = |method: &'static str, path: &str, body: Value| {
        let path = path.to_owned();
        let token = token.clone();
        async move { designer_call(port, &token, method, &path, body).await }
    };
    let text =
        "// Fix it.\nfix @{{peer}}:app Fix {{change}}\nok after fix approve @me Ship {{change}}?\n";
    let printed = plan_designer_cases("save", &json!({ "text": text }).to_string());
    let sent: Value = serde_json::from_str(printed.lines().next().unwrap()).unwrap();
    assert_eq!(sent["text"], text);

    let saved = call("POST", "/api/playbooks", sent.clone()).await;
    assert_eq!(saved.status, 200, "{}", saved.body);
    assert_eq!(
        saved.json(),
        json!({ "name": "fix-and-ship", "replaced": false })
    );
    assert!(profile.playbooks_path().exists());
    let offered = |books: Value| {
        books["playbooks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == "fix-and-ship")
            .cloned()
    };
    let book = offered(call("GET", "/api/playbooks", Value::Null).await.json())
        .expect("offered with the built-in playbooks");
    assert_eq!(book["saved"], true);
    assert_eq!(book["description"], "Fix a bug and ship it");
    assert_eq!(book["text"], text);
    assert_eq!(
        book["vars"],
        json!([{ "name": "peer", "default": null }, { "name": "change", "default": null }])
    );
    assert_eq!(book["outline"]["steps"].as_array().unwrap().len(), 2);

    // Filled in like a built-in one.
    let vars = json!({ "vars": { "peer": "bob", "change": "login-bug" } });
    let filled = call("POST", "/api/playbooks/fix-and-ship", vars).await;
    assert_eq!(filled.status, 200, "{}", filled.body);
    assert_eq!(
        filled.json()["text"],
        "// Fix it.\nfix @bob:app Fix login-bug\nok after fix approve @me Ship login-bug?\n"
    );
    let missing = call("POST", "/api/playbooks/fix-and-ship", json!({ "vars": {} })).await;
    assert_eq!(missing.status, 400);
    assert!(missing.body.contains("change"), "{}", missing.body);

    // Saved again: a conflict, unless replaced.
    let again = call("POST", "/api/playbooks", sent.clone()).await;
    assert_eq!(again.status, 409, "{}", again.body);
    assert!(
        again.body.contains("already a playbook 'fix-and-ship'"),
        "{}",
        again.body
    );
    let mut replace = sent.clone();
    replace["replace"] = json!(true);
    replace["description"] = json!("Fix a bug, then ship it");
    let replaced = call("POST", "/api/playbooks", replace).await;
    assert_eq!(replaced.json()["replaced"], true, "{}", replaced.body);
    let book = offered(call("GET", "/api/playbooks", Value::Null).await.json()).unwrap();
    assert_eq!(book["description"], "Fix a bug, then ship it");
    for (body, says) in [
        (
            json!({ "name": "sdlc", "description": "x", "text": text }),
            "built-in",
        ),
        (
            json!({ "name": "odd", "description": "x", "text": "a @{{a b}}:app A" }),
            "isn't a variable",
        ),
        (
            json!({ "name": "odd", "description": "x", "text": "a after nothing @b A" }),
            "doesn't read as a plan",
        ),
        (
            json!({ "name": "odd", "description": " ", "text": text }),
            "description",
        ),
    ] {
        let refused = call("POST", "/api/playbooks", body).await;
        assert_eq!(refused.status, 400, "{}", refused.body);
        assert!(refused.body.contains(says), "{says}: {}", refused.body);
    }

    // Removed; a built-in one stays.
    let built_in = call("DELETE", "/api/playbooks/sdlc", Value::Null).await;
    assert_eq!(built_in.status, 400);
    let removed = call("DELETE", "/api/playbooks/fix-and-ship", Value::Null).await;
    assert_eq!(removed.status, 200, "{}", removed.body);
    assert_eq!(
        call("DELETE", "/api/playbooks/fix-and-ship", Value::Null)
            .await
            .status,
        404
    );
    assert!(offered(call("GET", "/api/playbooks", Value::Null).await.json()).is_none());

    // The page wires the form, and offers a saved playbook with a way to remove it.
    let host = format!("127.0.0.1:{port}");
    let app = request(port, "GET", "/app.js", &host, None, None).await;
    assert!(
        app.body
            .contains(r#"class: "badge neutral pick-saved", text: "Saved""#)
    );
    assert!(app.body.contains(r#"confirm: "Remove playbook""#));
    let builder = request(port, "GET", "/plan-builder.js", &host, None, None).await;
    assert!(
        builder
            .body
            .contains(r#"api("/api/playbooks", { method: "POST""#)
    );
    agent.shutdown().await;
}

/// #1151: Get started shows for an agent without folders, with its five steps (the repository
/// one missing), and hides once a repository is linked, whose step then names it with its
/// checks; choosing this machine marks where work runs as done. The page has it, opened from
/// the header.
#[tokio::test]
async fn get_started_shows_without_folders_and_hides_once_a_repository_is_linked() {
    let home = tempfile::tempdir().unwrap();
    // Profiles one level down, so the linked clone stays in `home` (beside the profiles).
    let root = home.path().join("profiles");
    std::fs::create_dir_all(&root).unwrap();
    let (agent, port, token) = ui_of(&root, "solo").await;
    let host = format!("127.0.0.1:{port}");
    let start = async || {
        let res = request(port, "GET", "/api/start", &host, Some(&token), None).await;
        assert_eq!(res.status, 200, "{}", res.body);
        res.json()
    };
    let step = |state: &Value, id: &str| {
        state["steps"]
            .as_array()
            .unwrap()
            .iter()
            .find(|step| step["id"] == id)
            .unwrap_or_else(|| panic!("{id} in {state}"))
            .clone()
    };
    let page = request(port, "GET", "/", &host, None, None).await.body;
    assert!(page.contains(
        r#"<section class="start-page" id="start" aria-labelledby="start-title" hidden>"#
    ));
    assert!(page.contains(r##"id="start-open" href="#start""##));

    let new = start().await;
    assert_eq!(new["show"], true, "{new}");
    let ids: Vec<&str> = new["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|step| step["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        ["provider", "github", "repository", "machines", "build"]
    );
    let repository = step(&new, "repository");
    assert_eq!(repository["done"], false);
    assert!(
        repository["detail"]
            .as_str()
            .unwrap()
            .starts_with("No repository linked and no folder shared"),
        "{repository}"
    );

    let origin = git_repo();
    let profile = Profile::open_in(&root, "solo").unwrap();
    let creds = proofkin::github::GithubCredentials {
        user: "solo".into(),
        host: "github.com".into(),
        token: "t0k3n".into(),
    };
    proofkin::github::link_url(
        &profile,
        &creds,
        &origin.path().to_string_lossy(),
        "github.com",
        "acme/app",
        None,
        Access::WorkspaceWrite,
        [("test".to_owned(), "git status".to_owned())].into(),
    )
    .await
    .unwrap();
    let linked = start().await;
    assert_eq!(linked["show"], false, "{linked}");
    let repository = step(&linked, "repository");
    assert_eq!(repository["done"], true);
    assert_eq!(
        repository["detail"],
        "acme/app as folder app, checked with test"
    );
    assert_eq!(
        step(&linked, "build")["detail"],
        "Say what you want to build: Develop opens on app with your text"
    );
    assert_eq!(step(&linked, "machines")["done"], false);

    let chosen = request(
        port,
        "PUT",
        "/api/start/machine",
        &host,
        Some(&token),
        Some(r#"{"here":true}"#),
    )
    .await;
    assert_eq!(chosen.status, 200, "{}", chosen.body);
    let machines = step(&chosen.json(), "machines");
    assert_eq!(machines["done"], true);
    assert!(
        machines["detail"]
            .as_str()
            .unwrap()
            .starts_with("This machine ("),
        "{machines}"
    );
    agent.shutdown().await;
}

#[tokio::test]
async fn the_owner_sets_and_clears_a_folder_task_limit_in_the_web_ui() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, token) = solo_ui(home.path()).await;
    let profile = Profile::open_in(home.path(), "solo").unwrap();
    let (_, shares) = profile
        .update_shares(|shares| {
            shares.add("app", home.path(), Access::Full)?;
            Ok(())
        })
        .unwrap();
    agent.set_shares(shares);
    let host = format!("127.0.0.1:{port}");
    let put = |body: &'static str| {
        request(
            port,
            "PUT",
            "/api/shares/app/tasks",
            &host,
            Some(&token),
            Some(body),
        )
    };
    let shown = || async {
        request(port, "GET", "/api/state", &host, Some(&token), None)
            .await
            .json()["me"]["shares"]
            .as_array()
            .unwrap()
            .iter()
            .find(|share| share["name"] == "app")
            .unwrap()["task_limit"]
            .clone()
    };
    assert!(shown().await.is_null(), "no limit by default");

    let set = put(r#"{"tasks":"1"}"#).await;
    assert_eq!(set.status, 200, "{}", set.body);
    assert_eq!(
        set.json(),
        serde_json::json!({ "name": "app", "task_limit": 1 })
    );
    assert_eq!(shown().await, 1);
    let saved = || {
        profile
            .shares()
            .unwrap()
            .get("app")
            .unwrap()
            .task_limit
            .map(|n| n.get())
    };
    assert_eq!(saved(), Some(1));
    let invalid = put(r#"{"tasks":"0"}"#).await;
    assert_eq!(invalid.status, 400, "{}", invalid.body);
    assert!(
        invalid.json()["error"]
            .as_str()
            .unwrap()
            .contains("1 or more")
    );
    assert_eq!(saved(), Some(1));
    assert_eq!(shown().await, 1);

    let cleared = put(r#"{"tasks":"any"}"#).await;
    assert_eq!(cleared.status, 200, "{}", cleared.body);
    assert!(cleared.json()["task_limit"].is_null());
    assert!(shown().await.is_null());
    assert_eq!(saved(), None);
    agent.shutdown().await;
}

#[tokio::test]
async fn plan_draft_refuses_disallowed_models_and_efforts_before_reading_an_issue() {
    let home = tempfile::tempdir().unwrap();
    let planner = Arc::new(Planner::default());
    let (_, agent, port, token) = plan_draft_ui(home.path(), planner.clone()).await;
    let host = format!("127.0.0.1:{port}");
    for (body, message) in [
        (
            serde_json::json!({ "issue": 42, "model": "gpt-5.5" }),
            "gpt-5.5 isn't a model allowed here: claude-opus-5.5, planner-1",
        ),
        (
            serde_json::json!({ "issue": 42, "effort": "turbo" }),
            r#""turbo" isn't a reasoning effort: use one of"#,
        ),
        (
            serde_json::json!({ "issue": 42, "effort": "high" }),
            "high isn't a reasoning effort allowed here: low, medium",
        ),
    ] {
        // There is no tracker: a later check would report that instead of the choice.
        let response = request(
            port,
            "POST",
            "/api/plans/draft",
            &host,
            Some(&token),
            Some(&body.to_string()),
        )
        .await;
        assert_eq!(response.status, 400, "{}", response.body);
        assert!(
            response.json()["error"].as_str().unwrap().contains(message),
            "{}",
            response.body
        );
    }
    assert!(planner.prompts.lock().unwrap().is_empty());
    agent.shutdown().await;
}

/// An owner sets, replaces and removes a shared folder's team plan through the API;
/// the running agent and `shares.json` follow, and bad plans change nothing.
#[tokio::test]
async fn the_owner_sets_and_removes_a_folders_team_plan_through_the_api() {
    let home = tempfile::tempdir().unwrap();
    let app = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "owner").unwrap();
    let mut shares = profile.shares().unwrap();
    shares.add("app", app.path(), Access::ReadOnly).unwrap();
    shares.save(&profile.shares_path()).unwrap();
    let mut config = AgentConfig::new("owner", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.shares = shares;
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile: profile.clone(),
        network: Network::Local,
        serving: true,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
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
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();
    let host = format!("127.0.0.1:{port}");
    let call = |method: &'static str, path: &'static str, body: Value| {
        let (host, token) = (host.clone(), token.to_owned());
        async move {
            let body = (!body.is_null()).then(|| body.to_string());
            request(port, method, path, &host, Some(&token), body.as_deref()).await
        }
    };
    let plan_of = |shares: Vec<proofkin::shares::Share>| {
        shares
            .into_iter()
            .find(|s| s.name == "app")
            .and_then(|s| s.team)
    };
    let in_state = || async {
        let state = call("GET", "/api/state", Value::Null).await.json();
        state["me"]["shares"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == "app")
            .map(|s| s["team"].clone())
            .unwrap()
    };
    let team = "/api/shares/app/team";

    let set = call(
        "PUT",
        team,
        serde_json::json!({ "plan": "build @bob {task}" }),
    )
    .await;
    assert_eq!(set.status, 200, "{}", set.body);
    assert_eq!(set.json(), serde_json::json!({ "name": "app", "steps": 1 }));
    assert_eq!(in_state().await, "build @bob {task}");
    assert_eq!(
        plan_of(profile.shares().unwrap().shares).as_deref(),
        Some("build @bob {task}")
    );
    assert_eq!(
        plan_of(agent.shares().shares).as_deref(),
        Some("build @bob {task}")
    );

    let two = "build @bob {task}\ncheck @bob review {task}";
    let replaced = call("PUT", team, serde_json::json!({ "plan": two })).await;
    assert_eq!(replaced.status, 200, "{}", replaced.body);
    assert_eq!(replaced.json()["steps"], 2);
    assert_eq!(in_state().await, two);

    let no_task = call("PUT", team, serde_json::json!({ "plan": "build @bob now" })).await;
    assert_eq!(no_task.status, 400, "{}", no_task.body);
    assert!(
        no_task.json()["error"].as_str().unwrap().contains("{task}"),
        "{}",
        no_task.body
    );
    let blank = call("PUT", team, serde_json::json!({ "plan": "  " })).await;
    assert_eq!(blank.status, 400, "{}", blank.body);
    let data = call(
        "PUT",
        "/api/shares/data/team",
        serde_json::json!({ "plan": "build @bob {task}" }),
    )
    .await;
    assert_eq!(data.status, 400, "{}", data.body);
    assert!(
        data.json()["error"].as_str().unwrap().contains("data"),
        "{}",
        data.body
    );
    assert_eq!(in_state().await, two);
    assert_eq!(
        plan_of(profile.shares().unwrap().shares).as_deref(),
        Some(two)
    );

    let unknown = call(
        "PUT",
        "/api/shares/nope/team",
        serde_json::json!({ "plan": "build @bob {task}" }),
    )
    .await;
    assert_eq!(unknown.status, 404, "{}", unknown.body);
    assert!(unknown.json()["error"].is_string());
    let unknown = call("DELETE", "/api/shares/nope/team", Value::Null).await;
    assert_eq!(unknown.status, 404, "{}", unknown.body);

    let removed = call("DELETE", team, Value::Null).await;
    assert_eq!(removed.status, 200, "{}", removed.body);
    assert_eq!(removed.json(), serde_json::json!({ "name": "app" }));
    assert!(in_state().await.is_null());
    assert_eq!(plan_of(profile.shares().unwrap().shares), None);
    assert_eq!(plan_of(agent.shares().shares), None);
}

/// An owner has a shared folder's model write the team plan of each team step through
/// the API, approved by them first if they like: the page's shares, the running agent
/// and `shares.json` follow and the activity says so; a written plan replaces it (and it
/// the plan), removing the team plan stops it, and a body that says neither, or both, is
/// refused with what to send.
#[tokio::test]
async fn the_owner_lets_a_folders_model_write_its_team_plans_through_the_api() {
    let home = tempfile::tempdir().unwrap();
    let app = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "owner").unwrap();
    let mut shares = profile.shares().unwrap();
    shares.add("app", app.path(), Access::ReadOnly).unwrap();
    shares.save(&profile.shares_path()).unwrap();
    let mut config = AgentConfig::new("owner", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.shares = shares;
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile: profile.clone(),
        network: Network::Local,
        serving: true,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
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
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();
    let host = format!("127.0.0.1:{port}");
    let call = |method: &'static str, path: &'static str, body: Value| {
        let (host, token) = (host.clone(), token.to_owned());
        async move {
            let body = (!body.is_null()).then(|| body.to_string());
            request(port, method, path, &host, Some(&token), body.as_deref()).await
        }
    };
    // What the folder does with team steps: its plan, whether its model writes them, and
    // whether its owner approves each, as the page has it, with the activity's last line
    // about it.
    let in_state = || async {
        let state = call("GET", "/api/state", Value::Null).await.json();
        let app = state["me"]["shares"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == "app")
            .cloned()
            .unwrap();
        let said = state["feed"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .filter_map(|f| f["text"].as_str())
            .find(|t| t.starts_with("'app'"))
            .unwrap_or_default()
            .to_owned();
        (
            app["team"].clone(),
            app["team_model"].clone(),
            app["team_approval"].clone(),
            said,
        )
    };
    let kept = |shares: Vec<proofkin::shares::Share>| {
        let app = shares.into_iter().find(|s| s.name == "app").unwrap();
        (app.team, app.team_model, app.team_approval)
    };
    let team = "/api/shares/app/team";
    let yes = Value::from(true);
    let model_writes = "'app' takes team steps; its model writes the team plan for each one";
    let approved = format!("{model_writes}, approved by you");

    let set = call(
        "PUT",
        team,
        serde_json::json!({ "model": true, "approve": true }),
    )
    .await;
    assert_eq!(set.status, 200, "{}", set.body);
    assert_eq!(
        set.json(),
        serde_json::json!({ "name": "app", "model": true, "approve": true })
    );
    assert_eq!(
        in_state().await,
        (Value::Null, yes.clone(), yes.clone(), approved.clone())
    );
    assert_eq!(kept(profile.shares().unwrap().shares), (None, true, true));
    assert_eq!(kept(agent.shares().shares), (None, true, true));

    let unapproved = call("PUT", team, serde_json::json!({ "model": true })).await;
    assert_eq!(unapproved.status, 200, "{}", unapproved.body);
    assert_eq!(unapproved.json()["approve"], false);
    assert_eq!(
        in_state().await,
        (
            Value::Null,
            yes.clone(),
            Value::Null,
            model_writes.to_owned()
        )
    );
    assert_eq!(kept(agent.shares().shares), (None, true, false));

    // A written plan replaces it, and the model replaces the plan.
    let plan = "build @bob {task}";
    let written = call("PUT", team, serde_json::json!({ "plan": plan })).await;
    assert_eq!(written.status, 200, "{}", written.body);
    let (team_plan, team_model, team_approval, _) = in_state().await;
    assert_eq!(
        (team_plan, team_model, team_approval),
        (Value::from(plan), Value::Null, Value::Null)
    );
    assert_eq!(
        kept(profile.shares().unwrap().shares),
        (Some(plan.to_owned()), false, false)
    );
    let again = call(
        "PUT",
        team,
        serde_json::json!({ "model": true, "approve": true }),
    )
    .await;
    assert_eq!(again.status, 200, "{}", again.body);
    assert_eq!(kept(agent.shares().shares), (None, true, true));

    // A body that says neither, or both, is refused with what to send, and changes nothing.
    for body in [
        serde_json::json!({}),
        serde_json::json!({ "approve": true }),
        serde_json::json!({ "plan": plan, "model": true }),
        serde_json::json!({ "plan": plan, "approve": true }),
    ] {
        let refused = call("PUT", team, body.clone()).await;
        assert_eq!(refused.status, 400, "{body}: {}", refused.body);
        assert!(
            refused.json()["error"]
                .as_str()
                .unwrap()
                .contains("\"model\": true"),
            "{body}: {}",
            refused.body
        );
    }
    assert_eq!(in_state().await, (Value::Null, yes.clone(), yes, approved));
    assert_eq!(kept(profile.shares().unwrap().shares), (None, true, true));
    let data = call(
        "PUT",
        "/api/shares/data/team",
        serde_json::json!({ "model": true }),
    )
    .await;
    assert_eq!(data.status, 400, "{}", data.body);
    assert!(
        data.json()["error"].as_str().unwrap().contains("data"),
        "{}",
        data.body
    );
    let unknown = call(
        "PUT",
        "/api/shares/nope/team",
        serde_json::json!({ "model": true }),
    )
    .await;
    assert_eq!(unknown.status, 404, "{}", unknown.body);

    // Removing the team plan stops its model writing them.
    let removed = call("DELETE", team, Value::Null).await;
    assert_eq!(removed.status, 200, "{}", removed.body);
    assert_eq!(
        in_state().await,
        (
            Value::Null,
            Value::Null,
            Value::Null,
            "'app' no longer takes team steps".to_owned()
        )
    );
    assert_eq!(kept(profile.shares().unwrap().shares), (None, false, false));
    assert_eq!(kept(agent.shares().shares), (None, false, false));
}

/// A team step in the web UI: the boss's task shows the lead's team run and its
/// steps (signed), the lead's page shows that team run as a plan of its own, marked
/// for the boss, and the boss sees how busy the lead is.
#[tokio::test]
async fn team_runs_show_on_the_bosss_step_and_the_leads_page() {
    let home = tempfile::tempdir().unwrap();
    let app = tempfile::tempdir().unwrap();
    let (boss_key, lead_key, member_key) = (
        SecretKey::generate(),
        SecretKey::generate(),
        SecretKey::generate(),
    );
    let trust = |name: &str, key: &SecretKey, delegate: bool, access: Access, shares: &[&str]| {
        TrustedPeer {
            name: name.into(),
            id: key.public(),
            addrs: Default::default(),
            can_delegate: delegate,
            can_upgrade: false,
            can_control: false,
            paused: false,
            tasks_per_hour: 100,
            access,
            shares: shares.iter().map(|s| (*s).to_owned()).collect(),
            m365: None,
            own: false,
            github: None,
            agents: Vec::new(),
        }
    };
    let local = |config: &mut AgentConfig| {
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
    };
    let mut member = AgentConfig::new("member", member_key.clone());
    local(&mut member);
    member
        .trust
        .allow(trust("lead", &lead_key, true, Access::ReadOnly, &["data"]));
    member.executor = Some(Arc::new(Echo));
    member.shares = ShareStore::with_data(home.path().join("member-data"));
    let (member, _me) = Agent::bind(member).await.unwrap();

    let lead_profile = Profile::open_in(home.path(), "lead").unwrap();
    let mut lead = AgentConfig::new("lead", lead_key.clone());
    local(&mut lead);
    lead.trust.allow(trust(
        "boss",
        &boss_key,
        true,
        Access::WorkspaceWrite,
        &["data", "app"],
    ));
    lead.trust
        .allow(trust("member", &member_key, false, Access::ReadOnly, &[]));
    lead.executor = Some(Arc::new(Echo));
    lead.shares = ShareStore::with_data(home.path().join("lead-data"));
    lead.shares.add("app", app.path(), Access::Full).unwrap();
    lead.shares
        .set_team("app", Some("dev @member {task}".into()))
        .unwrap();
    lead.team = Some(Arc::new(proofkin::team::TeamRunner::new(
        lead_profile.clone(),
    )));
    let (lead, lead_events) = Agent::bind(lead).await.unwrap();

    let mut boss = AgentConfig::new("boss", boss_key);
    local(&mut boss);
    boss.trust
        .allow(trust("lead", &lead_key, false, Access::ReadOnly, &[]));
    let (boss, boss_events) = Agent::bind(boss).await.unwrap();
    lead.connect(member.addr()).await.unwrap();
    boss.connect(lead.addr()).await.unwrap();
    tokio::time::timeout(wait(), async {
        while lead.peers().len() < 2 || boss.peers().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    let ui_for = |agent: &Agent, events, profile: Profile| {
        let info = UiInfo {
            profile,
            network: Network::Local,
            serving: true,
            access: Access::ReadOnly,
            workspace: home.path().to_path_buf(),
            providers: Vec::new(),
            accounts: Vec::new(),
            workers: None,
        };
        ui::start(
            agent.clone(),
            events,
            info,
            None,
            "127.0.0.1:0".parse().unwrap(),
        )
    };
    let address = |url: &str| {
        let rest = url.strip_prefix("http://127.0.0.1:").unwrap();
        let (port, token) = rest.split_once("/#t=").unwrap();
        (port.parse::<u16>().unwrap(), token.to_owned())
    };
    let boss_ui = ui_for(
        &boss,
        boss_events,
        Profile::open_in(home.path(), "boss").unwrap(),
    )
    .await
    .unwrap();
    let lead_ui = ui_for(&lead, lead_events, lead_profile).await.unwrap();
    let (boss_port, boss_token) = address(&boss_ui.url);
    let (lead_port, lead_token) = address(&lead_ui.url);
    let state = |port: u16, token: String| async move {
        request(
            port,
            "GET",
            "/api/state",
            &format!("127.0.0.1:{port}"),
            Some(&token),
            None,
        )
        .await
        .json()
    };

    let text = serde_json::json!({ "text": "build team @lead:app make the thing" });
    let started = request(
        boss_port,
        "POST",
        "/api/plans",
        &format!("127.0.0.1:{boss_port}"),
        Some(&boss_token),
        Some(&text.to_string()),
    )
    .await;
    assert_eq!(started.status, 200, "{}", started.body);
    let step = tokio::time::timeout(wait(), async {
        loop {
            let s = state(boss_port, boss_token.clone()).await;
            if let Some(t) = s["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["step"] == "build" && t["status"] == "done")
            {
                return t.clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the team step ends");
    assert_eq!(step["evidence"], "verified", "{step}");
    assert_eq!(
        step["team_step"], true,
        "shown as a team step, not a model's task"
    );
    assert_eq!(step["team"]["lead"], "lead");
    let dev = &step["team"]["steps"][0];
    assert_eq!(
        (&dev["id"], &dev["status"], &dev["target"], &dev["signed"]),
        (
            &serde_json::json!("dev"),
            &serde_json::json!("done"),
            &serde_json::json!("member"),
            &serde_json::json!(true)
        ),
        "{step}"
    );
    let run = step["team"]["run"].as_str().unwrap().to_owned();

    // The lead's page has the team run as a plan of its own, for the boss.
    let ran = tokio::time::timeout(wait(), async {
        loop {
            let s = state(lead_port, lead_token.clone()).await;
            if let Some(t) = s["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["step"] == "dev" && t["run"] == run.as_str())
            {
                return t.clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the lead shows its team run");
    assert_eq!(
        (&ran["for_peer"], &ran["status"], &ran["target"]),
        (
            &serde_json::json!("boss"),
            &serde_json::json!("done"),
            &serde_json::json!("member")
        ),
        "{ran}"
    );
    assert!(ran["plan"].is_u64());
    // The boss sees how busy the lead is (it serves tasks).
    let peers = state(boss_port, boss_token.clone()).await["peers"].clone();
    assert_eq!(peers[0]["load"]["slots"], 2, "{peers}");
    boss.shutdown().await;
    lead.shutdown().await;
    member.shutdown().await;
}

/// A Work IQ that answers every search with `results` (the `structuredContent` of `retrieve`).
#[derive(Debug)]
struct SearchResults(Vec<Value>);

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

fn found_file(id: &str, label: &str, text: &str, protection: &str) -> Value {
    serde_json::json!({
        "id": id,
        "markdown": text,
        "entityType": "file",
        "contentProtection": protection,
        "sensitivityLabel": { "displayName": label },
        "relevanceScore": 0.5,
    })
}

/// A UI whose Work IQ answers with `results`: its profile, agent, port and token.
async fn ui_with_work_results(
    home: &std::path::Path,
    results: Vec<Value>,
) -> (Profile, Agent, u16, String) {
    ui_with_work(home, Arc::new(SearchResults(results))).await
}

/// A UI whose Work IQ is `work`: its profile, agent, port and token.
async fn ui_with_work(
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

async fn import_workiq(port: u16, token: Option<&str>, body: Value) -> Response {
    let host = format!("127.0.0.1:{port}");
    let body = body.to_string();
    request(
        port,
        "POST",
        "/api/kb/import/workiq",
        &host,
        token,
        Some(&body),
    )
    .await
}

#[tokio::test]
async fn the_workiq_import_route_saves_a_marked_topic_and_needs_replace_to_overwrite() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) = ui_with_work_results(
        home.path(),
        vec![
            found_file("f1", "General", "Launch is in May.", "allowed"),
            found_file("f2", "Confidential", "Budget is four million.", "allowed"),
            found_file("f3", "General", "Hidden.", "blocked"),
        ],
    )
    .await;
    let token = Some(token.as_str());

    let anonymous = import_workiq(port, None, serde_json::json!({})).await;
    assert_eq!(anonymous.status, 401, "token-guarded");

    let body = serde_json::json!({ "topic": "launch", "query": "the launch", "from": "files" });
    let done = import_workiq(port, token, body).await;
    assert_eq!(done.status, 200, "{}", done.body);
    let answer = done.json();
    assert_eq!(answer["topic"], "launch");
    assert_eq!(
        (answer["kept"].as_u64(), answer["withheld"].as_u64()),
        (Some(2), Some(1))
    );
    assert_eq!(
        answer["labels"],
        serde_json::json!(["Confidential", "General"])
    );
    let text = profile.knowledge().read("launch").unwrap();
    assert_eq!(
        proofkin::knowledge::parse_mark(&text),
        Some(vec!["Confidential".to_owned(), "General".to_owned()])
    );
    assert!(text.contains("query: the launch\n"), "{text}");
    assert!(text.contains("<!-- source: Work IQ retrieve -->"), "{text}");

    let again = import_workiq(
        port,
        token,
        serde_json::json!({ "topic": "launch", "query": "more" }),
    )
    .await;
    assert_eq!(again.status, 400);
    assert!(again.json()["error"].as_str().unwrap().contains("replace"));
    assert_eq!(profile.knowledge().read("launch").unwrap(), text);

    let replaced = import_workiq(
        port,
        token,
        serde_json::json!({ "topic": "launch", "query": "more", "replace": true }),
    )
    .await;
    assert_eq!(replaced.status, 200, "{}", replaced.body);
    let text = profile.knowledge().read("launch").unwrap();
    assert!(text.contains("query: more\n"), "{text}");

    let bad = import_workiq(
        port,
        token,
        serde_json::json!({ "topic": "x", "query": "q", "from": "slack" }),
    )
    .await;
    assert_eq!(bad.status, 400);
    assert!(bad.json()["error"].as_str().unwrap().contains("slack"));
    agent.shutdown().await;
}

const SPEC_DOCUMENT: &str = "# Albums\n\nFR-001: Users can share an album.\n";

/// A Work IQ whose every document is `SPEC_DOCUMENT`, a Markdown spec labelled General.
#[derive(Debug)]
struct SpecDocument;

/// A tool result whose structured content is `content`.
fn structured(content: Value) -> proofkin::workiq::ToolResult {
    proofkin::workiq::ToolResult {
        content: Vec::new(),
        structured_content: Some(content),
        is_error: false,
        ids: proofkin::workiq::RequestIds::default(),
    }
}

#[async_trait]
impl proofkin::workiq::context::WorkContext for SpecDocument {
    async fn retrieve(
        &self,
        _context: &proofkin::workiq::audit::CallContext,
        _query: &str,
        _strategy: &str,
        _capabilities: &[&str],
    ) -> anyhow::Result<proofkin::workiq::ToolResult> {
        anyhow::bail!("this Work IQ only has documents")
    }

    async fn fetch(
        &self,
        _context: &proofkin::workiq::audit::CallContext,
        _entity_urls: &[&str],
    ) -> anyhow::Result<proofkin::workiq::ToolResult> {
        let data = serde_json::json!({
            "name": "Albums.md", "size": SPEC_DOCUMENT.len(),
            "file": { "mimeType": "text/markdown" },
            "sensitivityLabel": { "displayName": "General" },
        });
        let item = serde_json::json!({ "statusCode": 200, "data": data });
        Ok(structured(serde_json::json!({ "results": [item] })))
    }

    async fn fetch_blob(
        &self,
        _context: &proofkin::workiq::audit::CallContext,
        _path: &str,
    ) -> anyhow::Result<proofkin::workiq::ToolResult> {
        let content = data_encoding::BASE64.encode(SPEC_DOCUMENT.as_bytes());
        Ok(structured(serde_json::json!({
            "statusCode": 200, "contentType": "text/markdown", "blobName": "Albums.md",
            "sizeBytes": SPEC_DOCUMENT.len(), "base64Content": content,
        })))
    }
}

#[tokio::test]
async fn plan_mode_imports_a_spec_document_from_sharepoint_through_work_iq() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) = ui_with_work(home.path(), Arc::new(SpecDocument)).await;
    let host = format!("127.0.0.1:{port}");
    let path = "/api/playbooks/implement-speckit";
    let link = "https://contoso.sharepoint.com/sites/Team/Shared%20Documents/Albums.md";
    let vars = serde_json::json!({ "spec": link, "peer": "alice" });
    let body = serde_json::json!({ "vars": vars }).to_string();
    let filled = request(port, "POST", path, &host, Some(&token), Some(&body)).await;
    assert_eq!(filled.status, 200, "{}", filled.body);

    // Its requirement is the plan's claim, and it is saved as a topic marked with its label.
    let filled = filled.json();
    let text = filled["text"].as_str().unwrap();
    let claim = "claim: FR-001 Users can share an album.\n";
    assert!(text.contains(claim), "{text}");
    let imported = format!("// Imported from {link}. ");
    assert!(text.contains(&imported), "{text}");
    assert_eq!(filled["knowledge"], serde_json::json!(["spec-albums"]));
    let topic = profile.knowledge().read("spec-albums").unwrap();
    assert_eq!(
        proofkin::knowledge::parse_mark(&topic),
        Some(vec!["General".to_owned()])
    );
    let summary = filled["notes"][0].as_str().unwrap();
    let label = "Its sensitivity label is General";
    assert!(summary.contains(label), "{summary}");

    // A link off SharePoint and OneDrive is refused, in the server's words.
    let vars = serde_json::json!({ "spec": "https://example.com/Albums.md", "peer": "alice" });
    let body = serde_json::json!({ "vars": vars }).to_string();
    let refused = request(port, "POST", path, &host, Some(&token), Some(&body)).await;
    assert_eq!(refused.status, 400);
    let error = refused.json()["error"].as_str().unwrap().to_owned();
    let off = "is not a SharePoint or OneDrive link";
    assert!(error.contains(off), "{error}");
    agent.shutdown().await;
}

#[tokio::test]
async fn the_workiq_import_route_writes_nothing_when_every_result_was_withheld() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) = ui_with_work_results(
        home.path(),
        vec![found_file("f1", "General", "Hidden.", "blocked")],
    )
    .await;
    let refused = import_workiq(
        port,
        Some(&token),
        serde_json::json!({ "topic": "launch", "query": "q" }),
    )
    .await;
    assert_eq!(refused.status, 400);
    let error = refused.json()["error"].as_str().unwrap().to_owned();
    assert!(
        error.contains("1 in all") && error.contains("blocked"),
        "{error}"
    );
    assert!(profile.knowledge().list().is_empty());
    agent.shutdown().await;
}

/// The Knowledge section imports from Microsoft 365: its button opens a dialog with the
/// topic, what to look for, where to look and whether to replace the topic, which says the
/// topic keeps where it came from, closes with Escape and Cancel, shows the route's answer or
/// error, and sends what the import route takes (by default all of Microsoft 365); the
/// knowledge list then has the topic, with its labels.
#[tokio::test]
async fn the_knowledge_section_imports_from_microsoft_365_through_a_dialog() {
    let home = tempfile::tempdir().unwrap();
    let (_, agent, port, token) = ui_with_work_results(
        home.path(),
        vec![
            found_file("f1", "General", "Launch is in May.", "allowed"),
            found_file("f2", "General", "Hidden.", "blocked"),
        ],
    )
    .await;
    let host = format!("127.0.0.1:{port}");
    let page = request(port, "GET", "/", &host, None, None).await.body;
    let at = |needle: &str| page.find(needle).expect(needle);
    let kb = at(r#"<section class="runs-panel" aria-labelledby="kb-h">"#);
    let section = &page[kb..kb + page[kb..].find("</section>").unwrap()];
    assert!(
        section.contains(r#"id="kb-import-btn">Import from Microsoft 365</button>"#),
        "{section}"
    );
    let start = at(r#"<dialog id="kb-import-dialog""#);
    let dialog = &page[start..start + page[start..].find("</dialog>").unwrap()];
    for words in [
        "<span>Topic name</span>",
        "<span>What to look for</span>",
        r#"maxlength="1000""#,
        "<legend>Where to look</legend>",
        "<span>Replace the topic if it exists</span>",
        "The topic keeps where it came from: Microsoft 365, with the sensitivity labels of what it",
        "it goes only to peers whose Microsoft 365 grant covers those labels",
        r#"<p class="small" id="kb-import-result" role="status"></p>"#,
        r#"<p class="form-error" id="kb-import-error" role="alert"></p>"#,
        r#"<button type="button" class="btn" id="kb-import-cancel">Cancel</button>"#,
        r#"<button type="submit" class="btn primary" id="kb-import-submit">Import topic</button>"#,
    ] {
        assert!(dialog.contains(words), "{words}: {dialog}");
    }
    let app = request(port, "GET", "/app.js", &host, None, None)
        .await
        .body;
    let guarded = regex::Regex::new(r"for \(const id of \[([^\]]+)\]\) guardDialog")
        .unwrap()
        .captures(&app)
        .expect("app.js guards its dialogs")[1]
        .to_owned();
    assert!(guarded.contains("\"#kb-import-dialog\""), "{guarded}");
    let closes = concat!(
        r##"$("#kb-import-cancel").addEventListener("click", "##,
        r##"() => $("#kb-import-dialog").close());"##,
    );
    assert!(app.contains(closes), "Cancel doesn't close the dialog");
    // An element app.js looks up that isn't on the page stops it starting: the button is in
    // the Knowledge section, the rest in the dialog.
    let ids = regex::Regex::new(r##""#(kb-import[\w-]*)"##)
        .unwrap()
        .captures_iter(&app)
        .map(|c| c[1].to_owned())
        .collect::<std::collections::BTreeSet<_>>();
    assert!(ids.len() >= 10, "{ids:?}");
    for id in ids.iter().filter(|id| *id != "kb-import-btn") {
        assert!(
            dialog.contains(&format!(r#"id="{id}""#)),
            "#{id} isn't in the dialog"
        );
    }
    assert!(
        app.contains(r#"api("/api/kb/import/workiq""#),
        "the dialog doesn't import"
    );

    // What the dialog sends unless told otherwise: all of Microsoft 365, not replacing.
    let body = serde_json::json!({
        "topic": "launch",
        "query": "the launch",
        "from": "all",
        "replace": false,
    });
    let done = import_workiq(port, Some(&token), body).await;
    assert_eq!(done.status, 200, "{}", done.body);
    assert_eq!(
        done.json(),
        serde_json::json!({ "topic": "launch", "kept": 1, "withheld": 1, "labels": ["General"] })
    );
    let ops = call_ui(port, Some(&token), "GET", "/api/ops", Value::Null)
        .await
        .json();
    let topic = ops["knowledge"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "launch")
        .cloned()
        .expect("the knowledge list has the topic");
    assert_eq!(topic["workiq"], serde_json::json!(["General"]));
    agent.shutdown().await;
}

/// The knowledge list's entry for `name` in the ops view.
async fn listed_topic(port: u16, token: &str, name: &str) -> Value {
    let ops = call_ui(port, Some(token), "GET", "/api/ops", Value::Null)
        .await
        .json();
    ops["knowledge"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == name)
        .cloned()
        .unwrap_or_else(|| panic!("the knowledge list has no {name}: {ops}"))
}

/// An import from Microsoft 365 keeps readable text (people as "Name <email>", no JSON
/// escapes or Markdown escapes), and says when it cut it: the topic ends with a line saying
/// where and about how much wasn't kept, the import's answer says so with what to do, and the
/// knowledge list marks the topic cut. Keeping 64,000 characters keeps it whole, asking for
/// 1 result keeps the most relevant one, and sizes out of bounds are refused in plain words
/// before anything is searched.
#[tokio::test]
async fn importing_from_microsoft_365_says_where_it_cut_and_keeps_more_or_fewer_when_asked() {
    let home = tempfile::tempdir().unwrap();
    let escaped = concat!(
        "**Organizer:** {\"emailAddress\":{\"name\":\"Ada Lovelace\",",
        "\"address\":\"ada@contoso.example\"}}\n",
        "**Location:** null\n",
        "\\u003CPerson\\u003EAda Lovelace\\u003C/Person\\u003E moved the launch \\[to May\\].",
    );
    let (profile, agent, port, token) = ui_with_work_results(
        home.path(),
        vec![
            found_file("f1", "General", &"L".repeat(3_000), "allowed"),
            found_file("f2", "General", escaped, "allowed"),
        ],
    )
    .await;
    let read = |topic: &str| profile.knowledge().read(topic).unwrap();

    let cut = import_workiq(
        port,
        Some(&token),
        json!({ "topic": "launch", "query": "the launch", "max_chars": 1000 }),
    )
    .await;
    assert_eq!(cut.status, 200, "{}", cut.body);
    let said = cut.json();
    assert_eq!(said["kept"], 1);
    assert_eq!(said.get("not_asked"), None);
    let note = said["cut"].as_str().expect("the answer says it was cut");
    assert!(
        note.starts_with(concat!(
            "Cut at 1,000 characters: the first result stops at \"[… cut here]\", ",
            "and 1 more result was left out. About ",
        )),
        "{note}"
    );
    assert!(
        note.ends_with(concat!(
            " more characters were not kept. Import again keeping more characters ",
            "(up to 64,000), or asking for fewer results.",
        )),
        "{note}"
    );
    let text = read("launch");
    let line = format!("[{}]", &note[..note.find(" Import again").unwrap()]);
    assert!(text.trim_end().ends_with(&line), "{text}");
    assert!(text.contains(&format!("{}\n[… cut here]", "L".repeat(1_000))));
    assert!(!text.contains(&"L".repeat(1_001)));
    assert_eq!(listed_topic(port, &token, "launch").await["cut"], true);

    let whole = import_workiq(
        port,
        Some(&token),
        json!({ "topic": "launch", "query": "the launch", "replace": true, "max_chars": 64000 }),
    )
    .await;
    assert_eq!(whole.status, 200, "{}", whole.body);
    assert_eq!(
        whole.json(),
        json!({ "topic": "launch", "kept": 2, "withheld": 0, "labels": ["General"] })
    );
    let text = read("launch");
    assert!(text.contains(&"L".repeat(3_000)));
    assert!(
        !text.contains("[Cut at") && !text.contains("cut here]"),
        "{text}"
    );
    assert!(
        text.contains(concat!(
            "**Organizer:** Ada Lovelace <ada@contoso.example>\n",
            "Ada Lovelace moved the launch [to May].",
        )),
        "{text}"
    );
    for raw in ["\\u003C", "<Person>", "emailAddress", "\\[", "Location"] {
        assert!(!text.contains(raw), "{raw}: {text}");
    }
    assert_eq!(listed_topic(port, &token, "launch").await.get("cut"), None);

    let first = import_workiq(
        port,
        Some(&token),
        json!({ "topic": "first", "query": "the launch", "max_results": 1 }),
    )
    .await;
    assert_eq!(first.status, 200, "{}", first.body);
    assert_eq!(
        first.json(),
        json!({
            "topic": "first", "kept": 1, "withheld": 0, "labels": ["General"], "not_asked": 1,
        })
    );
    assert!(
        !read("first").contains("Ada"),
        "the less relevant result is left out"
    );

    for (keep, says) in [
        (
            json!({ "max_chars": 500 }),
            "keep from 1,000 to 64,000 characters (16,000 by default), not 500",
        ),
        (
            json!({ "max_chars": 64001 }),
            "keep from 1,000 to 64,000 characters (16,000 by default), not 64,001",
        ),
        (
            json!({ "max_results": 0 }),
            "ask for at least 1 result, or leave the number of results empty for all",
        ),
    ] {
        let mut body = json!({ "topic": "refused", "query": "the launch" });
        body.as_object_mut()
            .unwrap()
            .extend(keep.as_object().unwrap().clone());
        let refused = import_workiq(port, Some(&token), body).await;
        assert_eq!(refused.status, 400, "{}", refused.body);
        assert_eq!(refused.json()["error"], says);
    }
    assert!(profile.knowledge().read("refused").is_err());
    agent.shutdown().await;
}

/// The Import from Microsoft 365 dialog (tests/kb_import.test.cjs, on the page's own scripts
/// against a web UI whose Work IQ finds a long result and a short one): it refuses sizes out
/// of bounds inline, on the field; keeping 1,000 characters says where it cut, and the
/// knowledge list shows "cut" next to the size (and says it to a screen reader); 64,000
/// keeps all, unmarked; asking for 1 result says the rest were left out; closed while it
/// runs, the toast says it all.
#[tokio::test]
async fn the_import_dialog_keeps_more_or_fewer_results_and_the_list_says_cut() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) = ui_with_work_results(
        home.path(),
        vec![
            found_file("f1", "General", &"L".repeat(3_000), "allowed"),
            found_file("f2", "General", "Second result.", "allowed"),
        ],
    )
    .await;
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/kb_import.test.cjs");
    let out = tokio::process::Command::new("node")
        .arg(cases)
        .arg(format!("http://127.0.0.1:{port}"))
        .arg(&token)
        .output()
        .await
        .expect("node must be installed to run the import dialog tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
    assert_eq!(
        profile.knowledge().names(),
        ["cut-one", "first", "toasted", "whole"]
    );
    agent.shutdown().await;
}

/// A saved run answers, for each of its steps that had Microsoft 365 work context, where it
/// came from: the sources, their labels, and how many results were kept and withheld, which
/// the run dialog shows. Never the context itself: the run keeps it in its folder, and
/// nothing of it reaches the page.
#[tokio::test]
async fn a_run_answers_its_steps_microsoft_365_sources_but_never_what_they_said() {
    use proofkin::plan::WorkRecord;
    use proofkin::workiq::content::Source;
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "owner").unwrap();
    let text = "find @alice workiq=all Summarize the launch\n\
                notes after find @alice Write the launch notes";
    let plan = proofkin::plan::Plan::parse(text).unwrap();
    let mut run = proofkin::runs::RunRecord::new(
        "owner",
        &SecretKey::generate().public().to_string(),
        text,
        &plan,
        &std::collections::BTreeMap::new(),
        proofkin::runs::unix_now() - 60,
    );
    run.id = "run-1".into();
    // What step find's search found: two results kept, whose text went into its prompt, and
    // one withheld.
    let context = "### From Microsoft 365\nThe budget is four million; the launch moves to May.";
    let link = "https://contoso.sharepoint.com/sites/launch/Plan.docx";
    run.workiq.insert(
        "find".into(),
        WorkRecord {
            sources: vec![
                Source {
                    title: "Launch plan.docx".into(),
                    kind: "file".into(),
                    label: "General".into(),
                    link: Some(link.into()),
                },
                Source {
                    title: "Re: launch date".into(),
                    kind: "email".into(),
                    label: "General".into(),
                    link: None,
                },
            ],
            labels: vec!["General".into()],
            kept: 2,
            withheld: 1,
            request_ids: "req-1".into(),
            grounding_fallback: true,
            sha256: proofkin::evidence::sha256_hex(context.as_bytes()),
            text: context.into(),
            ..WorkRecord::default()
        },
    );
    run.save(&profile.runs_dir()).unwrap();
    let kept = profile.runs_dir().join("run-1").join("find.workiq.md");
    assert_eq!(std::fs::read_to_string(kept).unwrap(), context);

    let (agent, port, token) = ui_of(home.path(), "owner").await;
    let path = "/api/runs/run-1";
    let anonymous = call_ui(port, None, "GET", path, Value::Null).await;
    assert_eq!(anonymous.status, 401, "{}", anonymous.body);
    let answer = call_ui(port, Some(&token), "GET", path, Value::Null).await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(
        answer.json()["workiq"],
        serde_json::json!([{
            "step": "find",
            "sources": [
                { "title": "Launch plan.docx", "kind": "file", "label": "General", "link": link },
                { "title": "Re: launch date", "kind": "email", "label": "General", "link": null },
            ],
            "labels": ["General"],
            "kept": 2,
            "withheld": 1,
            "fallback_note": concat!(
                "Work IQ's copilot search failed with its generic error, ",
                "so it searched again with grounding, without connectors.",
            ),
        }]),
        "only the step that had some, with its fallback but without its text"
    );
    for words in ["four million", "moves to May", "From Microsoft 365"] {
        assert!(!answer.body.contains(words), "{words}: {}", answer.body);
    }

    // The run dialog shows them between the run's work and its report.
    let page = call_ui(port, None, "GET", "/", Value::Null).await.body;
    let at = |needle: &str| page.find(needle).expect(needle);
    let place = at(r#"<div id="run-workiq""#);
    assert!(at(r#"<dialog id="run-dialog""#) < at(r#"id="run-pulls""#));
    assert!(at(r#"id="run-pulls""#) < place);
    assert!(place < at(r#"id="run-report""#));
    let app = call_ui(port, None, "GET", "/app.js", Value::Null)
        .await
        .body;
    assert!(
        app.contains("renderRunWorkiq(run.workiq ?? [])"),
        "the run dialog doesn't show them"
    );
    assert!(
        app.contains("w.fallback_note"),
        "the sources line omits the fallback"
    );
    agent.shutdown().await;
}

/// The owner signs in to Work IQ while the agent runs (`proofkin auth login workiq` in
/// another process): the web UI's plan check, plans and imports use the sign-in at once.
#[tokio::test]
async fn a_workiq_sign_in_made_while_the_agent_runs_counts_at_once() {
    let home = tempfile::tempdir().unwrap();
    let (_, agent, port, token) = ui_with_work_results(home.path(), Vec::new()).await;
    let check = || async {
        let host = format!("127.0.0.1:{port}");
        let body = serde_json::json!({ "text": "decisions @workiq What did we decide?" });
        request(
            port,
            "POST",
            "/api/plans/check",
            &host,
            Some(&token),
            Some(&body.to_string()),
        )
        .await
        .json()
    };
    let before = check().await;
    assert_eq!(before["ok"], false, "{before}");
    assert!(
        before["problems"][0]["message"]
            .as_str()
            .unwrap()
            .contains("needs this profile's Work IQ sign-in"),
        "{before}"
    );

    let mut signed_in = Profile::open_in(home.path(), "owner").unwrap();
    signed_in.config.workiq = Some(proofkin::profile::WorkIqAccount {
        connection: proofkin::profile::WorkIqConnection::Cli {
            account: Some("ada@contoso.example".into()),
            program: None,
        },
        upn: "ada@contoso.example".into(),
        display_name: "ada@contoso.example".into(),
        tenant_id: "unknown".into(),
        added: 0,
    });
    signed_in.save().unwrap();
    let after = check().await;
    assert_eq!(after["ok"], true, "{after}");
    agent.shutdown().await;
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
fn fake_workiq_cli_at(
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
async fn call_ui(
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

/// The page's Work IQ account, only with the access token: signed in through a Work IQ CLI
/// at a path of its own, checked by the doctor, given budgets, and signed out again.
#[tokio::test]
async fn the_workiq_api_signs_in_through_the_cli_runs_the_doctor_sets_budgets_and_signs_out() {
    let name = "proofkin-ui-test-workiq";
    let home = tempfile::tempdir().unwrap();
    let (bin, cli_state) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let cli = fake_workiq_cli_at(bin.path(), cli_state.path(), "ok");
    let (agent, port, token) = ui_of(home.path(), name).await;
    let call = |method: &'static str, path: &'static str, body: Value| {
        let token = token.clone();
        async move { call_ui(port, Some(&token), method, path, body).await }
    };
    let sign_in = serde_json::json!({
        "account": "ada@contoso.example",
        "cli_path": cli.display().to_string(),
    });
    let budget = serde_json::json!({ "per_day": 50, "per_run": 5 });

    for (method, path, body) in [
        ("GET", "/api/workiq", Value::Null),
        ("POST", "/api/workiq/sign-in", sign_in.clone()),
        ("POST", "/api/workiq/doctor", Value::Null),
        ("PUT", "/api/workiq/budget", budget.clone()),
        ("DELETE", "/api/workiq", Value::Null),
    ] {
        let anonymous = call_ui(port, None, method, path, body).await;
        assert_eq!(anonymous.status, 401, "{method} {path}: {}", anonymous.body);
    }

    let before = call("GET", "/api/workiq", Value::Null).await.json();
    assert_eq!(before["signed_in"], false, "{before}");
    for field in ["line", "connection", "user", "cli", "not_used"] {
        assert!(before[field].is_null(), "{field}: {before}");
    }
    assert_eq!(before["holder"], name);
    assert_eq!(before["own"], true);
    assert_eq!(before["changes"], false, "{before}");
    assert_eq!(
        before["hint"],
        format!("proofkin auth login workiq --profile {name}")
    );

    let signed_in = call("POST", "/api/workiq/sign-in", sign_in).await;
    assert_eq!(signed_in.status, 200, "{}", signed_in.body);
    let line = "ada@contoso.example through the Work IQ CLI";
    assert_eq!(
        signed_in.json(),
        serde_json::json!({ "who": "ada@contoso.example", "line": line })
    );

    let after = call("GET", "/api/workiq", Value::Null).await.json();
    assert_eq!(after["signed_in"], true, "{after}");
    assert_eq!(after["line"], line);
    assert_eq!(after["connection"], "cli");
    assert_eq!(after["user"], "ada@contoso.example");
    let path = cli.display().to_string();
    assert_eq!(
        after["cli"],
        serde_json::json!({ "account": "ada@contoso.example", "path": path })
    );
    let usage = &after["usage"];
    assert_eq!(usage["today"], 0, "{after}");
    assert_eq!(usage["per_day"], 200, "{after}");
    assert_eq!(usage["per_run"], 25, "{after}");
    assert_eq!(usage["runs"], serde_json::json!({}), "{after}");
    let day = usage["day"].as_str().unwrap();
    assert!(
        chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").is_ok(),
        "{after}"
    );

    let doctor = call("POST", "/api/workiq/doctor", Value::Null).await;
    assert_eq!(doctor.status, 200, "{}", doctor.body);
    let report = doctor.json();
    assert_eq!(report["profile"], name);
    assert_eq!(report["ok"], true, "{report}");
    let checks = report["checks"].as_array().unwrap();
    let column = |key: &str| -> Vec<Value> { checks.iter().map(|c| c[key].clone()).collect() };
    assert_eq!(
        column("name"),
        ["discovery", "sign-in", "token", "tools", "retrieve"],
        "{report}"
    );
    assert_eq!(
        column("result"),
        ["skipped", "ok", "skipped", "ok", "ok"],
        "{report}"
    );
    assert_eq!(report["checks"][1]["detail"], line);

    let neither = call("PUT", "/api/workiq/budget", serde_json::json!({})).await;
    assert_eq!(neither.status, 400, "{}", neither.body);
    assert!(neither.body.contains("--per-day"), "{}", neither.body);
    let zero = serde_json::json!({ "per_day": 0, "per_run": 5 });
    let zero = call("PUT", "/api/workiq/budget", zero).await;
    assert_eq!(zero.status, 400, "{}", zero.body);
    assert!(zero.body.contains("at least one call"), "{}", zero.body);
    let set = call("PUT", "/api/workiq/budget", budget).await;
    assert_eq!(set.status, 200, "{}", set.body);
    assert_eq!(
        set.json(),
        serde_json::json!({ "per_day": 50, "per_run": 5 })
    );
    let budgeted = call("GET", "/api/workiq", Value::Null).await.json();
    let usage = &budgeted["usage"];
    assert_eq!(usage["per_day"], 50, "{budgeted}");
    assert_eq!(usage["per_run"], 5, "{budgeted}");
    // The doctor's retrieve counts against the budget (unless the day changed since).
    if usage["day"] == after["usage"]["day"] {
        assert_eq!(usage["today"], 1, "{budgeted}");
    }

    let state = call("GET", "/api/state", Value::Null).await.json();
    let feed = state["feed"].to_string();
    assert!(
        feed.contains("Work IQ signed in through the Work IQ CLI as ada@contoso.example"),
        "{feed}"
    );

    let signed_out = call("DELETE", "/api/workiq", Value::Null).await;
    assert_eq!(signed_out.status, 200, "{}", signed_out.body);
    let gone = call("GET", "/api/workiq", Value::Null).await.json();
    assert_eq!(gone["signed_in"], false, "{gone}");
    assert!(gone["line"].is_null() && gone["cli"].is_null(), "{gone}");
    // The budgets outlive the account.
    assert_eq!(gone["usage"]["per_day"], 50, "{gone}");
    let again = call("DELETE", "/api/workiq", Value::Null).await;
    assert_eq!(again.status, 400, "{}", again.body);
    assert!(again.body.contains("not signed in"), "{}", again.body);
    let state = call("GET", "/api/state", Value::Null).await.json();
    let feed = state["feed"].to_string();
    assert!(feed.contains("Work IQ signed out"), "{feed}");
    agent.shutdown().await;
}

/// The declarative agents a `@workiq` step can ask, for the plan builder's Agent list (which
/// asks this route): those Work IQ lists for the profile's account, only with the access
/// token, and a 400 that says why, on one line, when the profile isn't signed in or Work IQ
/// can't list them.
#[tokio::test]
async fn the_workiq_agents_route_lists_the_agents_work_iq_offers_and_says_why_it_cannot() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, token) = ui_of(home.path(), "owner").await;
    let path = "/api/workiq/agents";
    let anonymous = call_ui(port, None, "GET", path, Value::Null).await;
    assert_eq!(anonymous.status, 401, "{}", anonymous.body);

    let not_signed_in = call_ui(port, Some(&token), "GET", path, Value::Null).await;
    assert_eq!(not_signed_in.status, 400, "{}", not_signed_in.body);
    let hint = "proofkin auth login workiq --profile owner";
    assert_eq!(
        not_signed_in.json()["error"],
        format!("Work IQ is not signed in for profile 'owner'; run: {hint}")
    );

    // Signed in through a Work IQ CLI at a path of its own: the account a sign-in saves.
    let sign_in = |cli: std::path::PathBuf| {
        let mut profile = Profile::open_in(home.path(), "owner").unwrap();
        profile.config.workiq = Some(proofkin::profile::WorkIqAccount {
            connection: proofkin::profile::WorkIqConnection::Cli {
                account: Some("ada@contoso.example".into()),
                program: Some(cli),
            },
            upn: "ada@contoso.example".into(),
            display_name: "ada@contoso.example".into(),
            tenant_id: "unknown".into(),
            added: 0,
        });
        profile.save().unwrap();
    };
    let (ok_bin, ok_state) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    sign_in(fake_workiq_cli_at(ok_bin.path(), ok_state.path(), "ok"));
    let unoffered = call_ui(port, Some(&token), "GET", path, Value::Null).await;
    assert_eq!(unoffered.status, 400, "{}", unoffered.body);
    let why = unoffered.json()["error"].as_str().unwrap().to_owned();
    assert!(
        why.contains("Work IQ does not offer the list_agents tool") && !why.contains('\n'),
        "{why}"
    );

    let (full_bin, full_state) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    sign_in(fake_workiq_cli_at(
        full_bin.path(),
        full_state.path(),
        "full",
    ));
    let listed = call_ui(port, Some(&token), "GET", path, Value::Null).await;
    assert_eq!(listed.status, 200, "{}", listed.body);
    assert_eq!(
        listed.json(),
        serde_json::json!({ "agents": [{ "name": "Sales", "id": "sales:1" }] })
    );
    let builder = call_ui(port, None, "GET", "/plan-builder.js", Value::Null).await;
    assert!(
        builder.body.contains(&format!("api(\"{path}\")")),
        "the plan builder doesn't ask {path}"
    );
    agent.shutdown().await;
}

fn sign_in_to_fake_workiq(profile: &mut Profile, cli: std::path::PathBuf) {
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

fn recorded_workiq_asks(state: &std::path::Path) -> Vec<Value> {
    std::fs::read_to_string(state.join("asks.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// Task `id` as `/api/state` shows it, once `settled` holds for it.
async fn task_when(port: u16, token: &str, id: &Value, settled: impl Fn(&Value) -> bool) -> Value {
    tokio::time::timeout(wait(), async {
        loop {
            let state = call_ui(port, Some(token), "GET", "/api/state", Value::Null)
                .await
                .json();
            let tasks = state["tasks"].as_array().unwrap();
            if let Some(task) = tasks.iter().find(|t| t["id"] == *id && settled(t)) {
                return task.clone();
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("task {id} never got there"))
}

fn ended(task: &Value) -> bool {
    task["status"] != "running"
}

#[tokio::test]
async fn microsoft_365_ask_uses_the_owners_account_budget_and_content_policy() {
    use proofkin::profile::WorkIqBudget;
    use proofkin::workiq::audit::{FILE, read};

    let home = tempfile::tempdir().unwrap();
    let (bin, cli_state) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut owner = Profile::open_in(home.path(), "owner").unwrap();
    owner.config.workiq_budget = Some(WorkIqBudget {
        calls_per_day: Some(1),
        ..WorkIqBudget::default()
    });
    sign_in_to_fake_workiq(
        &mut owner,
        fake_workiq_cli_at(bin.path(), cli_state.path(), "chat"),
    );
    let mut worker = Profile::open_in(home.path(), "helper").unwrap();
    worker.config.owner = Some(owner.name.clone());
    worker.save().unwrap();
    let (agent, port, session) = ui_of(home.path(), "helper").await;
    let question = "What happened to the launch?";
    let ask = |prompt| {
        call_ui(
            port,
            Some(&session),
            "POST",
            "/api/chat/ask",
            json!({
                "target": "workiq", "prompt": prompt,
            }),
        )
    };
    let ungranted = ask(question).await;
    assert_eq!(ungranted.status, 400, "{}", ungranted.body);
    assert!(!cli_state.path().join("asks.jsonl").exists());
    worker.config.workiq_from_owner = true;
    worker.save().unwrap();

    let answer = ask(question).await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert!(answer.headers.contains("cache-control: no-store"));
    let started = answer.json();
    assert_eq!(started["workiq"], true);
    assert_eq!(started["status"], "running");
    let task = task_when(port, &session, &started["id"], ended).await;
    assert_eq!(task["workiq"], true);
    assert_eq!(task["status"], "done");
    assert_eq!(task["prompt"], question);
    assert_eq!(task["workiq_ask"]["sources"][0]["title"], "Launch plan");
    assert_eq!(task["workiq_ask"]["sources"].as_array().unwrap().len(), 1);
    assert_eq!(task["workiq_ask"]["withheld"], 1);
    let text = task["output"].as_str().unwrap();
    assert!(
        text.contains("The launch moved to May.") && text.contains("[REDACTED:"),
        "{text}"
    );
    let shown = task.to_string();
    assert!(!shown.contains("ghp_") && !shown.contains("Off-limits draft"));
    assert!(task["run"].is_null() && task["evidence"].is_null());

    let over = ask("This question exceeds the budget").await;
    assert_eq!(over.status, 200, "{}", over.body);
    let over = task_when(port, &session, &over.json()["id"], ended).await;
    assert_eq!(over["status"], "failed");
    assert!(
        over["output"]
            .as_str()
            .unwrap()
            .contains("daily Work IQ budget of 1 call"),
        "{over}"
    );
    assert_eq!(
        recorded_workiq_asks(cli_state.path()),
        [json!({
            "account": "ada@contoso.example", "arguments": { "question": question },
        })]
    );
    let log = owner.dir.join(FILE);
    let entries = read(&log).unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].tool, "ask");
    assert_eq!(entries[0].purpose, "chat-ask");
    assert_eq!(entries[0].audience, "local");
    assert_eq!(
        entries[0].query_sha256,
        proofkin::evidence::sha256_hex(question.as_bytes())
    );
    assert_eq!(entries[0].withheld, Some(1));
    assert_eq!(entries[1].outcome, "refused");
    let raw = std::fs::read_to_string(log).unwrap();
    for private in [
        question,
        "The launch moved",
        "Launch plan",
        "This question exceeds",
    ] {
        assert!(!raw.contains(private), "the audit stored {private}: {raw}");
    }
    assert!(!worker.dir.join(FILE).exists());
    let status = call_ui(port, Some(&session), "GET", "/api/workiq", Value::Null)
        .await
        .json();
    assert_eq!(status["holder"], "owner");
    assert_eq!(status["usage"]["today"], 1);
    let state = call_ui(port, Some(&session), "GET", "/api/state", Value::Null)
        .await
        .json();
    assert_eq!(state["tasks"].as_array().unwrap().len(), 2);
    assert_eq!(state["tasks"][0]["output"], task["output"]);
    assert!(!state["feed"].to_string().contains(question));
    assert!(!state["feed"].to_string().contains("The launch moved"));
    let saved = worker.tasks_path();
    tokio::time::timeout(wait(), async {
        loop {
            let file = std::fs::read_to_string(&saved).ok();
            if let Some(file) = file.and_then(|f| serde_json::from_str::<Value>(&f).ok()) {
                let first = &file["tasks"][0];
                if first["workiq_ask"] == task["workiq_ask"] && first["output"] == task["output"] {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("the private task and its citations are persisted");
    agent.shutdown().await;
}

#[tokio::test]
async fn chat_responders_mark_a_worker_that_offers_its_owner_work_iq() {
    use proofkin::shares::DATA_SHARE;
    use proofkin::workiq::gateway::Gateway;

    let home = tempfile::tempdir().unwrap();
    let owner = Profile::open_in(home.path(), "boss").unwrap();
    owner.save().unwrap();
    let (boss, _server) = signoff_page(owner.clone(), None).await;
    for (name, enabled, gateway) in [
        ("m365-reader", true, true),
        ("plain-worker", false, true),
        ("no-gateway", true, false),
    ] {
        let mut profile = owner.create_digital_worker(name, None).unwrap();
        profile.config.workiq_from_owner = enabled;
        profile.save().unwrap();
        let mut config = AgentConfig::new(name, profile.identity().unwrap());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config.executor = Some(Arc::new(ChatResponder::default()));
        config.owner = Some(owner.name.clone());
        config.owner_id = Some(boss.agent.id());
        config.shares = profile.shares().unwrap();
        config.workiq_gateway = gateway.then(|| Gateway::new(profile));
        let mut peer = signoff_peer_with("boss", boss.agent.id(), Access::ReadOnly);
        peer.shares = vec![DATA_SHARE.into()];
        config.trust.allow(peer);
        let (worker, _events) = Agent::bind(config).await.unwrap();
        boss.agent.allow(signoff_peer(name, worker.id()));
        boss.agent.connect(worker.addr()).await.unwrap();
        tokio::time::timeout(wait(), async {
            while !boss.agent.peers().iter().any(|peer| peer.id == worker.id()) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("worker appeared in the owner's peer list");
        let state = boss.call("GET", "/api/state", None).await.json();
        let responder = state["peers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|peer| peer["id"] == worker.id().to_string())
            .unwrap();
        assert_eq!(responder["chat_context"], true);
        assert_eq!(responder["chat_workiq"], enabled && gateway, "{responder}");
        worker.shutdown().await;
    }
    let app = boss.call("GET", "/app.js", None).await.body;
    assert!(app.contains("uses Microsoft 365 (Work IQ)"));
    assert!(app.contains(r#"agent?.chat_workiq && provider !== "codex""#));
    boss.agent.shutdown().await;
}

#[tokio::test]
async fn microsoft_365_responders_and_follow_ups_stay_in_the_owner_ask_panel() {
    let home = tempfile::tempdir().unwrap();
    let (bin, cli_state) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let [owner, peer] = chat_pages(home.path(), ["owner", "teammate"], None).await;
    connect_chat(&owner, &peer).await;
    let ask = |body| owner.call("POST", "/api/chat/ask", Some(body));
    let no_account = owner.call("GET", "/api/workiq", None).await.json();
    assert_eq!(no_account["signed_in"], false);
    let responder = "workiq:sales:1";
    let first_text = "What changed in the launch plan?";
    let first_body = json!({ "target": responder, "prompt": first_text });
    let no_sign_in = ask(first_body.clone()).await;
    assert_eq!(no_sign_in.status, 400);
    assert!(
        no_sign_in
            .body
            .contains("proofkin auth login workiq --profile owner")
    );
    let anonymous = call_ui(
        owner.port,
        None,
        "POST",
        "/api/chat/ask",
        first_body.clone(),
    )
    .await;
    assert_eq!(anonymous.status, 401);

    let mut profile = Profile::open_in(home.path(), "owner").unwrap();
    sign_in_to_fake_workiq(
        &mut profile,
        fake_workiq_cli_at(bin.path(), cli_state.path(), "chat"),
    );
    let signed_in = owner.call("GET", "/api/workiq", None).await.json();
    assert_eq!(signed_in["signed_in"], true);
    let agents = owner.call("GET", "/api/workiq/agents", None).await.json();
    assert_eq!(agents["agents"].as_array().unwrap().len(), 2);
    let peer_id = peer.id();
    for bad in [
        json!({ "target": &peer_id, "provider": "workiq", "prompt": first_text }),
        json!({ "target": format!("workiq:{peer_id}"), "prompt": first_text }),
        json!({ "target": responder, "prompt": first_text, "context_peers": [&peer_id] }),
    ] {
        let response = ask(bad).await;
        assert_eq!(response.status, 400, "{}", response.body);
    }
    assert!(!cli_state.path().join("asks.jsonl").exists());

    let page = &owner;
    let settled = |reply: Response| async move {
        assert_eq!(reply.status, 200, "{}", reply.body);
        let task = reply.json();
        assert_eq!(task["status"], "running");
        task_when(page.port, &page.token, &task["id"], ended).await
    };
    let first = settled(ask(first_body).await).await;
    assert_eq!(first["status"], "done", "{first}");
    let wrong = ask(json!({ "target": "workiq", "prompt": first_text,
        "conversation": first["id"] }))
    .await;
    assert_eq!(wrong.status, 400, "{}", wrong.body);
    let follow = "Show the source files";
    let follow_up = json!({ "target": responder, "prompt": follow, "conversation": first["id"] });
    let next = settled(ask(follow_up).await).await;
    let shown = next.to_string();
    assert!(!shown.contains("Off-limits draft") && !shown.contains("Missing permission"));
    assert!(!shown.contains("A blocked copy"));
    assert_eq!(next["output"], "The source file confirms May.");
    assert_eq!(next["workiq_ask"]["withheld"], 2);
    let fresh = "When is the next meeting?";
    let restart = settled(ask(json!({ "target": responder, "prompt": fresh })).await).await;
    assert_eq!(restart["status"], "done", "{restart}");
    let asked = recorded_workiq_asks(cli_state.path());
    assert_eq!(asked.len(), 3);
    assert_eq!(
        asked[0]["arguments"],
        json!({ "question": first_text, "agentId": "sales:1" })
    );
    let arguments = &asked[1]["arguments"];
    assert_eq!(arguments["question"], follow);
    assert_eq!(arguments["agentId"], "sales:1");
    let context = arguments["context"].as_str().unwrap();
    assert!(context.contains(first_text) && context.contains("The launch moved to May."));
    assert!(!context.contains("ghp_") && !context.contains("Off-limits draft"));
    assert_eq!(
        asked[2]["arguments"],
        json!({ "question": fresh, "agentId": "sales:1" })
    );
    let peer_state = peer.call("GET", "/api/state", None).await.body;
    assert!(!peer_state.contains(first_text) && !peer_state.contains("The launch moved"));
    assert_eq!(owner.history().await.as_array().unwrap().len(), 0);

    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/chat_workiq.test.cjs");
    let out = std::process::Command::new("node")
        .arg(cases)
        .arg(
            json!([
                no_account,
                signed_in,
                agents,
                peer_id,
                [first, next, restart]
            ])
            .to_string(),
        )
        .output()
        .expect("node must be installed to run the Ask panel tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
    owner.agent.shutdown().await;
    peer.agent.shutdown().await;
}

/// The next update of task `id` on the live stream `events` that `settled` holds for.
async fn task_event(
    events: &mut Lines<BufReader<TcpStream>>,
    id: &Value,
    settled: impl Fn(&Value) -> bool,
) -> Value {
    loop {
        let event = next_chat_event(events, false).await;
        if event["type"] == "task" && event["task"]["id"] == *id && settled(&event["task"]) {
            return event["task"].clone();
        }
    }
}

/// The owner's chat page, signed in to a fake Work IQ CLI (mode `chat`) that keeps its state
/// in `cli_state`.
async fn workiq_chat_page(
    home: &std::path::Path,
    bin: &std::path::Path,
    cli_state: &std::path::Path,
) -> ChatPage {
    let [owner] = chat_pages(home, ["owner"], None).await;
    let mut profile = Profile::open_in(home, "owner").unwrap();
    sign_in_to_fake_workiq(&mut profile, fake_workiq_cli_at(bin, cli_state, "chat"));
    owner
}

#[tokio::test]
async fn microsoft_365_ask_runs_as_a_task_that_shows_work_iq_progress_until_the_answer() {
    let home = tempfile::tempdir().unwrap();
    let (bin, cli_state) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let owner = workiq_chat_page(home.path(), bin.path(), cli_state.path()).await;
    let mut live = owner.events("/api/events").await;
    let question = "Slowly: what happened to the launch?";
    let body = json!({ "target": "workiq", "prompt": question });
    let reply = owner.call("POST", "/api/chat/ask", Some(body)).await;

    // The fake answers only once the test lets it, so the request returned before the answer.
    assert_eq!(reply.status, 200, "{}", reply.body);
    let started = reply.json();
    assert_eq!(started["status"], "running");
    assert_eq!(started["workiq"], true);
    assert_eq!(started["prompt"], question);
    let id = &started["id"];
    let searching = |t: &Value| t["progress"]["text"] == "Searching your mail";
    let step = task_event(&mut live, id, searching).await;
    assert_eq!(step["status"], "running");
    // What a reload reads: the ask, running, with what Work IQ is doing.
    let reloaded = task_when(owner.port, &owner.token, id, |_| true).await;
    assert_eq!(reloaded["status"], "running");
    assert_eq!(reloaded["progress"]["text"], "Searching your mail");

    std::fs::write(cli_state.path().join("go-on"), "").unwrap();
    let partial = task_event(&mut live, id, |t| t["output"] == "The launch moved").await;
    assert_eq!(partial["status"], "running");
    assert_eq!(partial["progress"]["text"], "Writing the answer");

    std::fs::write(cli_state.path().join("answer"), "").unwrap();
    let done = task_event(&mut live, id, ended).await;
    assert_eq!(done["status"], "done", "{done}");
    let text = done["output"].as_str().unwrap();
    assert!(text.contains("The launch moved to May."), "{text}");
    assert!(!text.contains("ghp_"), "{text}");
    assert_eq!(done["workiq_ask"]["sources"][0]["title"], "Launch plan");
    assert!(done["progress"].is_null(), "{done}");
    assert_eq!(recorded_workiq_asks(cli_state.path()).len(), 1);
    owner.agent.shutdown().await;
}

#[tokio::test]
async fn stopping_a_microsoft_365_ask_cancels_it_and_keeps_the_earlier_turns() {
    let home = tempfile::tempdir().unwrap();
    let (bin, cli_state) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let owner = workiq_chat_page(home.path(), bin.path(), cli_state.path()).await;
    let page = &owner;
    let ask = |body: Value| async move {
        let reply = page.call("POST", "/api/chat/ask", Some(body)).await;
        assert_eq!(reply.status, 200, "{}", reply.body);
        reply.json()["id"].clone()
    };
    let first_text = "What happened to the launch?";
    let first = ask(json!({ "target": "workiq", "prompt": first_text })).await;
    let first = task_when(owner.port, &owner.token, &first, ended).await;
    assert_eq!(first["status"], "done", "{first}");

    let slow = "Slowly: who moved it?";
    let id = ask(json!({ "target": "workiq", "prompt": slow, "conversation": first["id"] })).await;
    let searching = |t: &Value| t["progress"]["text"] == "Searching your mail";
    task_when(owner.port, &owner.token, &id, searching).await;
    let stop = owner
        .call("DELETE", &format!("/api/tasks/{id}"), None)
        .await;
    assert_eq!(stop.status, 200, "{}", stop.body);
    let stopped = task_when(owner.port, &owner.token, &id, ended).await;
    assert_eq!(stopped["status"], "cancelled");
    assert_eq!(
        stopped["output"],
        "Stopped by you before Microsoft 365 answered."
    );

    // The conversation goes on from its earlier turn; the stopped question isn't part of it.
    let next_text = "And when is the review?";
    let body = json!({ "target": "workiq", "prompt": next_text, "conversation": first["id"] });
    let next = ask(body).await;
    let next = task_when(owner.port, &owner.token, &next, ended).await;
    assert_eq!(next["status"], "done", "{next}");
    let asked = recorded_workiq_asks(cli_state.path());
    assert_eq!(asked.len(), 3);
    assert_eq!(asked[1]["arguments"]["question"], slow);
    assert_eq!(asked[2]["arguments"]["question"], next_text);
    let context = asked[2]["arguments"]["context"].as_str().unwrap();
    assert!(context.contains(first_text), "{context}");
    assert!(context.contains("The launch moved to May."), "{context}");
    assert!(!context.contains(slow), "{context}");
    let after = task_when(owner.port, &owner.token, &id, |_| true).await;
    assert_eq!(after["status"], "cancelled");
    owner.agent.shutdown().await;
}

/// A `@workiq` step run from the web UI reads as answered by Microsoft 365 Copilot (or the
/// Work IQ agent it asks), not by its plan's provider: its task says it is one and names who
/// answered it as it is (`workiq:<agent id>`, an id with colons of its own). Its run's report
/// heads it "(Work IQ)" and says why it has no evidence, and the run's counts keep the
/// answer's `unknown` label, which the page words as "no label information".
#[tokio::test]
async fn a_workiq_steps_task_and_report_say_work_iq_answered_it() {
    let home = tempfile::tempdir().unwrap();
    let (bin, cli_state) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let cli = fake_workiq_cli_at(bin.path(), cli_state.path(), "full");
    let mut profile = Profile::open_in(home.path(), "owner").unwrap();
    profile.config.workiq = Some(proofkin::profile::WorkIqAccount {
        connection: proofkin::profile::WorkIqConnection::Cli {
            account: Some("ada@contoso.example".into()),
            program: Some(cli),
        },
        upn: "ada@contoso.example".into(),
        display_name: "ada@contoso.example".into(),
        tenant_id: "unknown".into(),
        added: 0,
    });
    profile.save().unwrap();
    let (agent, port, token) = ui_of(home.path(), "owner").await;
    let call = |method: &'static str, path: &str, body: Value| {
        let (token, path) = (token.clone(), path.to_owned());
        async move { call_ui(port, Some(&token), method, &path, body).await }
    };

    let body = serde_json::json!({ "text": "ask @workiq agent=sales:1 What changed?" });
    let started = call("POST", "/api/plans", body).await;
    assert_eq!(started.status, 200, "{}", started.body);
    let task = tokio::time::timeout(wait(), async {
        loop {
            let state = call("GET", "/api/state", Value::Null).await.json();
            let ended = state["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["step"] == "ask" && !t["finished_ms"].is_null())
                .cloned();
            if let Some(t) = ended {
                return t;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the step ended");
    assert_eq!(task["status"], "done", "{task}");
    assert_eq!(task["workiq"], true, "{task}");
    // Not workiq:sales:1:sales:1, as if its agent id were a folder.
    assert_eq!(task["target"], "workiq:sales:1", "{task}");
    let answer = task["output"].as_str().unwrap();
    assert!(answer.contains("the launch moved to May"), "{answer}");

    let id = tokio::time::timeout(wait(), async {
        loop {
            let runs = call("GET", "/api/runs", Value::Null).await.json();
            if let Some(id) = runs["runs"][0]["id"].as_str() {
                return id.to_owned();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the run was saved");
    let path = format!("/api/runs/{id}");
    let run = call("GET", &path, Value::Null).await.json();
    let report = run["report"].as_str().unwrap();
    assert!(
        report.contains("\n### ask (Work IQ) on workiq:sales:1: done\n"),
        "{report}"
    );
    assert!(
        report.contains(
            "\n- No evidence: an answer from Microsoft 365 Copilot is context, never proof\n"
        ),
        "{report}"
    );
    assert!(
        !report.contains("copilot →") && !report.contains("older version"),
        "{report}"
    );
    // An answer without citations has no label information.
    assert_eq!(
        run["workiq"],
        serde_json::json!([{
            "step": "ask",
            "sources": [],
            "labels": ["unknown"],
            "kept": 1,
            "withheld": 0,
        }])
    );
    let app = call("GET", "/app.js", Value::Null).await.body;
    for wording in ["workiqWho(t.target)", "m365Label(s.label)"] {
        assert!(app.contains(wording), "the page doesn't use {wording}");
    }
    agent.shutdown().await;
}

/// A digital worker's page shows the Work IQ account it uses, its owner's, and where its
/// sign-off notices go, as its owner set them; it leaves signing in, signing out and budgets
/// to the owner; a worker its owner didn't let use the account says why.
#[tokio::test]
async fn a_digital_worker_shows_its_owners_workiq_account_and_leaves_changes_to_the_owner() {
    let home = tempfile::tempdir().unwrap();
    let mut owner = Profile::open_in(home.path(), "owner").unwrap();
    owner.config.workiq = Some(proofkin::profile::WorkIqAccount {
        connection: proofkin::profile::WorkIqConnection::Cli {
            account: Some("ada@contoso.example".into()),
            program: None,
        },
        upn: "ada@contoso.example".into(),
        display_name: "ada@contoso.example".into(),
        tenant_id: "unknown".into(),
        added: 0,
    });
    owner.config.workiq_notices = Some(proofkin::profile::WorkIqNotices::Mail);
    owner.save().unwrap();
    let mut worker = Profile::open_in(home.path(), "helper").unwrap();
    worker.config.owner = Some("owner".into());
    worker.config.workiq_from_owner = true;
    worker.save().unwrap();
    let (agent, port, token) = ui_of(home.path(), "helper").await;
    let call = |method: &'static str, path: &'static str, body: Value| {
        let token = token.clone();
        async move { call_ui(port, Some(&token), method, path, body).await }
    };

    let shown = call("GET", "/api/workiq", Value::Null).await.json();
    assert_eq!(shown["signed_in"], true, "{shown}");
    assert_eq!(shown["line"], "ada@contoso.example through the Work IQ CLI");
    assert_eq!(shown["holder"], "owner");
    assert_eq!(shown["own"], false);
    assert!(shown["not_used"].is_null(), "{shown}");
    assert_eq!(shown["hint"], "proofkin auth login workiq --profile owner");
    assert_eq!(shown["notices_line"], "by mail to ada@contoso.example");
    assert_eq!(
        shown["notices"],
        serde_json::json!({ "to": "mail", "address": "ada@contoso.example" })
    );

    let sign_in = serde_json::json!({ "account": "bob@contoso.example" });
    let budget = serde_json::json!({ "per_day": 5 });
    for (method, path, body, instead) in [
        ("POST", "/api/workiq/sign-in", sign_in, "sign in there"),
        ("DELETE", "/api/workiq", Value::Null, "sign out there"),
        ("PUT", "/api/workiq/budget", budget, "set its budget there"),
    ] {
        let refused = call(method, path, body).await;
        assert_eq!(refused.status, 400, "{method} {path}: {}", refused.body);
        assert_eq!(
            refused.json()["error"],
            format!("helper uses owner's Work IQ account; {instead}")
        );
    }
    // Nothing changed: the owner is still signed in, and the worker has no budgets of its own.
    let owner = Profile::open_in(home.path(), "owner").unwrap();
    assert!(owner.config.workiq.is_some());
    let mut helper = Profile::open_in(home.path(), "helper").unwrap();
    assert!(helper.config.workiq_budget.is_none());

    helper.config.workiq_from_owner = false;
    helper.save().unwrap();
    let not_used = call("GET", "/api/workiq", Value::Null).await.json();
    assert_eq!(not_used["signed_in"], false, "{not_used}");
    let why = not_used["not_used"].as_str().unwrap_or_default();
    assert!(
        why.contains("may not use 'owner''s Work IQ account"),
        "{not_used}"
    );
    assert!(not_used["notices"].is_null(), "{not_used}");
    agent.shutdown().await;
}

/// The page has the Work IQ card after the GitHub card (in Settings, after GitHub and the
/// tracker), every element app.js looks up for it, and the card's two dialogs (sign in,
/// budget), which close with Escape and Cancel like the others; the card loads from and acts
/// through the Work IQ API.
#[tokio::test]
async fn the_page_has_the_workiq_card_after_the_github_card_and_guards_its_dialogs() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, _token) = solo_ui(home.path()).await;
    let host = format!("127.0.0.1:{port}");
    let page = request(port, "GET", "/", &host, None, None).await.body;
    let at = |needle: &str| page.find(needle).expect(needle);
    let card = at(r#"<section class="card" aria-labelledby="workiq-h""#);
    assert!(at(r#"aria-labelledby="github-h""#) < card);
    assert!(at(r#"aria-labelledby="tracker-h""#) < card);
    let section = &page[card..card + page[card..].find("</section>").unwrap()];
    assert!(section.contains(">Work IQ</h3>"), "{section}");
    assert!(section.contains(r#"id="workiq""#), "{section}");
    let app = request(port, "GET", "/app.js", &host, None, None)
        .await
        .body;
    let guarded = regex::Regex::new(r"for \(const id of \[([^\]]+)\]\) guardDialog")
        .unwrap()
        .captures(&app)
        .expect("app.js guards its dialogs")[1]
        .to_owned();
    for (dialog, cancel) in [
        ("workiq-dialog", "workiq-cancel"),
        ("workiq-budget-dialog", "workiq-budget-cancel"),
    ] {
        assert!(page.contains(&format!(r#"<dialog id="{dialog}""#)));
        assert!(
            guarded.contains(&format!("\"#{dialog}\"")),
            "{dialog} isn't guarded"
        );
        let closes =
            format!(r##"$("#{cancel}").addEventListener("click", () => $("#{dialog}").close());"##);
        assert!(app.contains(&closes), "Cancel doesn't close {dialog}");
    }
    // An element app.js looks up that isn't on the page stops it starting.
    let ids = regex::Regex::new(r##""#(workiq[\w-]*)""##)
        .unwrap()
        .captures_iter(&app)
        .map(|c| c[1].to_owned())
        .collect::<std::collections::BTreeSet<_>>();
    assert!(ids.len() >= 15, "{ids:?}");
    for id in &ids {
        assert!(
            page.contains(&format!(r#"id="{id}""#)),
            "#{id} isn't on the page"
        );
    }
    for path in [
        "/api/workiq",
        "/api/workiq/sign-in",
        "/api/workiq/doctor",
        "/api/workiq/budget",
    ] {
        assert!(app.contains(&format!("\"{path}\"")), "{path}");
    }
    agent.shutdown().await;
}

/// Calls the web UI, which must answer 200, then reads the Microsoft 365 grant of the
/// allowlist's first peer as the page shows it (checking that `peers.json` keeps the same),
/// and the activity's last line.
async fn m365_after(
    port: u16,
    token: &str,
    peers_file: &std::path::Path,
    method: &str,
    path: &str,
    body: Value,
) -> (Value, String) {
    let res = call_ui(port, Some(token), method, path, body).await;
    assert_eq!(res.status, 200, "{method} {path}: {}", res.body);
    let state = call_ui(port, Some(token), "GET", "/api/state", Value::Null)
        .await
        .json();
    let shown = state["trusted"][0]["m365"].clone();
    let text = std::fs::read_to_string(peers_file).unwrap();
    let saved: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(saved["peers"][0]["m365"], shown, "peers.json: {saved}");
    let said = state["feed"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|i| i["kind"] == "system")
        .and_then(|i| i["text"].as_str())
        .unwrap_or_default()
        .to_owned();
    (shown, said)
}

/// The allowlist sets, changes and removes a peer's Microsoft 365 grant as `peers allow
/// --m365 <labels> [--m365-tools]` does, and the page, `peers.json` and the activity say
/// it: adding or changing the peer without `m365` keeps its grant, another grant replaces
/// it (each label once, whatever its case), and null removes it.
#[tokio::test]
async fn the_allowlist_sets_changes_and_removes_a_peers_microsoft_365_grant() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, token) = ui_of(home.path(), "boss").await;
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let file = profile.trust_path();
    let after = |method: &'static str, path: &str, body: Value| {
        let (token, file, path) = (token.clone(), file.clone(), path.to_owned());
        async move { m365_after(port, &token, &file, method, &path, body).await }
    };
    let peer = SecretKey::generate().public();
    let change = format!("/api/trust/{peer}");
    // Adding pal, with `m365` when given (null too). pal names no GitHub account, so it is
    // another person's peer: the owner confirms what it gets as them (#1210).
    let add = |m365: Option<Value>| {
        let mut body =
            serde_json::json!({ "ticket": peer.to_string(), "name": "pal", "confirm": true });
        if let Some(m365) = m365 {
            body["m365"] = m365;
        }
        body
    };
    let chat = "Changed what pal may do: chat only (it may not delegate tasks)";

    // Added with a grant: the page shows it, peers.json keeps it and the activity says it.
    let general = serde_json::json!({ "labels": ["General", "Public"], "tools": true });
    let words = "Microsoft 365: General, Public (and its tasks may use Work IQ)";
    let added = (general.clone(), format!("Allowlisted pal ({words})"));
    let first = after("POST", "/api/trust", add(Some(general.clone()))).await;
    assert_eq!(first, added);
    // Added again, or changed, without one: it keeps its grant.
    assert_eq!(after("POST", "/api/trust", add(None)).await, added);
    let kept = after("PUT", &change, serde_json::json!({ "delegate": false })).await;
    assert_eq!(kept, (general, format!("{chat}; {words}")));

    // Another grant replaces it, each label once whatever its case.
    let labels = ["Confidential", " confidential ", "unlabeled", ""];
    let body = serde_json::json!({ "m365": { "labels": labels }, "confirm": true });
    let other = after("PUT", &change, body).await;
    let once = serde_json::json!({ "labels": ["Confidential", "unlabeled"], "tools": false });
    let said = format!("{chat}; Microsoft 365: Confidential, unlabeled");
    assert_eq!(other, (once, said));

    // Null removes it, from peers.json too; so does adding pal again with null.
    let removed = after("PUT", &change, serde_json::json!({ "m365": null })).await;
    assert_eq!(removed, (Value::Null, chat.to_owned()));
    assert!(!std::fs::read_to_string(&file).unwrap().contains("m365"));
    let public = serde_json::json!({ "labels": ["Public"] });
    let again = after("POST", "/api/trust", add(Some(public))).await;
    let granted = serde_json::json!({ "labels": ["Public"], "tools": false });
    let said = "Allowlisted pal (Microsoft 365: Public)".to_owned();
    assert_eq!(again, (granted, said));
    let off = after("POST", "/api/trust", add(Some(Value::Null))).await;
    assert_eq!(off, (Value::Null, "Allowlisted pal".to_owned()));
    agent.shutdown().await;
}

/// Issue #1210: what reaches another person's peer as the owner (a Microsoft 365 grant, an
/// MCP server) waits for a confirmation that names the peer, its account and what it gets.
/// Without `confirm` the web UI answers 409 with those words and changes nothing; with it,
/// the change is saved. Nothing new for another person needs no confirmation.
#[tokio::test]
async fn granting_another_persons_peer_microsoft_365_or_an_mcp_server_needs_a_confirmation() {
    let home = tempfile::tempdir().unwrap();
    let app = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let mut shares = profile.shares().unwrap();
    shares.add("app", app.path(), Access::Full).unwrap();
    shares.save(&profile.shares_path()).unwrap();
    let (agent, port, token) = ui_of(home.path(), "boss").await;
    let call = |method: &'static str, path: String, body: Value| {
        let token = token.clone();
        async move { call_ui(port, Some(&token), method, &path, body).await }
    };
    let peer = SecretKey::generate().public();
    let change = format!("/api/trust/{peer}");
    let general = json!({ "labels": ["General"], "tools": true });
    let add = |confirm: bool| {
        json!({ "ticket": peer.to_string(), "name": "pal", "github": "bob-gh",
                "m365": general, "confirm": confirm })
    };
    let m365_said = "pal (bob-gh) can receive your Microsoft 365 content labeled General, and \
                     use Work IQ as you";

    // Adding Bob's peer with a grant: asked first, in words, and nothing is saved.
    let asked = call("POST", "/api/trust".into(), add(false)).await;
    assert_eq!(asked.status, 409, "{}", asked.body);
    assert_eq!(asked.json()["confirm"], json!([m365_said]));
    assert!(asked.json()["error"].as_str().unwrap().contains(m365_said));
    assert!(!profile.trust_path().exists() || profile.trust().unwrap().peers.is_empty());
    let added = call("POST", "/api/trust".into(), add(true)).await;
    assert_eq!(added.status, 200, "{}", added.body);
    // The same grant again asks nothing; other labels do.
    let same = json!({ "m365": general });
    assert_eq!(call("PUT", change.clone(), same).await.status, 200);
    let public = json!({ "m365": { "labels": ["Public"] } });
    let asked = call("PUT", change.clone(), public.clone()).await;
    assert_eq!(asked.status, 409, "{}", asked.body);
    assert_eq!(
        asked.json()["confirm"],
        json!(["pal (bob-gh) can receive your Microsoft 365 content labeled Public"])
    );
    let mut confirmed = public;
    confirmed["confirm"] = json!(true);
    assert_eq!(call("PUT", change, confirmed).await.status, 200);

    // An MCP server naming Bob's peer: asked first, then offered to it.
    let offer = |confirm: bool| {
        json!({ "share": "app", "name": "tickets", "url": "https://t.example/mcp",
                "access": "read-only", "peers": ["pal"], "confirm": confirm })
    };
    let asked = call("POST", "/api/mcp".into(), offer(false)).await;
    assert_eq!(asked.status, 409, "{}", asked.body);
    assert_eq!(
        asked.json()["confirm"],
        json!(["pal (bob-gh) can use tickets as you"])
    );
    assert!(profile.shares().unwrap().get("app").unwrap().mcp.is_empty());
    let offered = call("POST", "/api/mcp".into(), offer(true)).await;
    assert_eq!(offered.status, 200, "{}", offered.body);
    assert_eq!(offered.json()["server"]["peers"], json!(["pal"]));
    // Changing who may use it: a name that isn't a peer is refused, fewer names ask nothing.
    let server = "/api/mcp/app/tickets".to_owned();
    let unknown = call("PATCH", server.clone(), json!({ "peers": ["nobody"] })).await;
    assert_eq!(unknown.status, 400, "{}", unknown.body);
    assert!(
        unknown.body.contains("no peer named 'nobody'"),
        "{}",
        unknown.body
    );
    let none = call("PATCH", server.clone(), json!({ "peers": [] })).await;
    assert_eq!(none.status, 200, "{}", none.body);
    assert_eq!(none.json()["server"]["peers"], json!([]));
    let asked = call("PATCH", server.clone(), json!({ "peers": ["pal"] })).await;
    assert_eq!(asked.status, 409, "{}", asked.body);
    let named = call(
        "PATCH",
        server,
        json!({ "peers": ["pal"], "confirm": true }),
    )
    .await;
    assert_eq!(named.json()["server"]["peers"], json!(["pal"]));
    let saved = profile.shares().unwrap();
    assert_eq!(saved.get("app").unwrap().mcp["tickets"].peers, ["pal"]);
    agent.shutdown().await;
}

/// Issue #1210: after the upgrade, accountless peers that already used account-backed access
/// are explicitly marked as the owner's once and named in the feed. Existing MCP offers stop
/// for other people's peers, once, and the activity says how to name them again.
#[tokio::test]
async fn after_the_upgrade_existing_mcp_offers_stop_for_other_peoples_peers_with_a_feed_item() {
    let home = tempfile::tempdir().unwrap();
    let app = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let mut shares = profile.shares().unwrap();
    shares.add("app", app.path(), Access::Full).unwrap();
    let mut tickets = proofkin::mcp::McpServer::remote("https://t.example/mcp", false);
    tickets.access = Access::ReadOnly;
    shares.add_mcp("app", "tickets", tickets).unwrap();
    shares.save(&profile.shares_path()).unwrap();
    assert!(
        !std::fs::read_to_string(profile.shares_path())
            .unwrap()
            .contains("mcp_per_peer")
    );
    let peer = |name: &str, github: Option<&str>| TrustedPeer {
        name: name.into(),
        id: SecretKey::generate().public(),
        addrs: Default::default(),
        can_delegate: true,
        can_upgrade: false,
        can_control: false,
        paused: false,
        tasks_per_hour: 10,
        access: Access::ReadOnly,
        shares: vec!["app".into()],
        m365: None,
        own: false,
        github: github.map(str::to_owned),
        agents: Vec::new(),
    };
    profile
        .update_trust(|trust| {
            trust.allow(peer("laptop", None));
            trust.allow(peer("pal", Some("bob-gh")));
            trust.peer_owners_migrated = None;
            Ok(())
        })
        .unwrap();

    let feed = |port: u16, token: String| async move {
        let state = call_ui(port, Some(&token), "GET", "/api/state", Value::Null)
            .await
            .json();
        state["feed"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|item| item["text"].as_str().map(str::to_owned))
            .filter(|text| text.contains("MCP servers run with your accounts"))
            .collect::<Vec<_>>()
    };
    let (agent, port, token) = ui_of(home.path(), "boss").await;
    let said = feed(port, token.clone()).await;
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains("These stopped for other people's peers: app/tickets: pal (bob-gh)."),
        "{}",
        said[0]
    );
    assert!(
        said[0].contains("proofkin mcp peers <folder> <server> <peer> --add --profile boss"),
        "{}",
        said[0]
    );
    let state = call_ui(port, Some(&token), "GET", "/api/state", Value::Null)
        .await
        .json();
    let ownership: Vec<&str> = state["feed"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["text"].as_str())
        .filter(|text| text.contains("are marked as your own"))
        .collect();
    assert_eq!(ownership.len(), 1, "{ownership:?}");
    assert!(ownership[0].contains("laptop"), "{}", ownership[0]);
    agent.shutdown().await;
    let migrated = profile.trust().unwrap();
    assert!(migrated.get_by_name("laptop").unwrap().own);
    assert!(!migrated.get_by_name("pal").unwrap().own);
    assert_eq!(
        proofkin::trust::upgrade_profile_peer_owners(&profile).unwrap(),
        None
    );
    // Said once: the shares remember it, and the next start says nothing more.
    assert!(profile.shares().unwrap().mcp_per_peer);
    assert_eq!(
        proofkin::shares::upgrade_profile_mcp_offers(&profile).unwrap(),
        None
    );
}

/// The allowlist shows what a peer's tasks used of this agent's accounts, with the caps set
/// on it, and **Usage caps…** sets them (`PUT /api/trust/{id}/caps`): they replace its caps
/// in the usage file, where the agent reads them for its next task, and the activity says
/// so. No caps removes them, and a peer that isn't on the allowlist is refused (#1212).
#[tokio::test]
async fn the_allowlist_shows_a_peers_usage_and_sets_its_caps() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, token) = ui_of(home.path(), "boss").await;
    let call = |method: &'static str, path: &str, body: Value| {
        let (token, path) = (token.clone(), path.to_owned());
        async move { call_ui(port, Some(&token), method, &path, body).await }
    };
    // The allowlist's peer's usage as the page shows it, and the activity's last line.
    let shown = |state: Value| {
        let said = state["feed"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|i| i["kind"] == "system")
            .and_then(|i| i["text"].as_str())
            .unwrap_or_default()
            .to_owned();
        (state["trusted"][0]["usage"].clone(), said)
    };
    let bob = SecretKey::generate().public();
    let allow = json!({ "ticket": bob.to_string(), "name": "bob" });
    let added = call("POST", "/api/trust", allow).await;
    assert_eq!(added.status, 200, "{}", added.body);

    // What bob's tasks used, as the agent records them.
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    std::fs::create_dir_all(&profile.dir).unwrap();
    let path = profile.peer_usage_path();
    let book = Arc::new(proofkin::peer_usage::UsageBook::new(path));
    let today = proofkin::peer_usage::today();
    let admitted = book.admit(&bob, "bob", today).unwrap().unwrap();
    admitted.finish(None, 40_000).unwrap();
    let used = "1 task · 40 seconds";
    let (usage, _) = shown(call("GET", "/api/state", Value::Null).await.json());
    assert_eq!(usage["week"], used, "{usage}");
    assert_eq!(usage["caps_text"], "none", "{usage}");

    // Usage caps… sets them: the usage file keeps them, the card shows them and the
    // activity says so.
    let caps = format!("/api/trust/{bob}/caps");
    let set = json!({ "tasks_per_day": 20, "requests_per_month": 300 });
    let saved = call("PUT", &caps, set.clone()).await;
    assert_eq!(saved.status, 200, "{}", saved.body);
    let answer = json!({ "name": "bob", "caps": set.clone() });
    assert_eq!(saved.json(), answer);
    let words = "20 tasks a day, 300 premium requests a month";
    let (usage, said) = shown(call("GET", "/api/state", Value::Null).await.json());
    assert_eq!(usage["caps"], set, "{usage}");
    assert_eq!(usage["caps_text"], words, "{usage}");
    assert_eq!(usage["week"], used, "{usage}");
    let capped = "Capped what bob's tasks may use of your accounts";
    assert_eq!(said, format!("{capped}: {words}"));
    let kept = book.read().unwrap().requester(&bob).unwrap().caps;
    assert_eq!(
        (kept.tasks_per_day, kept.requests_per_month),
        (Some(20), Some(300))
    );

    // No caps removes them.
    let off = call("PUT", &caps, json!({})).await;
    assert_eq!(off.status, 200, "{}", off.body);
    let (usage, said) = shown(call("GET", "/api/state", Value::Null).await.json());
    assert_eq!(usage["caps_text"], "none", "{usage}");
    assert_eq!(said, "bob's tasks may use your accounts without caps");

    // A peer that isn't on the allowlist is refused, in the dialog's words.
    let stranger = SecretKey::generate().public();
    let unknown = format!("/api/trust/{stranger}/caps");
    let refused = call("PUT", &unknown, json!({})).await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    let error = refused.json()["error"].clone();
    assert_eq!(error, "that peer is not on the allowlist");
    agent.shutdown().await;
}

/// The allowlist holds a Microsoft 365 grant to the CLI's rules but says what is wrong in the
/// dialog's words, without the CLI's flags: it takes label names only, so `unknown` (content
/// with no label information), `off` (which isn't read as `--m365 off`, alone or among other
/// labels, with Work IQ tools or without) and a grant without labels are refused with a 400,
/// whether adding or changing the peer, which keeps the grant it had, in `peers.json` too.
#[tokio::test]
async fn microsoft_365_grants_with_unknown_or_without_labels_are_refused() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, token) = ui_of(home.path(), "boss").await;
    let call = |method: &'static str, path: &str, body: Value| {
        let (token, path) = (token.clone(), path.to_owned());
        async move { call_ui(port, Some(&token), method, &path, body).await }
    };
    let peer = SecretKey::generate().public();
    let (ticket, change) = (peer.to_string(), format!("/api/trust/{peer}"));
    let grant = serde_json::json!({ "labels": ["Public"], "tools": false });
    let body = serde_json::json!({ "ticket": ticket, "name": "pal", "m365": grant });
    let asked = call("POST", "/api/trust", body.clone()).await;
    assert_eq!(asked.status, 409, "{}", asked.body);
    assert_eq!(
        asked.json()["confirm"],
        json!(["pal can receive your Microsoft 365 content labeled Public"])
    );
    let added = call(
        "POST",
        "/api/trust",
        json!({ "own": true, "ticket": ticket, "name": "pal", "m365": grant }),
    )
    .await;
    assert_eq!(added.status, 200, "{}", added.body);
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let before = std::fs::read_to_string(profile.trust_path()).unwrap();
    let unknown = |label: &str| {
        format!(
            "The labels can't include '{label}': it stands for content with no label \
             information, whose sensitivity isn't known, so no peer gets it"
        )
    };
    let off = |label: &str| {
        format!(
            "The labels can't include '{label}': it isn't a label name; to give no \
             Microsoft 365 content, remove the grant"
        )
    };
    let none = "Give at least one label name, e.g. General, Public, unlabeled";
    let cases: [(&[&str], bool, String); 7] = [
        (&["General", "unknown"], true, unknown("unknown")),
        (&["Unknown"], false, unknown("Unknown")),
        (&["off"], false, off("off")),
        (&[" Off "], true, off("Off")),
        (&["General", "OFF"], false, off("OFF")),
        (&[], true, none.to_owned()),
        (&[" ", ""], false, none.to_owned()),
    ];
    for (labels, tools, words) in cases {
        let m365 = serde_json::json!({ "labels": labels, "tools": tools });
        let add_body =
            serde_json::json!({ "ticket": ticket, "name": "pal", "own": true, "m365": m365 });
        let change_body = serde_json::json!({ "m365": m365, "own": true });
        for (method, path, body) in [
            ("POST", "/api/trust", add_body),
            ("PUT", change.as_str(), change_body),
        ] {
            let refused = call(method, path, body).await;
            assert_eq!(refused.status, 400, "{labels:?}: {}", refused.body);
            assert_eq!(refused.json()["error"], words, "{method} {labels:?}");
        }
    }
    let state = call("GET", "/api/state", Value::Null).await.json();
    assert_eq!(state["trusted"][0]["m365"], grant);
    assert_eq!(state["trusted"][0]["own"], true);
    let after = std::fs::read_to_string(profile.trust_path()).unwrap();
    assert_eq!(after, before);
    agent.shutdown().await;
}

/// A fake GitHub that says every account may do the same in every repository.
struct FixedGithub(Mutex<RepoPermission>);

#[async_trait]
impl Permissions for FixedGithub {
    async fn permission(&self, _: &str, _: &str, _: &str) -> anyhow::Result<RepoPermission> {
        Ok(*self.0.lock().unwrap())
    }
}

/// Allowlisting a peer with a linked repository's folder through the web UI's API, or
/// changing a peer's folders to include one, needs the GitHub account the peer proved to
/// read the repository, as a fake GitHub says: otherwise it is refused with why and the
/// allowlist stays as it was. The owner's own peers aren't checked, and a peer whose
/// account can only read gets the folder read-only, as the activity says.
#[tokio::test]
async fn the_api_shares_a_linked_repository_only_with_peers_whose_github_account_can_read_it() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "alice").unwrap();
    let mut shares = ShareStore::with_data(home.path().join("data"));
    std::fs::create_dir(home.path().join("app")).unwrap();
    let path = shares
        .add("app", &home.path().join("app"), Access::Full)
        .unwrap()
        .path
        .clone();
    let repo = proofkin::github::Repo {
        name: "app".into(),
        slug: "acme/app".into(),
        host: "github.com".into(),
        path,
        branch: "main".into(),
    };
    proofkin::github::RepoStore { repos: vec![repo] }
        .save(&profile.repos_path())
        .unwrap();
    let [bob, carol, laptop] = [(); 3].map(|_| SecretKey::generate().public().to_string());
    profile
        .update_trust(|trust| {
            // Bob, allowlisted for chat only, proved bob-gh when it connected (#1204).
            trust.allow(serde_json::from_value(json!({ "name": "bob", "id": bob }))?);
            let bob_gh = GithubAccount::parse("bob-gh").unwrap();
            assert!(trust.prove(&bob.parse::<proofkin::EndpointId>()?, &bob_gh, 1));
            // A machine of the owner's own, as `proofkin join` records it.
            trust.allow(serde_json::from_value(json!({
                "name": "laptop", "id": laptop, "own": true,
            }))?);
            Ok(())
        })
        .unwrap();
    let github = Arc::new(FixedGithub(Mutex::new(RepoPermission::None)));
    let mut config = AgentConfig::new("alice", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.shares = shares;
    config.repos_path = Some(profile.repos_path());
    config.repo_access = Some(Arc::new(RepoAccess::new(
        profile.repo_access_path(),
        github.clone(),
        Own::default(),
    )));
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        workspace: home.path().to_path_buf(),
        profile: profile.clone(),
        network: Network::Local,
        serving: true,
        access: Access::ReadOnly,
        providers: vec![Provider::Copilot],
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
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();
    let call = |method: &'static str, path: String, body: Value| {
        let token = token.to_owned();
        async move { call_ui(port, Some(&token), method, &path, body).await }
    };
    let grant = |names: &[&str]| json!({ "delegate": true, "access": "full", "shares": names });
    let allow = |id: &str, name: &str, folders: &[&str]| {
        let mut body = grant(folders);
        body["ticket"] = json!(id);
        body["name"] = json!(name);
        call("POST", "/api/trust".to_owned(), body)
    };

    // Bob's account can't read acme/app; Carol proved no account.
    let refused = allow(&bob, "bob", &["app"]).await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert_eq!(
        refused.json()["error"],
        "bob's GitHub account bob-gh can't read acme/app, so it can't have folder app"
    );
    let no_account = "carol has proven no GitHub account to read acme/app with, so it can't \
                      have folder app";
    let refused = allow(&carol, "carol", &["data", "app"]).await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert_eq!(refused.json()["error"], no_account);
    let trust = profile.trust().unwrap();
    let names: Vec<&str> = trust.peers.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["bob", "laptop"], "the allowlist stays as it was");
    assert!(!trust.get_by_name("bob").unwrap().can_delegate);

    // A folder that holds no linked repository isn't checked; changing Carol's folders to
    // add one is refused the same way.
    let added = allow(&carol, "carol", &["data"]).await;
    assert_eq!(added.status, 200, "{}", added.body);
    let change = call(
        "PUT",
        format!("/api/trust/{carol}"),
        grant(&["data", "app"]),
    )
    .await;
    assert_eq!(change.status, 400, "{}", change.body);
    assert_eq!(change.json()["error"], no_account);
    let trust = profile.trust().unwrap();
    assert_eq!(trust.get_by_name("carol").unwrap().shares, ["data"]);

    // The owner's own machine isn't checked.
    let own = allow(&laptop, "laptop", &["app"]).await;
    assert_eq!(own.status, 200, "{}", own.body);

    // An account that can only read gets the folder read-only, as the activity says.
    *github.0.lock().unwrap() = RepoPermission::Read;
    let added = allow(&bob, "bob", &["app"]).await;
    assert_eq!(added.status, 200, "{}", added.body);
    let state = call("GET", "/api/state".to_owned(), Value::Null)
        .await
        .json();
    let said = state["feed"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["text"].as_str())
        .find(|text| text.starts_with("Allowlisted bob ("))
        .unwrap_or_default()
        .to_owned();
    assert!(
        said.ends_with(
            "; bob's GitHub account bob-gh can only read acme/app, so it gets folder app \
             read-only, without pull request steps)"
        ),
        "{said}"
    );
    agent.shutdown().await;
}

/// The web UI's switch for a peer (#1308), "This is one of my own machines or agents" in its
/// Change…, marks it as the owner's own through the API: it gets a linked repository's folder
/// without a GitHub check, also after a check refused it, and is no longer another person's.
/// Switched off, it is checked again. A change that marks a peer both as the owner's own and
/// as another person's is refused.
#[tokio::test]
async fn the_web_uis_own_switch_marks_a_peer_as_the_owners_own_and_back() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "alice").unwrap();
    let mut shares = ShareStore::with_data(home.path().join("data"));
    std::fs::create_dir(home.path().join("app")).unwrap();
    let path = shares
        .add("app", &home.path().join("app"), Access::Full)
        .unwrap()
        .path
        .clone();
    let repo = proofkin::github::Repo {
        name: "app".into(),
        slug: "acme/app".into(),
        host: "github.com".into(),
        path,
        branch: "main".into(),
    };
    proofkin::github::RepoStore {
        repos: vec![repo.clone()],
    }
    .save(&profile.repos_path())
    .unwrap();
    let github = Arc::new(FixedGithub(Mutex::new(RepoPermission::None)));
    let mut config = AgentConfig::new("alice", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.shares = shares;
    config.repos_path = Some(profile.repos_path());
    let access = Arc::new(RepoAccess::new(
        profile.repo_access_path(),
        github,
        Own::default(),
    ));
    config.repo_access = Some(access.clone());
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        workspace: home.path().to_path_buf(),
        profile: profile.clone(),
        network: Network::Local,
        serving: true,
        access: Access::ReadOnly,
        providers: vec![Provider::Copilot],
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
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();
    let call = |method: &'static str, path: String, body: Value| {
        let token = token.to_owned();
        async move { call_ui(port, Some(&token), method, &path, body).await }
    };
    let boss = SecretKey::generate().public();
    let added = call(
        "POST",
        "/api/trust".to_owned(),
        json!({
            "ticket": boss.to_string(),
            "name": "boss",
            "delegate": true,
            "access": "workspace-write",
            "shares": ["data"],
            "other_person": true,
        }),
    )
    .await;
    assert_eq!(added.status, 200, "{}", added.body);
    let change = |own: Option<bool>, other: Option<bool>| {
        let mut body = json!({
            "delegate": true,
            "access": "workspace-write",
            "shares": ["data", "app"],
        });
        if let Some(own) = own {
            body["own"] = json!(own);
        }
        if let Some(other) = other {
            body["other_person"] = json!(other);
        }
        call("PUT", format!("/api/trust/{boss}"), body)
    };
    let no_account = "boss has proven no GitHub account to read acme/app with, so it can't \
                      have folder app";
    let refused = change(None, None).await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert_eq!(refused.json()["error"], no_account);
    let both = change(Some(true), Some(true)).await;
    assert_eq!(both.status, 400, "{}", both.body);
    assert_eq!(
        both.json()["error"],
        "a peer can't be both one of your own and another person's: untick one"
    );

    // Switched on: the owner's own, with the folder, and its pull request steps pass.
    let marked = change(Some(true), None).await;
    assert_eq!(marked.status, 200, "{}", marked.body);
    let saved = profile.trust().unwrap();
    let entry = saved.get(&boss).unwrap();
    assert!(entry.own && entry.shares.contains(&"app".to_owned()));
    assert!(!saved.is_other_person(&boss));
    let live = agent.trusted();
    assert!(live.get(&boss).unwrap().own && !live.is_other_person(&boss));
    let app = agent.shares().get("app").cloned().unwrap();
    let repos = [repo];
    access.gate(&live, &boss, &app, &repos, true).await.unwrap();
    let state = call("GET", "/api/state".to_owned(), Value::Null)
        .await
        .json();
    let listed = state["trusted"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "boss")
        .unwrap()
        .clone();
    assert_eq!(listed["own"], true, "{listed}");

    // Switched off, it is checked again: without an account it can't keep the folder.
    let unmarked = change(Some(false), None).await;
    assert_eq!(unmarked.status, 400, "{}", unmarked.body);
    assert_eq!(unmarked.json()["error"], no_account);
    let data_only = json!({
        "delegate": true,
        "access": "workspace-write",
        "shares": ["data"],
        "own": false,
    });
    let data_only = call("PUT", format!("/api/trust/{boss}"), data_only).await;
    assert_eq!(data_only.status, 200, "{}", data_only.body);
    assert!(!profile.trust().unwrap().get(&boss).unwrap().own);
    assert!(!agent.trusted().get(&boss).unwrap().own);
    agent.shutdown().await;
}

/// The allowlist dialog offers a peer's Microsoft 365 grant after its folders: receiving
/// Microsoft 365 content, the sensitivity labels it may receive (what `unlabeled` means, and
/// that content without label information never goes to a peer) and Work IQ tools; each of
/// those fields app.js looks up is there.
#[tokio::test]
async fn the_allowlist_dialog_offers_the_microsoft_365_grant_after_the_folders() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, _token) = solo_ui(home.path()).await;
    let host = format!("127.0.0.1:{port}");
    let page = request(port, "GET", "/", &host, None, None).await.body;
    let at = |needle: &str| page.find(needle).expect(needle);
    let folders = at(r#"id="shares-field""#);
    let grant = at(r#"<fieldset class="field m365-grant" id="m365-field">"#);
    let error = at(r#"id="add-error""#);
    assert!(at(r#"<dialog id="add-dialog""#) < folders);
    assert!(folders < grant && grant < error);
    assert!(
        page.contains(r#"id="add-own""#)
            && page.contains("This is one of my own machines or agents"),
        "the dialog must let the owner distinguish an accountless peer"
    );
    let fieldset = &page[grant..grant + page[grant..].find("</fieldset>").unwrap()];
    for words in [
        "Let this peer receive Microsoft 365 content (Work IQ)",
        "<span>Sensitivity labels it may receive</span>",
        r#"placeholder="General, Public, unlabeled…""#,
        r#"<span class="mono">unlabeled</span> allows content with no label"#,
        "content without label information never goes to a peer",
        "Its tasks may also use this agent's Work IQ (read only)",
    ] {
        assert!(fieldset.contains(words), "{words}: {fieldset}");
    }
    // An element app.js looks up that isn't on the page stops it starting.
    let app = request(port, "GET", "/app.js", &host, None, None)
        .await
        .body;
    let ids = regex::Regex::new(r##""#((?:add-)?m365[\w-]*)""##)
        .unwrap()
        .captures_iter(&app)
        .map(|c| c[1].to_owned())
        .collect::<std::collections::BTreeSet<_>>();
    assert!(ids.len() >= 4, "{ids:?}");
    for id in &ids {
        assert!(
            fieldset.contains(&format!(r#"id="{id}""#)),
            "#{id} isn't in the grant's fields"
        );
    }
    agent.shutdown().await;
}

/// The agent factory's API (docs/agent-factory/spec/openapi.json): each operation answers
/// with the status codes its contract lists and a body that fits its schema, and nothing
/// works without the web UI's token (TM-11).
#[tokio::test]
async fn the_factory_api_answers_as_its_contract_says() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("solo");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("profile.json"),
        r#"{"codex": {"source": "login"}}"#,
    )
    .unwrap();
    let mut config = AgentConfig::new("solo", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile: Profile::open_in(home.path(), "solo").unwrap(),
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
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
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();
    let host = format!("127.0.0.1:{port}");
    let contract: Value = serde_json::from_str(
        &std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("docs/agent-factory/spec/openapi.json"),
        )
        .unwrap(),
    )
    .unwrap();
    // Calls `method path` with `body`; asserts its status is `code`, one its contract
    // (operation `op` at `template`) lists, with a body that fits that response's schema.
    let call = |method: &'static str,
                path: String,
                template: &'static str,
                body: Option<Value>,
                code: u16| {
        let (host, contract) = (host.clone(), contract.clone());
        async move {
            let sent = body.map(|b| b.to_string());
            let got = request(port, method, &path, &host, Some(token), sent.as_deref()).await;
            assert_eq!(got.status, code, "{method} {path}: {}", got.body);
            let value = got.json();
            let response = &contract["paths"][template][method.to_ascii_lowercase()]["responses"]
                [code.to_string()];
            assert!(!response.is_null(), "{method} {template} lists no {code}");
            let response = match response["$ref"].as_str() {
                Some(r) => contract.pointer(r.strip_prefix('#').unwrap()).unwrap(),
                None => response,
            };
            let schema = &response["content"]["application/json"]["schema"];
            let wrong = proofkin::spec::contract_mismatches(&value, schema, &contract);
            assert!(
                wrong.is_empty(),
                "{method} {path} {code}: {wrong:?}\n{value:#}"
            );
            value
        }
    };

    // Nothing without the web UI's token.
    for (method, path) in [
        ("GET", "/api/factory/templates"),
        ("POST", "/api/factory/drafts"),
        ("GET", "/api/factory/drafts/x"),
        ("GET", "/api/factory/agents"),
        ("POST", "/api/factory/agents/x/evaluations"),
        ("GET", "/api/factory/evaluations/ev-20261124-091500-x"),
        ("DELETE", "/api/factory/evaluations/ev-20261124-091500-x"),
    ] {
        let got = request(port, method, path, &host, None, Some("{}")).await;
        assert_eq!(got.status, 401, "{method} {path}");
    }

    let templates = call(
        "GET",
        "/api/factory/templates".into(),
        "/api/factory/templates",
        None,
        200,
    )
    .await;
    assert!(
        templates["templates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "researcher")
    );
    let implementer = templates["templates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "implementer")
        .unwrap();
    assert_eq!(
        implementer["needs"],
        "needs a deploy folder whose test check runs node --test"
    );

    // Drafts: from a template (no model), refused when they can't be one.
    let drafts = "/api/factory/drafts";
    let draft = call(
        "POST",
        drafts.into(),
        drafts,
        Some(serde_json::json!({ "template": "researcher", "name": "ask" })),
        201,
    )
    .await;
    assert_eq!(draft["provenance"]["source"], "template");
    assert_eq!(
        draft["blueprint"]["model"]["providers"],
        serde_json::json!(["codex"])
    );
    assert_eq!(draft["problems"], serde_json::json!([]));
    // Its cases' files, from the template, are in its fixtures folder.
    let fixtures = dir.join("factory/agents/ask/fixtures");
    for file in ["README.md", "src/main.py", "config.ini"] {
        assert!(fixtures.join(file).is_file(), "{file}");
    }
    let taken = call(
        "POST",
        drafts.into(),
        drafts,
        Some(serde_json::json!({ "template": "researcher", "name": "ask" })),
        409,
    )
    .await;
    assert!(
        taken["error"]
            .as_str()
            .unwrap()
            .contains("'ask' is already"),
        "{taken}"
    );
    for (body, why) in [
        (
            serde_json::json!({ "name": "x", "description": "   " }),
            "the description is empty",
        ),
        (
            serde_json::json!({ "name": "x", "template": "nope" }),
            "there is no template 'nope'",
        ),
        (
            serde_json::json!({ "name": "x" }),
            "describe what the agent should do, or start from a template",
        ),
        (
            serde_json::json!({ "name": "../x", "template": "researcher" }),
            "can't name an agent",
        ),
    ] {
        let refused = call("POST", drafts.into(), drafts, Some(body), 400).await;
        assert!(
            refused["error"].as_str().unwrap().contains(why),
            "{refused}"
        );
    }

    let one = "/api/factory/drafts/{name}";
    let got = call("GET", "/api/factory/drafts/ask".into(), one, None, 200).await;
    assert_eq!(got["blueprint"], draft["blueprint"]);
    call("GET", "/api/factory/drafts/nope".into(), one, None, 404).await;
    let mut blueprint = draft["blueprint"].clone();
    blueprint["title"] = "Asker".into();
    let saved = call(
        "PUT",
        "/api/factory/drafts/ask".into(),
        one,
        Some(blueprint.clone()),
        200,
    )
    .await;
    assert_eq!(
        (saved["passed"].clone(), saved["increases"].clone()),
        (true.into(), serde_json::json!([]))
    );
    let mut renamed = blueprint.clone();
    renamed["name"] = "other".into();
    call(
        "PUT",
        "/api/factory/drafts/ask".into(),
        one,
        Some(renamed),
        400,
    )
    .await;
    call(
        "PUT",
        "/api/factory/drafts/ask".into(),
        one,
        Some(serde_json::json!({ "name": "ask" })),
        400,
    )
    .await;
    let checked = call(
        "POST",
        "/api/factory/drafts/ask/check".into(),
        "/api/factory/drafts/{name}/check",
        Some(serde_json::json!({ "folders": ["nowhere"] })),
        200,
    )
    .await;
    assert_eq!(checked["passed"], false);
    assert!(
        checked["problems"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["code"] == "unknown_folder"),
        "{checked}"
    );

    let agents = call(
        "GET",
        "/api/factory/agents".into(),
        "/api/factory/agents",
        None,
        200,
    )
    .await;
    assert_eq!(agents["agents"][0]["name"], "ask");
    assert_eq!(agents["agents"][0]["title"], "Asker");
    let shown = call(
        "GET",
        "/api/factory/agents/ask".into(),
        "/api/factory/agents/{name}",
        None,
        200,
    )
    .await;
    assert_eq!(shown["state"], "draft");
    assert_eq!(shown["candidates"][0]["provider"], "codex");
    call(
        "GET",
        "/api/factory/agents/nope".into(),
        "/api/factory/agents/{name}",
        None,
        404,
    )
    .await;

    // An evaluation: its estimate first, and nothing runs.
    let evaluations = "/api/factory/agents/{name}/evaluations";
    let estimate = call(
        "POST",
        "/api/factory/agents/ask/evaluations".into(),
        evaluations,
        Some(serde_json::json!({ "confirm": false })),
        200,
    )
    .await;
    assert_eq!(
        (
            estimate["cases"].clone(),
            estimate["repetitions"].clone(),
            estimate["candidates"].clone(),
            estimate["runs"].clone()
        ),
        (10.into(), 3.into(), 1.into(), 30.into())
    );
    let fewer = call("POST", "/api/factory/agents/ask/evaluations".into(), evaluations,
        Some(serde_json::json!({ "confirm": false, "repetitions": 1, "candidates": [{ "provider": "codex", "model": "gpt-5", "effort": "high" }] })), 200).await;
    assert_eq!(
        (
            fewer["runs"].clone(),
            fewer["candidate_routes"][0]["model"].clone()
        ),
        (10.into(), "gpt-5".into())
    );
    assert!(
        !home.path().join("solo-eval").exists(),
        "nothing ran: no evaluation worker"
    );
    call(
        "POST",
        "/api/factory/agents/ask/evaluations".into(),
        evaluations,
        Some(serde_json::json!({ "confirm": false, "peer": "someone" })),
        400,
    )
    .await;
    call(
        "POST",
        "/api/factory/agents/nope/evaluations".into(),
        evaluations,
        Some(serde_json::json!({ "confirm": false })),
        404,
    )
    .await;
    // Without a way to run its evaluation worker, it can't be confirmed.
    let refused = call(
        "POST",
        "/api/factory/agents/ask/evaluations".into(),
        evaluations,
        Some(serde_json::json!({ "confirm": true })),
        409,
    )
    .await;
    assert!(
        refused["error"]
            .as_str()
            .unwrap()
            .contains("can't run your evaluation worker"),
        "{refused}"
    );
    // A suite that doesn't prove R2 is the request's problem; other errors the draft's.
    let mut unproven = blueprint.clone();
    unproven["evals"]["cases"]
        .as_array_mut()
        .unwrap()
        .retain(|c| c["requirement"] != "R2");
    call(
        "PUT",
        "/api/factory/drafts/ask".into(),
        one,
        Some(unproven),
        200,
    )
    .await;
    let invalid = call(
        "POST",
        "/api/factory/agents/ask/evaluations".into(),
        evaluations,
        Some(serde_json::json!({ "confirm": false })),
        400,
    )
    .await;
    assert!(
        invalid["error"].as_str().unwrap().contains("R2"),
        "{invalid}"
    );
    let mut broken = blueprint.clone();
    broken["skills"] = serde_json::json!(["no-such-skill"]);
    call(
        "PUT",
        "/api/factory/drafts/ask".into(),
        one,
        Some(broken),
        200,
    )
    .await;
    let errors = call(
        "POST",
        "/api/factory/agents/ask/evaluations".into(),
        evaluations,
        Some(serde_json::json!({ "confirm": false })),
        409,
    )
    .await;
    assert_eq!(
        errors["error"],
        "the draft has 1 error: fix it, then evaluate"
    );

    let id = "/api/factory/evaluations/{id}";
    call(
        "GET",
        "/api/factory/evaluations/ev-20261124-091500-ask".into(),
        id,
        None,
        404,
    )
    .await;
    call(
        "GET",
        "/api/factory/evaluations/not-an-id".into(),
        id,
        None,
        404,
    )
    .await;
    call(
        "DELETE",
        "/api/factory/evaluations/ev-20261124-091500-ask".into(),
        id,
        None,
        404,
    )
    .await;
    agent.shutdown().await;
}
/// The stand-in's model in the web UI's tests: topic routing picks the topic payments-release,
/// and the answer comes from its knowledge, with a source. It keeps the prompts it gets.
#[derive(Default)]
struct StandinModel {
    prompts: Mutex<Vec<String>>,
}

#[async_trait]
impl Executor for StandinModel {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, task: &LlmTask, _ctx: &TaskContext) -> anyhow::Result<Ran> {
        self.prompts.lock().unwrap().push(task.prompt.clone());
        let output = if task.prompt.contains("You route a question") {
            "```json\n{\"topic\": \"payments-release\"}\n```"
        } else {
            "```json\n{\"answer\": \"The payments release ships on Friday.\", \"sources\": \
             [{\"title\": \"Payments release plan\", \"section\": \"Dates\"}], \"covered\": \
             true}\n```"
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
async fn standin_ui(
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
async fn standin_call(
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

/// The ids of why the stand-in in `state` would not be active now.
fn inactive_ids(state: &Value) -> Vec<&str> {
    state["inactive"]
        .as_array()
        .unwrap()
        .iter()
        .map(|why| why["id"].as_str().unwrap())
        .collect()
}

/// Every file and folder under `dir`, each file with what it holds, but the web UI's sessions.
fn profile_files(
    dir: &std::path::Path,
) -> std::collections::BTreeMap<std::path::PathBuf, Option<Vec<u8>>> {
    let mut found = std::collections::BTreeMap::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path
                .file_name()
                .is_some_and(|name| name == "ui-sessions.json")
            {
                continue;
            }
            if path.is_dir() {
                folders.push(path.clone());
                found.insert(path, None);
            } else {
                let bytes = std::fs::read(&path).unwrap();
                found.insert(path, Some(bytes));
            }
        }
    }
    found
}

/// `GET /api/standin`, only with the access token, gives the stand-in's configuration as
/// `proofkin standin show` gives it (its text, and each setting with its defaults), whether
/// it would be active now and why not, what topics can pick from (Work IQ left out), and the
/// away state: with away auto, from the Outlook automatic replies as the agent last read them,
/// until when, and why reading them fails. Every stand-in route refuses a request without the
/// token.
#[tokio::test]
async fn the_standin_api_shows_the_configuration_and_the_away_state_only_with_the_token() {
    use proofkin::standin::away::{self, Absence, Failing, Failure, LastRead, Replies};
    use proofkin::standin::{Away, StandIn};

    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let topic = json!({ "about": "Pay", "knowledge": ["payments-release"] });
    let try_it = json!({ "asker": "adele@contoso.com", "question": "When?" });
    for (method, path, body) in [
        ("GET", "/api/standin", Value::Null),
        ("PUT", "/api/standin", json!({ "enabled": true })),
        ("PUT", "/api/standin/topics/pay", topic),
        ("DELETE", "/api/standin/topics/pay", Value::Null),
        ("POST", "/api/standin/never", json!({ "subject": "travel" })),
        ("DELETE", "/api/standin/never/health", Value::Null),
        ("POST", "/api/standin/try", try_it),
    ] {
        let anonymous = call_ui(port, None, method, path, body).await;
        assert_eq!(anonymous.status, 401, "{method} {path}: {}", anonymous.body);
    }
    assert!(!profile.standin_path().exists());

    let state = standin_call(port, &token, "GET", "/api/standin", Value::Null, 200).await;
    let standin = StandIn::default();
    assert_eq!(state["shown"], standin.describe(&profile), "{state}");
    assert_eq!(state["profile"], "alice");
    assert_eq!(state["enabled"], false);
    assert_eq!(state["active"], false);
    assert_eq!(inactive_ids(&state), ["off", "not-away", "no-topics"]);
    assert_eq!(state["inactive"][1]["reason"], "you are not away");
    let away = &state["away"];
    assert_eq!(away["setting"], "auto", "{state}");
    assert_eq!(away["from"], "automatic-replies");
    assert_eq!(away["away"], false);
    assert_eq!(away["until"], Value::Null);
    assert_eq!(away["read"], Value::Null);
    assert_eq!(away["shown"], Absence::now(Away::Auto, &profile).shown);
    assert_eq!(state["label"]["text"], "Alice Smith's stand-in (AI)");
    assert_eq!(state["label"]["default"], true);
    assert_eq!(state["audience"]["shown"], "everyone");
    assert_eq!(state["escalation"], Value::Null);
    assert_eq!(state["limits"]["per_asker_per_day"], 5);
    assert_eq!(state["limits"]["chat_cooldown"], "10m");
    assert_eq!(state["labels"]["labels"], json!(["General", "Public"]));
    assert_eq!(state["retention"]["days"], 30);
    let defaults = json!(proofkin::standin::DEFAULT_NEVER);
    assert_eq!(state["never"]["subjects"], defaults);
    assert_eq!(state["never"]["default"], true);
    assert_eq!(state["model"]["problem"], Value::Null, "{state}");
    assert_eq!(state["topics"], json!([]));
    let offer = &state["offer"];
    let names = |list: &Value| -> Vec<String> {
        let list = list.as_array().unwrap().iter();
        list.map(|item| item["name"].as_str().unwrap().to_owned())
            .collect()
    };
    let knowledge = names(&offer["knowledge"]);
    assert_eq!(knowledge, ["onboarding", "payments-release"]);
    assert!(names(&offer["skills"]).contains(&"release-notes".to_owned()));
    assert_eq!(names(&offer["mcp"]), ["team-wiki", "tickets"], "{offer}");
    let tools = json!(["get_ticket", "search_tickets"]);
    assert_eq!(offer["mcp"][1]["tools"], tools);

    let now = Utc::now().timestamp();
    let end = now + 2 * 86_400;
    let read = away::State {
        read: Some(LastRead {
            at: now - 60,
            replies: Replies::Scheduled {
                start: now - 3600,
                end,
            },
        }),
        failing: Some(Failing {
            since: now - 30,
            why: Failure::SignIn,
        }),
    };
    read.save(&away::path(&profile)).unwrap();
    let state = standin_call(port, &token, "GET", "/api/standin", Value::Null, 200).await;
    let absence = Absence::now(Away::Auto, &profile);
    let away = &state["away"];
    assert_eq!(away["away"], true, "{state}");
    assert_eq!(away["from"], "automatic-replies");
    assert_eq!(away["until"], json!(absence.until));
    assert_eq!(away["until_ms"], end * 1000);
    assert_eq!(away["shown"], absence.shown);
    assert_eq!(away["read"]["at_ms"], (now - 60) * 1000);
    assert_eq!(away["read"]["replies"]["status"], "scheduled");
    assert_eq!(away["read"]["replies"]["end_ms"], end * 1000);
    assert_eq!(away["failing"]["since_ms"], (now - 30) * 1000);
    assert_eq!(away["failing"]["why"], "Work IQ needs you to sign in again");
    assert_eq!(inactive_ids(&state), ["off", "no-topics"]);
    assert_eq!(state["shown"], standin.describe(&profile));
    assert!(
        !profile.standin_path().exists(),
        "reading wrote standin.json"
    );
    agent.shutdown().await;
}

/// `PUT /api/standin` changes every setting the `proofkin standin` commands change, as they
/// change them (on and off, away, the label, the audience, escalation, the limits, the
/// sensitivity labels, the model and the retention), keeping the settings it doesn't name,
/// and answers the state, which `GET /api/standin` gives too.
#[tokio::test]
async fn the_standin_api_changes_each_setting_as_the_commands_do() {
    use proofkin::standin::{Away, StandIn};

    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let change = json!({
        "enabled": true,
        "away": "on",
        "label": "Alice's helper",
        "audience": { "allow": "adele@contoso.com, megan@contoso.com" },
        "escalation": { "name": "Megan Bowen", "teams_user": "megan@contoso.com" },
        "limits": { "per_asker_per_day": 3, "chat_cooldown": "30m" },
        "labels": ["General", "Public", "Confidential"],
        "model": "planner-1",
        "retention": "14d"
    });
    let state = standin_call(port, &token, "PUT", "/api/standin", change, 200).await;
    let mut expected = StandIn {
        enabled: true,
        away: Away::On,
        ..StandIn::default()
    };
    expected.set_label("Alice's helper").unwrap();
    let people = [
        "adele@contoso.com".to_owned(),
        " megan@contoso.com".to_owned(),
    ];
    expected.audience.set_allow(&people).unwrap();
    expected
        .set_escalation("Megan Bowen", Some("megan@contoso.com"))
        .unwrap();
    expected.limits.set(Some(3), Some(1800)).unwrap();
    let labels = ["General", "Public", "Confidential"].map(str::to_owned);
    expected.set_labels(&labels).unwrap();
    expected.set_model("planner-1").unwrap();
    expected.set_retention(14).unwrap();
    let file = profile.standin_path();
    assert_eq!(StandIn::load(&file).unwrap(), expected);
    assert_eq!(state["shown"], expected.describe(&profile), "{state}");
    assert_eq!(state["enabled"], true);
    assert_eq!(inactive_ids(&state), ["no-topics"]);
    assert_eq!(state["away"]["from"], "setting");
    assert_eq!(state["away"]["away"], true);
    let hosting = state["polls"]["hosting"].as_str().unwrap_or_default();
    assert!(
        hosting.contains("isn't running as a sign-in service"),
        "{state}"
    );
    assert!(hosting.contains("proofkin service install"), "{state}");
    assert_eq!(state["label"]["text"], "Alice's helper (AI)");
    assert_eq!(state["label"]["set"], "Alice's helper");
    assert_eq!(state["label"]["ai_added"], true);
    assert_eq!(
        state["label"]["default_text"],
        "Alice Smith's stand-in (AI)"
    );
    let only = "only adele@contoso.com, megan@contoso.com";
    assert_eq!(state["audience"]["shown"], only);
    let contact = "Megan Bowen (Teams user megan@contoso.com)";
    assert_eq!(state["escalation"]["shown"], contact);
    assert_eq!(state["limits"]["per_asker_per_day"], 3);
    assert_eq!(state["limits"]["chat_cooldown"], "30m");
    assert_eq!(state["model"]["set"], "planner-1");
    assert_eq!(state["retention"]["days"], 14);
    assert_eq!(state["retention"]["default"], false);
    assert_eq!(state["labels"]["default"], false);

    let change = json!({
        "enabled": false,
        "away": "OFF",
        "audience": { "deny": ["sam@fabrikam.com"] },
        "escalation": null,
        "model": "default",
        "agent": "default"
    });
    let state = standin_call(port, &token, "PUT", "/api/standin", change, 200).await;
    expected.enabled = false;
    expected.away = Away::Off;
    let denied = ["sam@fabrikam.com".to_owned()];
    expected.audience.set_deny(&denied).unwrap();
    expected.escalation = None;
    expected.set_model("default").unwrap();
    expected.set_agent(&profile, "default").unwrap();
    assert_eq!(StandIn::load(&file).unwrap(), expected);
    assert_eq!(state["agent"]["set"], Value::Null);
    assert_eq!(state["agent"]["shown"], expected.describe_agent(&profile));
    assert_eq!(inactive_ids(&state), ["off", "not-away", "no-topics"]);
    assert_eq!(state["away"]["setting"], "off");
    assert_eq!(state["polls"]["hosting"], Value::Null, "off: no warning");
    assert_eq!(state["polls"]["overdue_ms"], Value::Null);
    assert_eq!(state["audience"]["shown"], "everyone but sam@fabrikam.com");
    assert_eq!(state["escalation"], Value::Null);
    assert_eq!(state["label"]["text"], "Alice's helper (AI)", "kept");

    let everyone = json!({ "audience": { "everyone": true } });
    let state = standin_call(port, &token, "PUT", "/api/standin", everyone, 200).await;
    expected.audience.set_everyone();
    assert_eq!(StandIn::load(&file).unwrap(), expected);
    assert_eq!(state["audience"]["shown"], "everyone");
    let shown = standin_call(port, &token, "GET", "/api/standin", Value::Null, 200).await;
    assert_eq!(shown, state);
    agent.shutdown().await;
}

/// The stand-in API refuses a change the `proofkin standin` commands refuse, with the same
/// message, naming the field that is wrong, and changes nothing, even of the settings the
/// same request got right: a retention, a limit or a chat cooldown out of range, no limit, a
/// person who isn't an email address or a Teams user ID, the labels `all`, an escalation
/// contact without a name, a stand-in agent the factory doesn't have, a value of the wrong
/// kind, a setting it doesn't have, and a topic
/// with knowledge the profile doesn't have, Work IQ or a tool its MCP server doesn't allow, a
/// reserved name, nothing it covers, a skill the profile doesn't have or an unknown mode;
/// removing a topic or a never-answer subject it doesn't have, and an empty subject.
#[tokio::test]
async fn the_standin_api_refuses_an_invalid_change_naming_the_field_and_keeps_the_file() {
    use proofkin::standin::{Audience, Limits, StandIn, Topic, TopicMode};

    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let label = json!({ "label": "Alice's helper" });
    standin_call(port, &token, "PUT", "/api/standin", label, 200).await;
    let file = profile.standin_path();
    let before = std::fs::read(&file).unwrap();

    let error = |e: anyhow::Error| format!("{e:#}");
    let fresh = StandIn::default;
    let refused_topic = |name: &str, about: &str, knowledge: &str, more: (&[&str], &[&str])| {
        let list =
            |items: &[&str]| -> Vec<String> { items.iter().map(|item| item.to_string()).collect() };
        let (skills, mcp) = more;
        let knowledge = [knowledge.to_owned()];
        let topic = Topic::new(
            name,
            about,
            &knowledge,
            &list(skills),
            &list(mcp),
            TopicMode::Answer,
        )
        .unwrap();
        error(topic.check(&profile).unwrap_err())
    };
    let pay = "/api/standin/topics/payments-release";
    let about = "The payments release";
    let none: &[&str] = &[];
    let cases = [
        (
            "PUT",
            "/api/standin",
            json!({ "label": "Changed", "retention": "0d" }),
            "retention",
            proofkin::standin::parse_retention("0d").unwrap_err(),
        ),
        (
            "PUT",
            "/api/standin",
            json!({ "limits": { "per_asker_per_day": 0 } }),
            "limits.per_asker_per_day",
            error(Limits::default().set(Some(0), None).unwrap_err()),
        ),
        (
            "PUT",
            "/api/standin",
            json!({ "limits": { "chat_cooldown": "30s" } }),
            "limits.chat_cooldown",
            proofkin::standin::parse_cooldown("30s").unwrap_err(),
        ),
        (
            "PUT",
            "/api/standin",
            json!({ "limits": {} }),
            "limits",
            "give --per-asker-per-day N, --chat-cooldown DURATION or both".to_owned(),
        ),
        (
            "PUT",
            "/api/standin",
            json!({ "enabled": true, "audience": { "allow": ["Adele Vance"] } }),
            "audience.allow",
            error(
                Audience::default()
                    .set_allow(&["Adele Vance".to_owned()])
                    .unwrap_err(),
            ),
        ),
        (
            "PUT",
            "/api/standin",
            json!({ "labels": "all" }),
            "labels",
            error(fresh().set_labels(&["all".to_owned()]).unwrap_err()),
        ),
        (
            "PUT",
            "/api/standin",
            json!({ "escalation": { "name": " " } }),
            "escalation.name",
            error(fresh().set_escalation(" ", None).unwrap_err()),
        ),
        (
            "PUT",
            "/api/standin",
            json!({ "escalation": { "name": "Megan Bowen", "teams_user": "Megan Bowen" } }),
            "escalation.teams_user",
            error(
                fresh()
                    .set_escalation("Megan Bowen", Some("Megan Bowen"))
                    .unwrap_err(),
            ),
        ),
        (
            "PUT",
            "/api/standin",
            json!({ "label": "two\nlines" }),
            "label",
            error(fresh().set_label("two\nlines").unwrap_err()),
        ),
        (
            "PUT",
            "/api/standin",
            json!({ "enabled": "yes" }),
            "enabled",
            "enabled is true or false".to_owned(),
        ),
        (
            "PUT",
            "/api/standin",
            json!({ "away": "sometimes" }),
            "away",
            "away is auto, on or off, not \"sometimes\"".to_owned(),
        ),
        (
            "PUT",
            "/api/standin",
            json!({ "label": "Changed", "agent": "no-such-agent" }),
            "agent",
            error(fresh().set_agent(&profile, "no-such-agent").unwrap_err()),
        ),
        (
            "PUT",
            "/api/standin",
            json!({ "colour": "blue" }),
            "colour",
            "the stand-in has no setting 'colour'".to_owned(),
        ),
        (
            "PUT",
            pay,
            json!({ "about": about, "knowledge": ["missing"] }),
            "knowledge",
            refused_topic("payments-release", about, "missing", (none, none)),
        ),
        (
            "PUT",
            pay,
            json!({
                "about": about,
                "knowledge": ["payments-release"],
                "mcp": { "workiq": ["search"] }
            }),
            "mcp",
            refused_topic(
                "payments-release",
                about,
                "payments-release",
                (none, &["workiq=search"]),
            ),
        ),
        (
            "PUT",
            pay,
            json!({
                "about": about,
                "knowledge": ["payments-release"],
                "mcp": ["tickets=delete_ticket"]
            }),
            "mcp",
            refused_topic(
                "payments-release",
                about,
                "payments-release",
                (none, &["tickets=delete_ticket"]),
            ),
        ),
        (
            "PUT",
            "/api/standin/topics/never",
            json!({ "about": about, "knowledge": ["payments-release"] }),
            "name",
            refused_topic("never", about, "payments-release", (none, none)),
        ),
        (
            "PUT",
            pay,
            json!({ "knowledge": ["payments-release"] }),
            "about",
            refused_topic("payments-release", "", "payments-release", (none, none)),
        ),
        (
            "PUT",
            pay,
            json!({ "about": about, "knowledge": ["payments-release"], "skills": ["nope"] }),
            "skills",
            refused_topic(
                "payments-release",
                about,
                "payments-release",
                (&["nope"], none),
            ),
        ),
        (
            "PUT",
            pay,
            json!({ "about": about, "knowledge": ["payments-release"], "mode": "sometimes" }),
            "mode",
            "a topic's mode is answer or take-message, not \"sometimes\"".to_owned(),
        ),
        (
            "DELETE",
            "/api/standin/topics/nope",
            Value::Null,
            "name",
            error(fresh().remove_topic("nope").unwrap_err()),
        ),
        (
            "POST",
            "/api/standin/never",
            json!({ "subject": " " }),
            "subject",
            error(fresh().add_never(" ").unwrap_err()),
        ),
        (
            "DELETE",
            "/api/standin/never/travel%20plans",
            Value::Null,
            "subject",
            error(fresh().remove_never("travel plans").unwrap_err()),
        ),
    ];
    for (method, path, body, field, message) in cases {
        let refused = standin_call(port, &token, method, path, body, 400).await;
        let expected = json!({ "error": message, "field": field });
        assert_eq!(refused, expected, "{method} {path}");
    }
    let after = std::fs::read(&file).unwrap();
    assert_eq!(after, before, "a refused change was saved");
    agent.shutdown().await;
}

/// The stand-in API adds a topic, picked from what the profile has (knowledge, skills and MCP
/// tools, one by one) with its mode, as `proofkin standin topic add` does, replaces the topic
/// of that name, and removes one whatever its case; it adds a never-answer subject once
/// whatever its case, and removes one by its name in the path.
#[tokio::test]
async fn the_standin_api_adds_and_removes_topics_and_never_answer_subjects() {
    use proofkin::standin::{DEFAULT_NEVER, StandIn, Topic, TopicMode};

    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let file = profile.standin_path();
    let pay = "/api/standin/topics/payments-release";
    let added = json!({
        "about": "The payments release",
        "knowledge": "payments-release",
        "skills": ["release-notes"],
        "mcp": { "tickets": ["get_ticket", " get_ticket"] }
    });
    let state = standin_call(port, &token, "PUT", pay, added, 200).await;
    let topic = Topic::new(
        "payments-release",
        "The payments release",
        &["payments-release".to_owned()],
        &["release-notes".to_owned()],
        &["tickets=get_ticket".to_owned()],
        TopicMode::Answer,
    )
    .unwrap();
    let saved = StandIn::load(&file).unwrap().topics;
    assert_eq!(saved, std::slice::from_ref(&topic));
    let shown = json!([{
        "name": "payments-release",
        "description": "The payments release",
        "knowledge": ["payments-release"],
        "skills": ["release-notes"],
        "mcp": { "tickets": ["get_ticket"] },
        "mode": "answer",
        "warning": null,
        "shown": topic.describe()
    }]);
    assert_eq!(state["topics"], shown);
    assert_eq!(inactive_ids(&state), ["off", "not-away"]);

    let replaced = json!({
        "about": "The payments release and its dates",
        "knowledge": ["payments-release"],
        "mcp": ["tickets=search_tickets,get_ticket"],
        "mode": "take-message"
    });
    let state = standin_call(port, &token, "PUT", pay, replaced, 200).await;
    let topics = StandIn::load(&file).unwrap().topics;
    assert_eq!(topics.len(), 1, "{state}");
    assert_eq!(topics[0].mode, TopicMode::TakeMessage);
    assert_eq!(topics[0].skills, Vec::<String>::new());
    let tools = json!({ "tickets": ["search_tickets", "get_ticket"] });
    assert_eq!(state["topics"][0]["mcp"], tools);
    assert_eq!(state["topics"][0]["mode"], "take-message");

    let onboarding = json!({
        "about": "Joining the team",
        "knowledge": ["onboarding"],
        "mcp": { "team-wiki": ["search_pages"] }
    });
    let path = "/api/standin/topics/onboarding";
    let state = standin_call(port, &token, "PUT", path, onboarding, 200).await;
    assert_eq!(state["topics"].as_array().unwrap().len(), 2);
    let removed = "/api/standin/topics/ONBOARDING";
    let state = standin_call(port, &token, "DELETE", removed, Value::Null, 200).await;
    let topics = StandIn::load(&file).unwrap().topics;
    let names: Vec<&str> = topics.iter().map(|topic| topic.name.as_str()).collect();
    assert_eq!(names, ["payments-release"], "{state}");

    let never = "/api/standin/never";
    let travel = json!({ "subject": " travel plans " });
    standin_call(port, &token, "POST", never, travel, 200).await;
    let again = json!({ "subject": "Travel Plans" });
    standin_call(port, &token, "POST", never, again, 200).await;
    let hr = "/api/standin/never/hr%20MATTERS";
    let state = standin_call(port, &token, "DELETE", hr, Value::Null, 200).await;
    let mut subjects: Vec<String> = DEFAULT_NEVER
        .iter()
        .filter(|subject| **subject != "HR matters")
        .map(|subject| subject.to_string())
        .collect();
    subjects.push("travel plans".to_owned());
    assert_eq!(StandIn::load(&file).unwrap().never_subjects(), subjects);
    assert_eq!(state["never"]["subjects"], json!(subjects));
    assert_eq!(state["never"]["default"], false);
    agent.shutdown().await;
}

/// `POST /api/standin/try` judges a name and a question as `proofkin standin ask` does: as
/// if the stand-in were on and the owner away, with the agent's model, answering the
/// decision, why and the reply as the asker would see it, and the trial as `ask` prints it.
/// It keeps nothing and counts toward no limit: with a limit of one reply per asker a day, the
/// same question gets the same answer again and again, the profile's files stay as they were,
/// with no stand-in log, and the feed doesn't show the question. It refuses an asker without
/// an email address and an empty question, as `ask` does, naming the field.
#[tokio::test]
async fn the_standin_api_tries_a_question_as_ask_does_and_keeps_nothing() {
    use proofkin::standin::{ASK_NOTE, StandIn, parse_asker};

    let home = tempfile::tempdir().unwrap();
    let model = Arc::new(StandinModel::default());
    let (profile, agent, port, token) = standin_ui(home.path(), model.clone()).await;
    let topic = json!({ "about": "The payments release", "knowledge": ["payments-release"] });
    let pay = "/api/standin/topics/payments-release";
    standin_call(port, &token, "PUT", pay, topic, 200).await;
    let settings = json!({
        "escalation": { "name": "Megan Bowen" },
        "limits": { "per_asker_per_day": 1 }
    });
    standin_call(port, &token, "PUT", "/api/standin", settings, 200).await;
    let before = profile_files(&profile.dir);

    let try_path = "/api/standin/try";
    let question = "When does the payments release ship?";
    let asked = json!({ "asker": "Adele Vance <adele@contoso.com>", "question": question });
    let reply = "Alice Smith's stand-in (AI)\n\nThe payments release ships on Friday.\n\n\
                 Sources: payments-release: \"Payments release plan\" (Dates)\n\nAlice Smith \
                 can confirm when they're back.";
    let first = standin_call(port, &token, "POST", try_path, asked.clone(), 200).await;
    assert_eq!(first["profile"], "alice");
    assert_eq!(first["note"], ASK_NOTE);
    assert_eq!(first["question"], question);
    assert_eq!(first["asker"]["email"], "adele@contoso.com");
    assert_eq!(first["decision"], "answer", "{first}");
    assert_eq!(first["topic"], "payments-release");
    let sources = json!([{ "title": "Payments release plan", "section": "Dates" }]);
    assert_eq!(first["sources"], sources);
    assert_eq!(first["reply"], reply);
    let shown = first["shown"].as_str().unwrap();
    let head = format!("profile 'alice': {ASK_NOTE}\n");
    assert!(shown.starts_with(&head), "{shown}");
    assert!(shown.contains("\n  decision  answer (rule "), "{shown}");
    let routed = model
        .prompts
        .lock()
        .unwrap()
        .iter()
        .any(|prompt| prompt.contains("You route a question") && prompt.contains(question));
    assert!(routed, "the agent's model didn't route the question");
    for _ in 0..2 {
        let again = standin_call(port, &token, "POST", try_path, asked.clone(), 200).await;
        assert_eq!(again["decision"], "answer", "{again}");
        assert_eq!(again["reply"], reply);
    }

    let pay_question = "What's the compensation and pay policy?";
    let pay_asked = json!({ "asker": "adele@contoso.com", "question": pay_question });
    let never = standin_call(port, &token, "POST", try_path, pay_asked, 200).await;
    assert_eq!(never["decision"], "take-message", "{never}");
    assert_eq!(never["rule"], 5);
    let why = "the question mentions \"compensation and pay\", a subject the stand-in never \
               answers";
    assert_eq!(never["reason"], why);
    let taken = "Alice Smith's stand-in (AI): Alice Smith is out. I've saved your question for \
                 them. For urgent issues, contact Megan Bowen.";
    assert_eq!(never["reply"], taken);

    let no_address = json!({ "asker": "Adele Vance", "question": question });
    let refused = standin_call(port, &token, "POST", try_path, no_address, 400).await;
    let why = parse_asker("Adele Vance").unwrap_err();
    assert_eq!(refused, json!({ "error": why, "field": "asker" }));
    let empty = json!({ "asker": "adele@contoso.com", "question": " " });
    let refused = standin_call(port, &token, "POST", try_path, empty, 400).await;
    let why = "give the question to ask, like \"When does the payments release ship?\"";
    assert_eq!(refused, json!({ "error": why, "field": "question" }));

    let after = profile_files(&profile.dir);
    assert_eq!(
        after, before,
        "trying a question changed the profile's files"
    );
    assert!(!profile.dir.join("standin").exists());
    assert!(!StandIn::load(&profile.standin_path()).unwrap().enabled);
    let page = call_ui(port, Some(&token), "GET", "/api/state", Value::Null).await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(!page.body.contains(question), "the feed shows the question");
    assert!(
        !page.body.contains(pay_question),
        "the feed shows the question"
    );
    agent.shutdown().await;
}

/// Runs the `section` of the Stand-in card's cases (tests/standin.test.cjs) on the page's own
/// scripts, against alice's web UI at `port` with its access `token`. tokio's process, so the
/// web UI, on this test's runtime, answers the page while node runs.
async fn standin_page(section: &str, port: u16, token: &str) {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/standin.test.cjs");
    let out = tokio::process::Command::new("node")
        .arg(cases)
        .arg(section)
        .arg(format!("http://127.0.0.1:{port}"))
        .arg(token)
        .output()
        .await
        .expect("node must be installed to run the Stand-in card tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{section}: {stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The stand-in topics in `answer` (`standin`, from GET or DELETE /api/kb/{topic}), by name,
/// each with whether it then only takes messages.
fn standin_users(answer: &Value) -> Vec<(String, bool)> {
    let mut users: Vec<(String, bool)> = answer["standin"]
        .as_array()
        .unwrap_or_else(|| panic!("{answer}"))
        .iter()
        .map(|t| {
            let name = t["name"].as_str().unwrap().to_owned();
            (name, t["takes_messages"].as_bool().unwrap())
        })
        .collect();
    users.sort();
    users
}

/// `DELETE /api/kb/{topic}`, only with the access token, deletes a knowledge base topic as
/// `proofkin kb remove` does, and answers the stand-in topics that answered from it, saying
/// which of them then only take messages (no other knowledge and no MCP tools left); `GET
/// /api/kb/{topic}` says the same beforehand, with the topic's size. A topic that is gone is
/// refused with 404 in plain words, an invalid name with 400; plan-lessons is deleted like
/// any other topic. The stand-in topics themselves stay as they were.
#[tokio::test]
async fn deleting_a_knowledge_topic_needs_the_token_and_names_the_stand_in_topics_using_it() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let topics = [
        (
            "pay",
            json!({ "about": "Pay", "knowledge": ["payments-release"] }),
        ),
        (
            "start",
            json!({ "about": "Start", "knowledge": ["onboarding", "payments-release"] }),
        ),
        (
            "issues",
            json!({
                "about": "Issues",
                "knowledge": ["payments-release"],
                "mcp": { "tickets": ["get_ticket"] }
            }),
        ),
        (
            "join",
            json!({ "about": "Join", "knowledge": ["onboarding"] }),
        ),
    ];
    for (name, body) in topics {
        let path = format!("/api/standin/topics/{name}");
        standin_call(port, &token, "PUT", &path, body, 200).await;
    }
    let standin = std::fs::read(profile.standin_path()).unwrap();
    let kb = profile.knowledge();
    let path = "/api/kb/payments-release";

    let anonymous = call_ui(port, None, "DELETE", path, Value::Null).await;
    assert_eq!(anonymous.status, 401, "{}", anonymous.body);
    assert!(kb.read("payments-release").is_ok(), "it stays");

    let users = vec![
        ("issues".to_owned(), false),
        ("pay".to_owned(), true),
        ("start".to_owned(), false),
    ];
    let shown = standin_call(port, &token, "GET", path, Value::Null, 200).await;
    let release = "The payments release ships on Friday.\n";
    assert_eq!(shown["chars"], release.chars().count(), "{shown}");
    assert_eq!(standin_users(&shown), users);
    assert!(shown.get("standin_error").is_none(), "{shown}");

    let removed = standin_call(port, &token, "DELETE", path, Value::Null, 200).await;
    assert_eq!(removed["removed"], "payments-release", "{removed}");
    assert_eq!(standin_users(&removed), users);
    assert_eq!(kb.names(), ["onboarding"]);
    standin_call(port, &token, "GET", path, Value::Null, 404).await;
    let ops = standin_call(port, &token, "GET", "/api/ops", Value::Null, 200).await;
    assert_eq!(ops["knowledge"].as_array().unwrap().len(), 1, "{ops}");
    assert_eq!(ops["knowledge"][0]["name"], "onboarding");

    // Gone already: refused in plain words, as an invalid name is.
    let missing = standin_call(port, &token, "DELETE", path, Value::Null, 404).await;
    assert_eq!(
        missing["error"],
        "There is no topic 'payments-release' any more."
    );
    let invalid = "/api/kb/Bad%20Name";
    let invalid = standin_call(port, &token, "DELETE", invalid, Value::Null, 400).await;
    let why = format!("{:#}", kb.remove("Bad Name").unwrap_err());
    assert_eq!(invalid["error"], why.as_str());
    assert_eq!(kb.names(), ["onboarding"]);

    // Now start has nothing else either; join never had.
    let onboarding = "/api/kb/onboarding";
    let shown = standin_call(port, &token, "GET", onboarding, Value::Null, 200).await;
    let users = vec![("join".to_owned(), true), ("start".to_owned(), true)];
    assert_eq!(standin_users(&shown), users);

    // plan-lessons goes like any other topic, lessons and all.
    kb.write(
        proofkin::retro::TOPIC,
        "- Keep checks small. (run `r1`, 2026-11-28 00:00:00 UTC) <!-- lesson:id -->\n",
        "",
    )
    .unwrap();
    let lessons = format!("/api/kb/{}", proofkin::retro::TOPIC);
    let removed = standin_call(port, &token, "DELETE", &lessons, Value::Null, 200).await;
    assert_eq!(removed["removed"], proofkin::retro::TOPIC);
    assert!(standin_users(&removed).is_empty(), "{removed}");
    assert_eq!(kb.names(), ["onboarding"]);
    assert_eq!(
        std::fs::read(profile.standin_path()).unwrap(),
        standin,
        "the stand-in topics stay as they were"
    );
    agent.shutdown().await;
}

/// A knowledge topic's dialog has Delete topic (tests/kb_topic.test.cjs, on the page's own
/// scripts against alice's web UI): its confirmation names the topic, its size and the
/// stand-in topics answering from it, saying which then only take messages; Cancel deletes
/// nothing; deleting closes the dialog and redraws the knowledge list without the topic,
/// focus on Import; a refusal shows inline in the server's words with the button back.
/// plan-lessons keeps Delete lesson for each lesson and gets Delete topic, which counts the
/// lessons left.
#[tokio::test]
async fn delete_topic_confirms_with_the_stand_in_topics_and_redraws_the_knowledge_list() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    profile
        .knowledge()
        .write(
            proofkin::retro::TOPIC,
            concat!(
                "- Keep checks small. (run `r1`, 2026-11-28 00:00:00 UTC) <!-- lesson:id -->\n",
                "- Check earlier. (run `r2`, 2026-11-28 01:00:00 UTC) <!-- lesson:id -->\n",
            ),
            "",
        )
        .unwrap();
    let topics = [
        (
            "pay",
            json!({ "about": "Pay", "knowledge": ["payments-release"] }),
        ),
        (
            "start",
            json!({ "about": "Start", "knowledge": ["onboarding", "payments-release"] }),
        ),
    ];
    for (name, body) in topics {
        let path = format!("/api/standin/topics/{name}");
        standin_call(port, &token, "PUT", &path, body, 200).await;
    }

    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/kb_topic.test.cjs");
    let out = tokio::process::Command::new("node")
        .arg(cases)
        .arg(format!("http://127.0.0.1:{port}"))
        .arg(&token)
        .output()
        .await
        .expect("node must be installed to run the Delete topic tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
    assert!(profile.knowledge().names().is_empty());
    agent.shutdown().await;
}

/// The lesson in `answer`'s lessons with `text`.
fn lesson_said<'a>(answer: &'a Value, text: &str) -> &'a Value {
    let lessons = answer["lessons"].as_array().unwrap();
    let found = lessons.iter().find(|lesson| lesson["text"] == text);
    found.unwrap_or_else(|| panic!("no lesson {text}: {answer}"))
}

/// plan-lessons takes the owner's say through the web UI's API, only with the access token:
/// `PUT /api/kb/plan-lessons/{id}` marks a lesson Useful or Not useful or pins it, `POST
/// /api/kb/plan-lessons` adds one in the owner's words; each answers the lessons with their
/// counts and what the drafter does with each (`drafter`), as GET does. A bad body is refused
/// with 400 in plain words, a lesson that is gone with 404; other topics take no lessons.
#[tokio::test]
async fn plan_lessons_take_useful_not_useful_pins_and_new_lessons_only_with_the_token() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let kb = profile.knowledge();
    kb.write(
        proofkin::retro::TOPIC,
        concat!(
            "- Keep checks small. (run `r1`, 2026-11-28 00:00:00 UTC) ",
            "<!-- lesson:id confirmed:2 contradicted:0 -->\n",
            "- Use one big step. (run `r2`, 2026-11-28 01:00:00 UTC) ",
            "<!-- lesson:id confirmed:0 contradicted:1 -->\n",
        ),
        "",
    )
    .unwrap();
    let topic = "/api/kb/plan-lessons";
    let shown = standin_call(port, &token, "GET", topic, Value::Null, 200).await;
    let small = lesson_said(&shown, "Keep checks small.");
    assert_eq!(
        (
            &small["confirmed"],
            &small["contradicted"],
            &small["drafter"]
        ),
        (&json!(2), &json!(0), &json!("reads")),
        "{shown}"
    );
    assert_eq!(small["run"], "r1");
    assert_eq!(
        (&small["by_owner"], &small["pinned"]),
        (&json!(false), &json!(false))
    );
    let big = lesson_said(&shown, "Use one big step.");
    assert_eq!(big["drafter"], "contradicted");
    assert!(big["feedback"].is_null());
    let small = format!("{topic}/{}", small["id"].as_str().unwrap());
    let big = format!("{topic}/{}", big["id"].as_str().unwrap());

    let before = kb.read(proofkin::retro::TOPIC).unwrap();
    let useful = json!({ "feedback": "useful" });
    let anonymous = call_ui(port, None, "PUT", &big, useful.clone()).await;
    assert_eq!(anonymous.status, 401, "{}", anonymous.body);
    let mine = json!({ "text": "Give UI steps an hour." });
    let anonymous = call_ui(port, None, "POST", topic, mine.clone()).await;
    assert_eq!(anonymous.status, 401, "{}", anonymous.body);
    assert_eq!(kb.read(proofkin::retro::TOPIC).unwrap(), before);

    // Useful: the drafter reads it although later runs contradicted it.
    let changed = standin_call(port, &token, "PUT", &big, useful, 200).await;
    let said = lesson_said(&changed, "Use one big step.");
    assert_eq!(
        (&said["feedback"], &said["drafter"]),
        (&json!("useful"), &json!("reads"))
    );
    assert_eq!(said["contradicted"], 1);
    // Not useful: it isn't read; pinning takes that back, and it is read first.
    let not_useful = json!({ "feedback": "not_useful" });
    let changed = standin_call(port, &token, "PUT", &small, not_useful, 200).await;
    let said = lesson_said(&changed, "Keep checks small.");
    assert_eq!(
        (&said["feedback"], &said["drafter"]),
        (&json!("not_useful"), &json!("not_useful"))
    );
    let pin = json!({ "pinned": true });
    let changed = standin_call(port, &token, "PUT", &small, pin, 200).await;
    let said = lesson_said(&changed, "Keep checks small.");
    assert_eq!(
        (&said["pinned"], &said["drafter"]),
        (&json!(true), &json!("pinned"))
    );
    assert!(said["feedback"].is_null(), "{changed}");
    let none = json!({ "feedback": "none" });
    let changed = standin_call(port, &token, "PUT", &big, none, 200).await;
    assert_eq!(
        lesson_said(&changed, "Use one big step.")["drafter"],
        "contradicted"
    );

    let refused = [
        (
            json!({ "feedback": "great" }),
            "feedback is useful, not_useful or none.",
        ),
        (
            json!({ "feedback": "useful", "pinned": true }),
            "Give either feedback or pinned.",
        ),
        (json!({}), "Give either feedback or pinned."),
    ];
    for (body, why) in refused {
        let answer = standin_call(port, &token, "PUT", &big, body, 400).await;
        assert_eq!(answer["error"], why);
    }
    let unknown = json!({ "colour": "red" });
    let answer = standin_call(port, &token, "PUT", &big, unknown, 400).await;
    assert!(
        answer["error"].as_str().unwrap().contains("colour"),
        "{answer}"
    );
    let gone = format!("{topic}/0000000000000000");
    let answer = standin_call(port, &token, "PUT", &gone, json!({ "pinned": true }), 404).await;
    assert_eq!(answer["error"], "That lesson is no longer in plan-lessons.");

    // Add lesson: the owner's words, read by the drafter with the others.
    let added = standin_call(port, &token, "POST", topic, mine.clone(), 200).await;
    let said = lesson_said(&added, "Give UI steps an hour.");
    assert_eq!(said["id"], added["added"], "{added}");
    assert_eq!(
        (&said["by_owner"], &said["run"]),
        (&json!(true), &json!(""))
    );
    assert_eq!(
        (&said["confirmed"], &said["drafter"]),
        (&json!(0), &json!("reads"))
    );
    assert_eq!(added["lessons"].as_array().unwrap().len(), 3);
    let refused = [
        (mine, "That lesson is already in plan-lessons."),
        (
            json!({ "text": " \n " }),
            "Write the lesson in a few words first.",
        ),
        (
            json!({ "text": "x".repeat(301) }),
            "A lesson is one line of at most 300 characters.",
        ),
    ];
    for (body, why) in refused {
        let answer = standin_call(port, &token, "POST", topic, body, 400).await;
        assert_eq!(answer["error"], why);
    }
    let other = json!({ "text": "Any words." });
    let answer = standin_call(port, &token, "POST", "/api/kb/onboarding", other, 400).await;
    assert!(
        answer["error"]
            .as_str()
            .unwrap()
            .starts_with("Only plan-lessons"),
        "{answer}"
    );
    let text = kb.read(proofkin::retro::TOPIC).unwrap();
    assert_eq!(proofkin::retro::lessons(&text).count(), 3, "{text}");
    assert!(
        text.contains("- Give UI steps an hour. (added by the owner, "),
        "{text}"
    );
    let shown = standin_call(port, &token, "GET", topic, Value::Null, 200).await;
    assert_eq!(shown["lessons"], added["lessons"]);
    agent.shutdown().await;
}

/// The plan-lessons dialog (tests/plan_lessons.test.cjs, on the page's own scripts against
/// alice's web UI): each lesson shows where it came from, its counts and whether the drafter
/// reads it, with Useful, Not useful and Pin as toggles named for the lesson that keep the
/// focus and say "Saving…" while they save; Add lesson has its label above, its hint below
/// and its errors inline in the server's words, keeping what was typed, and puts the new
/// lesson first; a lesson gone meanwhile is said inline; text meets WCAG AA in both themes.
#[tokio::test]
async fn plan_lessons_dialog_shows_counts_and_takes_feedback_pins_and_new_lessons() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    profile
        .knowledge()
        .write(
            proofkin::retro::TOPIC,
            concat!(
                "- Keep checks small. (run `r1`, 2026-11-28 00:00:00 UTC) ",
                "<!-- lesson:id confirmed:2 contradicted:0 -->\n",
                "- Use one big step. (run `r2`, 2026-11-28 01:00:00 UTC) ",
                "<!-- lesson:id confirmed:0 contradicted:1 -->\n",
            ),
            "",
        )
        .unwrap();
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_lessons.test.cjs");
    let out = tokio::process::Command::new("node")
        .arg(cases)
        .arg(format!("http://127.0.0.1:{port}"))
        .arg(&token)
        .output()
        .await
        .expect("node must be installed to run the plan-lessons dialog tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
    let text = profile.knowledge().read(proofkin::retro::TOPIC).unwrap();
    let rows: Vec<_> = proofkin::retro::lessons(&text).collect();
    assert_eq!(rows.len(), 2, "{text}");
    let mine = rows
        .iter()
        .find(|row| row.by_owner)
        .expect("the owner's lesson");
    assert_eq!((mine.text, mine.pinned), ("Give UI steps an hour.", true));
    let small = rows
        .iter()
        .find(|row| row.text == "Keep checks small.")
        .unwrap();
    assert!(small.pinned && small.feedback.is_none(), "{text}");
    agent.shutdown().await;
}

/// Saves alice's automatic replies as the agent last read them a minute ago: scheduled until
/// two days from now, and reading them failing since 30 seconds ago for want of a sign-in.
fn standin_away_read(profile: &Profile) {
    use proofkin::standin::away::{self, Failing, Failure, LastRead, Replies};

    let now = Utc::now().timestamp();
    let read = away::State {
        read: Some(LastRead {
            at: now - 60,
            replies: Replies::Scheduled {
                start: now - 3600,
                end: now + 2 * 86_400,
            },
        }),
        failing: Some(Failing {
            since: now - 30,
            why: Failure::SignIn,
        }),
    };
    read.save(&away::path(profile)).unwrap();
}

/// The web UI's Stand-in card shows whether the stand-in is on and would answer now, its away
/// mode, whether the owner counts as away and until when (with when the automatic replies
/// were last read and why reading them fails), when the agent last polled the Teams chats,
/// the warning while the stand-in is on and the owner away but the agent isn't running as a
/// sign-in service, the label and the topics, and turns it on and
/// off. Its dialog changes every setting the `proofkin standin` commands change: away mode,
/// the label (with a preview), the model and retention; topics, with the knowledge, skills and
/// MCP tools picked from what the profile offers (not Work IQ) and their mode, added, changed
/// and removed after a confirmation; never-answer subjects added and removed; the audience,
/// sensitivity labels, escalation and limits. Each refused change shows the endpoint's own
/// message next to the field it names, tied to it and focused, keeping what was typed, and
/// saves nothing; an unchanged form sends nothing; each button says it is busy while it saves.
#[tokio::test]
async fn the_standin_card_shows_the_state_and_changes_each_setting_naming_the_field_in_error() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    standin_away_read(&profile);

    standin_page("card", port, &token).await;

    let state = standin_call(port, &token, "GET", "/api/standin", Value::Null, 200).await;
    assert_eq!(state["enabled"], true, "{state}");
    assert_eq!(state["away"]["setting"], "on");
    assert_eq!(state["label"]["set"], "Alice's helper");
    assert_eq!(state["retention"]["days"], 45);
    assert_eq!(state["audience"]["everyone"], true);
    assert_eq!(state["audience"]["deny"], json!([]));
    assert_eq!(state["limits"]["per_asker_per_day"], 3);
    assert_eq!(state["limits"]["chat_cooldown_secs"], 900);
    let mut labels: Vec<&str> = state["labels"]["labels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|label| label.as_str().unwrap())
        .collect();
    labels.sort_unstable();
    assert_eq!(labels, ["Confidential", "General"]);
    assert_eq!(state["escalation"], Value::Null);
    let topics = &state["topics"];
    assert_eq!(topics.as_array().unwrap().len(), 1, "{topics}");
    assert_eq!(topics[0]["name"], "payments-release");
    assert_eq!(topics[0]["mode"], "answer");
    assert_eq!(topics[0]["knowledge"], json!(["payments-release"]));
    assert_eq!(topics[0]["skills"], json!([]));
    let tools = json!({ "tickets": ["get_ticket", "search_tickets"] });
    assert_eq!(topics[0]["mcp"], tools);
    let defaults = json!(proofkin::standin::DEFAULT_NEVER);
    assert_eq!(state["never"]["subjects"], defaults);
    assert_eq!(state["never"]["default"], false, "the list was changed");
    agent.shutdown().await;
}

/// The Stand-in card's Try it box takes a name and a question and shows the decision, the
/// rule, why, the topic and sources, and the reply as the asker would get it, for an answer,
/// a never-answer subject and an asker outside the organization; it shows the endpoint's
/// refusal of an asker without an address or an empty question next to that field. Trying
/// keeps nothing: the profile's files stay as they were, the stand-in stays off, and the
/// feed doesn't show the question.
#[tokio::test]
async fn the_standin_try_it_box_shows_the_decision_and_the_reply() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let topic = json!({ "about": "The payments release", "knowledge": ["payments-release"] });
    let pay = "/api/standin/topics/payments-release";
    standin_call(port, &token, "PUT", pay, topic, 200).await;
    let before = profile_files(&profile.dir);

    standin_page("try", port, &token).await;

    assert_eq!(
        profile_files(&profile.dir),
        before,
        "trying a question changed the profile's files"
    );
    let page = call_ui(port, Some(&token), "GET", "/api/state", Value::Null).await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(
        !page.body.contains("When does the payments release ship?"),
        "the feed shows the question"
    );
    agent.shutdown().await;
}

/// The Stand-in card and its dialog follow the accessibility guidelines on each tab: every
/// control has a name, every text field and group is described by its error, lists are
/// lists and groups have legends, nothing hidden is tabbable, the keyboard order follows the
/// page, the tabs are one stop that the arrow keys, Home and End move between (wrapping),
/// Escape gives focus back to the button that opened the dialog, Try it's result is
/// announced, and text (errors and warnings too) meets WCAG AA contrast in the light and
/// dark themes.
#[tokio::test]
async fn the_standin_card_is_labelled_keyboard_usable_and_meets_text_contrast_in_both_themes() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    standin_away_read(&profile);
    let topic = json!({ "about": "The payments release", "knowledge": ["payments-release"] });
    let pay = "/api/standin/topics/payments-release";
    standin_call(port, &token, "PUT", pay, topic, 200).await;
    standin_logged(&profile);

    standin_page("accessibility", port, &token).await;
    agent.shutdown().await;
}

/// Writes alice's stand-in log as the stand-in keeps it, at now: a1a1a1a1 answered an hour
/// ago from payments-release, with an https source and a `javascript:` one, its reply posted;
/// b2b2b2b2 a taken message from Megan Bowen two hours ago, for two reasons; d4d4d4d4 skipped
/// three hours ago; c3c3c3c3 a taken message from the peer bob two days ago; e5e5e5e5 a taken
/// message three days ago, marked done a day ago; and 0a0a0a0a, a taken message never marked
/// done, a hundred days ago: past the retention period and the queue's 90 days. Returns now.
fn standin_logged(profile: &Profile) -> u64 {
    use proofkin::standin::log::{Entry, Posting, Who};
    use proofkin::standin::{Decision, Source};

    const DAY: u64 = 86_400;
    let now = u64::try_from(Utc::now().timestamp()).unwrap();
    let who = |id: &str, name: &str| Who {
        id: id.into(),
        name: name.into(),
    };
    let took = "Alice's stand-in (AI): Alice is away. I've taken a message for her.";
    let taken = Entry {
        id: String::new(),
        at: now,
        asker: who("adele@contoso.com", "Adele Vance"),
        chat: "19:payments@thread.v2".into(),
        question_id: None,
        team_id: None,
        root_id: None,
        question: String::new(),
        decision: Decision::TakeMessage,
        rule: 8,
        reason: "no topic answers it".into(),
        reasons: Vec::new(),
        topic: None,
        reply: Some(took.into()),
        sources: Vec::new(),
        model: None,
        posting: None,
        done: None,
        answers: Vec::new(),
    };
    let entries = [
        Entry {
            id: "0a0a0a0a".into(),
            at: now - 100 * DAY,
            question: "Can we talk about the spring offsite?".into(),
            ..taken.clone()
        },
        Entry {
            id: "e5e5e5e5".into(),
            at: now - 3 * DAY,
            question: "Can you sign off the budget?".into(),
            done: Some(now - DAY),
            ..taken.clone()
        },
        Entry {
            id: "c3c3c3c3".into(),
            at: now - 2 * DAY,
            asker: who("bob", "bob"),
            chat: "bob".into(),
            question: "Who owns the billing service?".into(),
            ..taken.clone()
        },
        Entry {
            id: "d4d4d4d4".into(),
            at: now - 3 * 3600,
            question: "lunch today?".into(),
            decision: Decision::Skip,
            rule: 1,
            reason: "it isn't a question for Alice".into(),
            reply: None,
            ..taken.clone()
        },
        Entry {
            id: "b2b2b2b2".into(),
            at: now - 2 * 3600,
            asker: who("megan@contoso.com", "Megan Bowen"),
            chat: "19:design@thread.v2".into(),
            question_id: Some("1700000000002".into()),
            question: "Can you review my design doc by Friday?".into(),
            reasons: vec![
                "it asks Alice to do something".into(),
                "no topic answers it".into(),
            ],
            ..taken.clone()
        },
        Entry {
            id: "a1a1a1a1".into(),
            at: now - 3600,
            question: "When does the payments release ship?".into(),
            decision: Decision::Answer,
            reason: "the topic payments-release answers it".into(),
            topic: Some("payments-release".into()),
            reply: Some("Alice's stand-in (AI): The payments release ships on Friday.".into()),
            sources: vec![
                Source {
                    title: "Payments release plan".into(),
                    link: Some("https://wiki.contoso.com/payments".into()),
                    section: Some("Dates".into()),
                },
                Source {
                    title: "Runbook".into(),
                    link: Some("javascript:alert(1)".into()),
                    section: None,
                },
            ],
            model: Some("copilot/gpt-5".into()),
            posting: Some(Posting::Posted {
                at: now - 3590,
                id: "msg-1".into(),
            }),
            ..taken
        },
    ];
    let path = profile.standin_log_path();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let lines: String = entries
        .iter()
        .map(|entry| format!("{}\n", serde_json::to_string(entry).unwrap()))
        .collect();
    std::fs::write(&path, lines).unwrap();
    now
}

/// The ids of the log entries in `list`, in order.
fn entry_ids(list: &Value) -> Vec<&str> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["id"].as_str().unwrap())
        .collect()
}

/// The web UI's stand-in queue and log, for the owner's page only (each endpoint refuses a
/// request without the access token). The queue lists the taken messages not marked done, as
/// `proofkin standin queue` does, oldest first, each with who asked, when, where and the
/// question. The log lists the decisions newest first, as `proofkin standin log` keeps them
/// (not a question past the retention period that no longer waits), each with its reply,
/// sources and reason; `since` keeps only the newer ones, and a `since` it can't read is
/// refused naming it. Marking a question done refuses an answered or skipped question and an
/// ID the log doesn't have in `log::mark_done`'s words, naming the field `id`, and changes
/// nothing; a taken message leaves the queue, stays in the log with when it was marked done,
/// and a second Done keeps that time.
#[tokio::test]
async fn the_standin_api_lists_the_queue_and_the_log_and_marks_only_a_taken_message_done() {
    use proofkin::standin::log;

    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let now = standin_logged(&profile);

    for (method, path) in [
        ("GET", "/api/standin/queue"),
        ("GET", "/api/standin/log"),
        ("POST", "/api/standin/queue/b2b2b2b2/done"),
    ] {
        let response = call_ui(port, None, method, path, Value::Null).await;
        assert_eq!(response.status, 401, "{method} {path}: {}", response.body);
    }
    let get = |path: &'static str| {
        let token = token.clone();
        async move { standin_call(port, &token, "GET", path, Value::Null, 200).await }
    };

    let queue = get("/api/standin/queue").await;
    assert_eq!(entry_ids(&queue["queue"]), ["c3c3c3c3", "b2b2b2b2"]);
    let cli: Vec<String> = log::queue(&profile, now)
        .unwrap()
        .into_iter()
        .map(|entry| entry.id)
        .collect();
    assert_eq!(
        entry_ids(&queue["queue"]),
        cli,
        "as `standin queue` lists it"
    );
    let bob = &queue["queue"][0];
    assert_eq!(bob["asker"], json!({ "id": "bob", "name": "bob" }));
    assert_eq!(bob["where"], "bob");
    assert_eq!(bob["question"], "Who owns the billing service?");
    assert_eq!(bob["at_ms"], json!((now - 2 * 86_400) * 1000));
    assert_eq!(bob["decision"], "take-message");
    assert_eq!(bob["waits"], true);
    assert_eq!(bob["done_ms"], Value::Null);

    let all = get("/api/standin/log").await;
    let newest_first = ["a1a1a1a1", "b2b2b2b2", "d4d4d4d4", "c3c3c3c3", "e5e5e5e5"];
    assert_eq!(entry_ids(&all["log"]), newest_first, "{all}");
    assert_eq!(all["since"], Value::Null);
    assert_eq!(all["retention"]["days"], 30);
    assert_eq!(all["queue_days"], log::QUEUE_DAYS);
    let answered = &all["log"][0];
    assert_eq!(answered["decision"], "answer");
    assert_eq!(
        answered["reply"],
        "Alice's stand-in (AI): The payments release ships on Friday."
    );
    assert_eq!(answered["reason"], "the topic payments-release answers it");
    assert_eq!(answered["topic"], "payments-release");
    assert_eq!(
        answered["sources"][0]["link"],
        "https://wiki.contoso.com/payments"
    );
    assert_eq!(answered["sources"][1]["link"], "javascript:alert(1)");
    assert_eq!(answered["posting"]["result"], "posted");
    assert_eq!(answered["waits"], false);
    assert_eq!(all["log"][1]["reasons"].as_array().unwrap().len(), 2);
    assert_eq!(all["log"][2]["decision"], "skip");
    assert_eq!(all["log"][2].get("reply"), None, "a skip has no reply");
    assert_eq!(all["log"][4]["done_ms"], json!((now - 86_400) * 1000));
    let kept: Vec<String> = log::entries(&profile, now, 30 * 86_400, None)
        .unwrap()
        .into_iter()
        .rev()
        .map(|entry| entry.id)
        .collect();
    assert_eq!(entry_ids(&all["log"]), kept, "as `standin log` keeps it");

    let recent = get("/api/standin/log?since=1d").await;
    assert_eq!(
        entry_ids(&recent["log"]),
        ["a1a1a1a1", "b2b2b2b2", "d4d4d4d4"]
    );
    assert_eq!(recent["since"], 86_400);
    let bad = standin_call(
        port,
        &token,
        "GET",
        "/api/standin/log?since=soon",
        Value::Null,
        400,
    )
    .await;
    assert_eq!(bad["field"], "since", "{bad}");
    assert_eq!(bad["error"], log::parse_since("soon").unwrap_err());

    // Refused: an answered question, a skipped one, and an ID the log doesn't have.
    let before = std::fs::read(profile.standin_log_path()).unwrap();
    for id in ["a1a1a1a1", "d4d4d4d4", "00000000"] {
        let path = format!("/api/standin/queue/{id}/done");
        let refused = call_ui(port, Some(&token), "POST", &path, Value::Null).await;
        assert_eq!(refused.status, 400, "{id}: {}", refused.body);
        let refused = refused.json();
        assert_eq!(refused["field"], "id", "{refused}");
        let expected = log::mark_done(&profile, id, now).unwrap_err();
        assert_eq!(refused["error"], format!("{expected:#}"), "{id}");
    }
    let answered_why = call_ui(
        port,
        Some(&token),
        "POST",
        "/api/standin/queue/a1a1a1a1/done",
        Value::Null,
    )
    .await
    .json();
    assert!(
        answered_why["error"]
            .as_str()
            .unwrap()
            .contains("the stand-in decided answer for it"),
        "{answered_why}"
    );
    assert_eq!(
        std::fs::read(profile.standin_log_path()).unwrap(),
        before,
        "a refused Done changed the log"
    );

    // Done: out of the queue, in the log with when.
    let done = standin_call(
        port,
        &token,
        "POST",
        "/api/standin/queue/b2b2b2b2/done",
        Value::Null,
        200,
    )
    .await;
    assert_eq!(done["done"]["id"], "b2b2b2b2");
    assert_eq!(done["done"]["waits"], false);
    let marked = done["done"]["done_ms"]
        .as_u64()
        .expect("when it was marked done");
    assert!(marked >= now * 1000, "{done}");
    assert_eq!(entry_ids(&done["queue"]), ["c3c3c3c3"]);
    assert_eq!(
        entry_ids(&get("/api/standin/queue").await["queue"]),
        ["c3c3c3c3"]
    );
    let later = get("/api/standin/log").await;
    assert_eq!(
        entry_ids(&later["log"]),
        newest_first,
        "it stays in the log"
    );
    assert_eq!(later["log"][1]["done_ms"], marked);
    let again = standin_call(
        port,
        &token,
        "POST",
        "/api/standin/queue/b2b2b2b2/done",
        Value::Null,
        200,
    )
    .await;
    assert_eq!(
        again["done"]["done_ms"], marked,
        "a second Done keeps the time"
    );
    let cli: Vec<String> = log::queue(&profile, now + 60)
        .unwrap()
        .into_iter()
        .map(|entry| entry.id)
        .collect();
    assert_eq!(cli, ["c3c3c3c3"], "`standin queue` agrees");
    agent.shutdown().await;
}

/// The web UI answers a question in the queue for the owner's page only (401 without the
/// access token). Send to asker and Save to topic together post the owner's answer through
/// Work IQ (here the fake Work IQ CLI) in the question's own Teams chat, quoting its message,
/// with the text as written and no AI label, and add the question and answer to the topic's
/// knowledge as an FAQ entry answered by Alice Smith on the day; the question leaves the
/// queue, marked done, and the log keeps the answer, the posted message and the topic. Save
/// to topic alone answers a peer's question. Refused, naming the field and changing nothing:
/// a send to a peer's question, an empty answer, neither send nor save, a topic the stand-in
/// doesn't have, an answered question, an unknown field, and a question already answered.
#[tokio::test]
async fn the_standin_api_answers_a_queued_question_sending_it_to_the_asker_and_saving_it() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let (_bin, cli_state) = standin_workiq_actions(&profile);
    let topic = json!({ "about": "The payments release", "knowledge": ["payments-release"] });
    let pay = "/api/standin/topics/payments-release";
    standin_call(port, &token, "PUT", pay, topic, 200).await;
    standin_logged(&profile);
    let knowledge = || {
        let kb = profile.knowledge();
        kb.read_if_exists("payments-release").unwrap().unwrap()
    };
    let actions = || standin_actions(cli_state.path());
    let answer = "Yes: I'll review it on Thursday.";
    let both = json!({ "text": answer, "send": true, "topic": "payments-release" });
    let path = "/api/standin/queue/b2b2b2b2/answer";
    let unauthorized = call_ui(port, None, "POST", path, both.clone()).await;
    assert_eq!(unauthorized.status, 401, "{}", unauthorized.body);

    let log_before = std::fs::read(profile.standin_log_path()).unwrap();
    let kb_before = knowledge();
    for (id, body, field, why) in [
        (
            "c3c3c3c3",
            json!({ "text": answer, "send": true }),
            "send",
            "in bob",
        ),
        (
            "b2b2b2b2",
            json!({ "text": " ", "send": true }),
            "text",
            "write your answer",
        ),
        (
            "b2b2b2b2",
            json!({ "text": answer }),
            "send",
            "save it to a topic, or both",
        ),
        (
            "b2b2b2b2",
            json!({ "text": answer, "topic": "billing" }),
            "topic",
            "no topic",
        ),
        (
            "a1a1a1a1",
            both.clone(),
            "id",
            "the stand-in decided answer",
        ),
        (
            "b2b2b2b2",
            json!({ "text": answer, "to": "x" }),
            "answer.to",
            "no field 'to'",
        ),
    ] {
        let path = format!("/api/standin/queue/{id}/answer");
        let refused = standin_call(port, &token, "POST", &path, body, 400).await;
        assert_eq!(refused["field"], field, "{refused}");
        let error = refused["error"].as_str().unwrap();
        assert!(error.contains(why), "{why:?} isn't in {error:?}");
    }
    assert_eq!(
        std::fs::read(profile.standin_log_path()).unwrap(),
        log_before,
        "a refused answer changed the log"
    );
    assert_eq!(knowledge(), kb_before);
    assert_eq!(actions(), Vec::<Value>::new(), "a refused answer was sent");

    let answered = standin_call(port, &token, "POST", path, both.clone(), 200).await;
    assert_eq!(
        actions(),
        [json!({
            "actionUrl": "/chats/19:design@thread.v2/messages/replyWithQuote",
            "jsonBody": {
                "messageIds": ["1700000000002"],
                "replyMessage": { "body": { "contentType": "text", "content": answer } },
            },
        })],
        "posted in Megan's chat, quoting her question, without a label"
    );
    let entry = &answered["answered"];
    assert_eq!(entry["id"], "b2b2b2b2");
    assert_eq!(entry["waits"], false);
    assert!(entry["done_ms"].is_u64(), "{entry}");
    let logged = &entry["answers"][0];
    assert_eq!(logged["text"], answer);
    assert_eq!(logged["sent"]["result"], "posted");
    assert_eq!(logged["sent"]["id"], "reply-1");
    assert_eq!(
        logged["saved"],
        json!({ "topic": "payments-release", "knowledge": "payments-release" })
    );
    let at = logged["at"].as_i64().unwrap();
    assert_eq!(logged["at_ms"], json!(at * 1000));
    let day = chrono::DateTime::from_timestamp(at, 0)
        .unwrap()
        .format("%Y-%m-%d");
    assert_eq!(
        knowledge(),
        format!(
            "{}\n\n## FAQ: Can you review my design doc by Friday?\n\n{answer}\n\nAnswered by \
             Alice Smith on {day}.\n",
            kb_before.trim_end()
        )
    );
    assert_eq!(entry_ids(&answered["queue"]), ["c3c3c3c3"]);

    let again = standin_call(port, &token, "POST", path, both, 400).await;
    assert_eq!(again["field"], "id", "{again}");
    let save = json!({ "text": "The billing team owns it.", "topic": "payments-release" });
    let bob = "/api/standin/queue/c3c3c3c3/answer";
    let saved = standin_call(port, &token, "POST", bob, save, 200).await;
    assert_eq!(saved["answered"]["answers"][0].get("sent"), None);
    assert_eq!(saved["queue"], json!([]));
    assert!(knowledge().contains("## FAQ: Who owns the billing service?\n\nThe billing team"));
    assert_eq!(actions().len(), 1, "saving alone sends nothing");
    agent.shutdown().await;
}

/// Signs alice (as Alice Smith) in to Work IQ through the fake Work IQ CLI, which keeps the
/// actions it is asked to do (posting in Teams): see [`standin_actions`]. Returns the CLI's
/// folder and its state's, which must outlive the test.
fn standin_workiq_actions(profile: &Profile) -> (tempfile::TempDir, tempfile::TempDir) {
    use proofkin::profile::{WorkIqAccount, WorkIqConnection};

    let (bin, cli_state) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let cli = fake_workiq_cli_at(bin.path(), cli_state.path(), "actions");
    let mut signed_in = profile.clone();
    signed_in.config.workiq = Some(WorkIqAccount {
        connection: WorkIqConnection::Cli {
            account: Some("alice@contoso.com".into()),
            program: Some(cli),
        },
        upn: "alice@contoso.com".into(),
        display_name: "Alice Smith".into(),
        tenant_id: "tenant".into(),
        added: 0,
    });
    signed_in.save().unwrap();
    (bin, cli_state)
}

/// The actions the fake Work IQ CLI of [`standin_workiq_actions`] was asked to do, oldest
/// first: each call's arguments.
fn standin_actions(cli_state: &std::path::Path) -> Vec<Value> {
    match std::fs::read_to_string(cli_state.join("actions.jsonl")) {
        Ok(text) => text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// The Stand-in card answers a question in the queue in a dialog: Answer… opens it with the
/// question quoted and focus in the answer; Send to asker is ticked for a question asked in a
/// Teams chat, and can't be ticked for a peer's (the hint says why); the topic shows once
/// Save to topic is ticked; the primary button says what it does and that it is busy. Each
/// refusal (an empty answer, neither send nor save, a topic the stand-in no longer has) shows
/// next to its field in the server's words, keeping what was typed. Send and save posts the
/// answer in Megan's chat through Work IQ (the fake Work IQ CLI) and adds the FAQ entry; the
/// question leaves the queue, the log shows the answer, and focus goes to the next question's
/// Answer…. Escape closes the dialog and gives focus back.
#[tokio::test]
async fn the_standin_card_answers_a_queued_question_in_a_dialog_sending_and_saving_it() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let (_bin, cli_state) = standin_workiq_actions(&profile);
    let topic = json!({ "about": "The payments release", "knowledge": ["payments-release"] });
    let pay = "/api/standin/topics/payments-release";
    standin_call(port, &token, "PUT", pay, topic, 200).await;
    standin_logged(&profile);

    standin_page("answer", port, &token).await;

    let posted = standin_actions(cli_state.path());
    assert_eq!(posted.len(), 1, "{posted:?}");
    let url = "/chats/19:design@thread.v2/messages/replyWithQuote";
    assert_eq!(posted[0]["actionUrl"], url);
    assert_eq!(
        posted[0]["jsonBody"]["replyMessage"]["body"]["content"],
        "Yes: I'll review it on Thursday."
    );
    let kb = profile.knowledge();
    let faq = kb.read_if_exists("payments-release").unwrap().unwrap();
    assert!(
        faq.contains("## FAQ: Can you review my design doc by Friday?"),
        "{faq}"
    );
    assert!(
        faq.contains("## FAQ: Who owns the billing service?"),
        "{faq}"
    );
    agent.shutdown().await;
}

/// The web UI's digest of the owner's time away (GET /api/standin/digest), for the owner's
/// page only, is `proofkin standin digest`'s: with no time away yet, none, saying so; while
/// the stand-in is on and the owner away, the time away so far, with the counts by decision,
/// each answered question with who asked, its gist, topic and sources, and the taken messages
/// that still wait; with `since`, that time, and a `since` it can't read is refused naming it.
/// It says where digests go: nowhere but the web UI without sign-off notices, else the
/// notices' setting. PUT /api/standin turns the daily digest on and off, refusing what isn't
/// true or false.
#[tokio::test]
async fn the_standin_api_shows_the_digest_of_the_time_away_and_turns_the_daily_digest_on() {
    use proofkin::standin::away::{self, LastRead, Replies};
    use proofkin::standin::{StandIn, digest, log};

    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let path = "/api/standin/digest";
    let anonymous = call_ui(port, None, "GET", path, Value::Null).await;
    assert_eq!(anonymous.status, 401, "{}", anonymous.body);

    let none = standin_call(port, &token, "GET", path, Value::Null, 200).await;
    assert_eq!(none["period"], Value::Null, "{none}");
    assert_eq!(none["digest"], Value::Null);
    assert_eq!(none["last"], Value::Null);
    assert_eq!(none["daily"], false);
    assert_eq!(
        none["notices"],
        Value::Null,
        "no sign-off notices: the web UI only"
    );
    let shown = none["shown"].as_str().unwrap();
    assert!(shown.contains("no time away yet"), "{shown}");

    // Away for four hours, with the stand-in on.
    let now = standin_logged(&profile);
    let at = i64::try_from(now).unwrap();
    let start = at - 4 * 3600;
    let read = away::State {
        read: Some(LastRead {
            at: at - 60,
            replies: Replies::Scheduled {
                start,
                end: at + 2 * 86_400,
            },
        }),
        failing: None,
    };
    read.save(&away::path(&profile)).unwrap();
    let on = json!({ "enabled": true });
    standin_call(port, &token, "PUT", "/api/standin", on, 200).await;

    let away = standin_call(port, &token, "GET", path, Value::Null, 200).await;
    assert_eq!(away["period"], "away", "{away}");
    let digest = &away["digest"];
    assert_eq!(digest["from"], json!(start * 1000));
    let counts = json!({ "answered": 1, "taken": 1, "skipped": 1 });
    assert_eq!(digest["counts"], counts, "{digest}");
    assert_eq!(entry_ids(&digest["answered"]), ["a1a1a1a1"]);
    let answered = &digest["answered"][0];
    let adele = json!({ "id": "adele@contoso.com", "name": "Adele Vance" });
    assert_eq!(answered["asker"], adele);
    assert_eq!(answered["gist"], "When does the payments release ship?");
    assert_eq!(answered["topic"], "payments-release");
    assert_eq!(answered["sources"][0]["title"], "Payments release plan");
    assert_eq!(entry_ids(&digest["waiting"]), ["b2b2b2b2"]);
    assert_eq!(digest["failed"], json!([]));
    assert_eq!(digest["not_running"], json!([]));
    let cli = digest::View::of(&profile, Utc::now().timestamp(), None, &chrono::Local).unwrap();
    assert_eq!(
        cli.to_json()["digest"]["counts"],
        counts,
        "as `standin digest` gives it"
    );
    let shown = away["shown"].as_str().unwrap();
    assert!(shown.contains("you are away"), "{shown}");
    assert!(
        !shown.contains("lunch today?"),
        "a skipped question isn't listed: {shown}"
    );

    let since = "/api/standin/digest?since=4d";
    let recent = standin_call(port, &token, "GET", since, Value::Null, 200).await;
    assert_eq!(recent["period"], "since", "{recent}");
    let counts = json!({ "answered": 1, "taken": 3, "skipped": 1 });
    assert_eq!(recent["digest"]["counts"], counts);
    assert_eq!(
        entry_ids(&recent["digest"]["waiting"]),
        ["c3c3c3c3", "b2b2b2b2"],
        "a message marked done doesn't wait"
    );
    let soon = "/api/standin/digest?since=soon";
    let bad = standin_call(port, &token, "GET", soon, Value::Null, 400).await;
    assert_eq!(bad["field"], "since", "{bad}");
    assert_eq!(bad["error"], log::parse_since("soon").unwrap_err());

    // With sign-off notices by mail, it says where digests go.
    let config_path = profile.dir.join("profile.json");
    let mut config: Value =
        serde_json::from_str(&std::fs::read_to_string(&config_path).unwrap()).unwrap();
    config["workiq_notices"] = json!({ "to": "mail" });
    std::fs::write(&config_path, config.to_string()).unwrap();
    let mail = standin_call(port, &token, "GET", path, Value::Null, 200).await;
    let notices = json!({ "to": "mail", "address": "alice@contoso.com" });
    assert_eq!(mail["notices"], notices, "{mail}");

    // The daily digest: on, refused, off.
    let daily = json!({ "digest_daily": true });
    let state = standin_call(port, &token, "PUT", "/api/standin", daily, 200).await;
    assert_eq!(state["digest"]["daily"], true, "{state}");
    let shown = state["digest"]["shown"].as_str().unwrap();
    assert!(shown.starts_with("daily: "), "{shown}");
    assert!(shown.contains("by mail to alice@contoso.com"), "{shown}");
    assert!(StandIn::load(&profile.standin_path()).unwrap().digest_daily);
    let on = standin_call(port, &token, "GET", path, Value::Null, 200).await;
    assert_eq!(on["daily"], true);
    let wrong = json!({ "digest_daily": "yes" });
    let refused = standin_call(port, &token, "PUT", "/api/standin", wrong, 400).await;
    let why = json!({ "error": "digest_daily is true or false", "field": "digest_daily" });
    assert_eq!(refused, why);
    let off = json!({ "digest_daily": false });
    let state = standin_call(port, &token, "PUT", "/api/standin", off, 200).await;
    assert_eq!(state["digest"]["daily"], false, "{state}");
    assert!(!StandIn::load(&profile.standin_path()).unwrap().digest_daily);
    agent.shutdown().await;
}

/// The Stand-in card shows the queue: each taken message with who asked, when, where and
/// the question, and a Done button that says it is busy, takes the question out of the queue
/// and the count by the card's title, shows it marked done in the log, and moves focus to the
/// next question's Done (to the queue once it is empty). A Done the server refuses shows its
/// words and keeps the question. The count says how many questions wait, for screen readers
/// too, and goes when none do. The log shows the decisions newest first, filterable by kind
/// (answered, took a message, skipped), each with the reply, the sources and why; a source is
/// a link only to an http or https address, opening with no referrer. A long log shows 20 at a
/// time, and an empty one or kind says so.
#[tokio::test]
async fn the_standin_card_shows_the_queue_and_the_log_filters_it_and_done_updates_the_count() {
    let home = tempfile::tempdir().unwrap();
    let (profile, agent, port, token) =
        standin_ui(home.path(), Arc::new(StandinModel::default())).await;
    let now = standin_logged(&profile);

    standin_page("log", port, &token).await;

    let waiting: Vec<String> = proofkin::standin::log::queue(&profile, now + 60)
        .unwrap()
        .into_iter()
        .map(|entry| entry.id)
        .collect();
    assert!(waiting.is_empty(), "the page marked both done: {waiting:?}");
    agent.shutdown().await;
}

/// A page of agent "boss" and a worker sharing `folder` as "app" with `checks`, connected to
/// it (#1038).
async fn check_run_page(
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

/// The JSON lines of a streamed answer's body (its chunk sizes left out).
fn json_lines(body: &str) -> Vec<Value> {
    body.lines()
        .map(str::trim)
        .filter(|line| line.starts_with('{'))
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// Issue #1038: the page runs a folder's checks on its peer now. Streamed, as
/// `proofkin checks run` asks, their output comes as it is made, and the run is kept with
/// its signed evidence; what can't run is refused in words.
#[tokio::test]
async fn checks_run_on_demand_from_the_page_stream_their_output_and_keep_a_run() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let checks = [("hello".to_owned(), "echo checked the folder".to_owned())].into();
    let (page, _worker, _events) = check_run_page(home.path(), folder.path(), checks).await;
    let state = page.call("GET", "/api/state", None).await.json();
    let peer = state["peers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "worker")
        .cloned()
        .unwrap();
    assert_eq!(peer["check_runs"], true, "{peer}");

    let ask = json!({ "peer": "worker", "share": "app", "checks": ["hello"], "stream": true });
    let answer = page.call("POST", "/api/checks/run", Some(ask)).await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert!(answer.headers.contains("application/x-ndjson"));
    let lines = json_lines(&answer.body);
    assert_eq!(lines[0]["text"], "sent to worker", "{lines:?}");
    let streamed: String = lines.iter().filter_map(|l| l["output"].as_str()).collect();
    assert!(streamed.contains("checked the folder"), "{lines:?}");
    let done = lines.last().unwrap();
    assert_eq!((&done["done"], &done["ok"]), (&json!(true), &json!(true)));
    assert!(
        done["output"]
            .as_str()
            .unwrap()
            .contains("Ran in folder 'app'")
    );
    let run = done["run"].as_str().unwrap();
    let runs = runs_listed(page.port, &page.token, 1).await;
    assert_eq!(runs[0]["id"], run);
    let details = page.call("GET", &format!("/api/runs/{run}"), None).await;
    assert_eq!(details.status, 200, "{}", details.body);
    let details = details.json();
    assert_eq!(details["signatures"][0]["ok"], true, "{details}");
    assert!(
        details["report"]
            .as_str()
            .unwrap()
            .contains("hello passes on worker:app"),
        "{details}"
    );
    assert_eq!(details["e2e"], 0);

    // Not streamed: the task's card, which ends with its run.
    let ask = json!({ "peer": "worker", "share": "app", "checks": ["hello"] });
    let card = page.call("POST", "/api/checks/run", Some(ask)).await;
    assert_eq!(card.status, 200, "{}", card.body);
    let card = check_run_card(&page, &card.json()["id"]).await;
    assert_eq!(card["status"], "done", "{card}");
    assert!(card["run"].is_string(), "{card}");

    for (ask, error) in [
        (
            json!({ "peer": "worker", "share": "app", "checks": ["deploy"] }),
            "folder 'app' on worker has no check named 'deploy' (it has: hello)",
        ),
        (
            json!({ "peer": "worker", "share": "docs", "checks": ["hello"] }),
            "worker shares no folder named 'docs' with you",
        ),
        (
            json!({ "peer": "worker", "share": "app", "checks": [] }),
            "pick at least one check to run",
        ),
        (
            json!({ "peer": "nobody", "share": "app", "checks": ["hello"] }),
            "nobody is not connected",
        ),
    ] {
        let refused = page.call("POST", "/api/checks/run", Some(ask)).await;
        assert_eq!(refused.status, 400, "{}", refused.body);
        assert_eq!(refused.json()["error"], error);
    }
}

/// The card of task `id`, once it has finished.
async fn check_run_card(page: &ChatPage, id: &Value) -> Value {
    tokio::time::timeout(wait(), async {
        loop {
            let state = page.call("GET", "/api/state", None).await.json();
            if let Some(card) = state["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|card| &card["id"] == id && card["status"] != "running")
            {
                return card.clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the check run finished")
}

fn copy_folder(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let path = entry.unwrap().path();
        let target = to.join(path.file_name().unwrap());
        if path.is_dir() {
            copy_folder(&path, &target);
        } else {
            std::fs::copy(&path, &target).unwrap();
        }
    }
}

/// Issue #1038: an `e2e` check's Playwright report (a fixture's here) is kept with its run:
/// each test's result, failures first, with screenshots shown inline, a failure's trace and
/// video to download, and the accessibility violations axe found.
#[tokio::test]
async fn an_e2e_checks_results_screenshots_and_failures_are_kept_and_shown() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/e2e");
    copy_folder(&fixture, folder.path());
    // Stands in for Playwright: writes its report where the check asks, and fails.
    let command = if cfg!(windows) {
        r#"copy /y report.json "%PLAYWRIGHT_JSON_OUTPUT_FILE%" >nul & echo 1 failed & exit /b 1"#
    } else {
        r#"cp report.json "$PLAYWRIGHT_JSON_OUTPUT_FILE"; echo 1 failed; exit 1"#
    };
    let checks = [("e2e".to_owned(), command.to_owned())].into();
    let (page, _worker, _events) = check_run_page(home.path(), folder.path(), checks).await;

    let ask = json!({ "peer": "worker", "share": "app", "checks": ["e2e"] });
    let card = page.call("POST", "/api/checks/run", Some(ask)).await;
    assert_eq!(card.status, 200, "{}", card.body);
    let card = check_run_card(&page, &card.json()["id"]).await;
    assert_eq!(card["status"], "failed", "{card}");
    let run = card["run"].as_str().unwrap().to_owned();
    let details = page
        .call("GET", &format!("/api/runs/{run}"), None)
        .await
        .json();
    assert_eq!(details["e2e"], 1, "{details}");
    assert_eq!(
        details["signatures"][0]["ok"], true,
        "the files' hashes stay signed when their bytes are kept apart: {details}"
    );

    let shown = page
        .call("GET", &format!("/api/runs/{run}/e2e"), None)
        .await;
    assert_eq!(shown.status, 200, "{}", shown.body);
    let report = &shown.json()["reports"][0];
    assert_eq!(report["check"], "e2e");
    assert_eq!(
        report["tally"],
        "2 passed, 1 failed, 1 flaky, 1 skipped; 1 accessibility violation"
    );
    let tests = report["tests"].as_array().unwrap();
    let statuses: Vec<&str> = tests
        .iter()
        .map(|t| t["status"].as_str().unwrap())
        .collect();
    assert_eq!(
        statuses,
        ["failed", "flaky", "passed", "passed", "skipped"],
        "failures first"
    );
    let failed = &tests[0];
    assert_eq!(failed["title"], "sign in › rejects a wrong password");
    assert!(failed["error"].as_str().unwrap().contains("toBeVisible"));
    let shot = failed["screenshots"][0]["src"].as_str().unwrap();
    assert!(shot.starts_with("data:image/png;base64,"), "{shot}");
    assert_eq!(report["violations"][0]["id"], "color-contrast");

    let trace = failed["trace"]["sha256"].as_str().unwrap();
    let file = page
        .call("GET", &format!("/api/runs/{run}/e2e/{trace}"), None)
        .await;
    assert_eq!(file.status, 200);
    assert!(file.headers.contains("content-type: application/zip"));
    assert!(
        file.headers.contains("filename=\"trace.zip\""),
        "{}",
        file.headers
    );
    let video = failed["video"]["sha256"].as_str().unwrap();
    let file = page
        .call("GET", &format!("/api/runs/{run}/e2e/{video}"), None)
        .await;
    assert_eq!(file.status, 200);
    assert!(file.headers.contains("content-type: video/webm"));
    let none = "0".repeat(64);
    let missing = page
        .call("GET", &format!("/api/runs/{run}/e2e/{none}"), None)
        .await;
    assert_eq!(missing.status, 404);
    assert!(missing.json()["error"].is_string());
}

/// Issue #1039: a `perf` check's metrics (k6's summary, a fixture's here) and the model's
/// analysis are kept with its run and shown: each endpoint's latency, throughput and error
/// rate, the slowest named, the analysis's fixes; filing them needs a linked tracker, and
/// only the analysis's own fixes can be filed.
#[tokio::test]
async fn a_perf_runs_metrics_and_analysis_are_shown_and_its_fixes_filed_on_request() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("perf")
        .join("k6-summary.json");
    // Stands in for k6: writes its summary where the check asks.
    let command = if cfg!(windows) {
        format!(
            r#"copy /y "{}" "%PROOFKIN_PERF_DIR%\k6-summary.json" >nul"#,
            fixture.display()
        )
    } else {
        format!(
            r#"cp "{}" "$PROOFKIN_PERF_DIR/k6-summary.json""#,
            fixture.display()
        )
    };
    std::fs::create_dir_all(folder.path().join("perf")).unwrap();
    std::fs::write(
        folder.path().join("perf").join("analysis.md"),
        "# Performance analysis\n\nSlowest: GET /search (p95 420.5 ms)\n\n\
         ## F1: Cache the search index\nCause: every search rebuilds it.\n\
         Where: src/search.rs\nFix: build it once.\n",
    )
    .unwrap();
    let checks = [("perf".to_owned(), command)].into();
    let (page, _worker, _events) = check_run_page(home.path(), folder.path(), checks).await;

    let ask = json!({ "peer": "worker", "share": "app", "checks": ["perf", "perf:analysis"] });
    let card = page.call("POST", "/api/checks/run", Some(ask)).await;
    assert_eq!(card.status, 200, "{}", card.body);
    let card = check_run_card(&page, &card.json()["id"]).await;
    assert_eq!(card["status"], "done", "{card}");
    let run = card["run"].as_str().unwrap().to_owned();
    let details = page
        .call("GET", &format!("/api/runs/{run}"), None)
        .await
        .json();
    assert_eq!(details["perf"], 1, "{details}");
    assert_eq!(details["signatures"][0]["ok"], true, "{details}");

    let shown = page
        .call("GET", &format!("/api/runs/{run}/perf"), None)
        .await;
    assert_eq!(shown.status, 200, "{}", shown.body);
    let report = &shown.json()["reports"][0];
    assert_eq!(report["check"], "perf");
    assert_eq!(report["tool"], "k6");
    assert_eq!(report["passed"], true, "{report}");
    assert_eq!(report["slowest"], "GET /search");
    assert_eq!(report["total"]["p95_ms"], 338.2);
    assert_eq!(report["total"]["requests"], 3000);
    let names: Vec<&str> = report["endpoints"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["GET /items/{id}", "GET /search", "POST /orders"]);
    assert_eq!(report["endpoints"][1]["p99_ms"], 910.2);
    assert_eq!(report["endpoints"][1]["error_rate"], 0.01);
    assert_eq!(report["analysis"]["fixes"][0]["id"], "F1");
    assert_eq!(report["analysis"]["fixes"][0]["place"], "src/search.rs");

    for (ask, error) in [
        (
            json!({ "report": 0, "fixes": ["F1"] }),
            "this agent has no tracker: link one to file issues",
        ),
        (
            json!({ "report": 0, "fixes": ["F9"] }),
            "the analysis has no fix F9",
        ),
        (
            json!({ "report": 0, "fixes": [] }),
            "choose the fixes to file",
        ),
        (
            json!({ "report": 3, "fixes": ["F1"] }),
            "the run has no such performance report",
        ),
    ] {
        let refused = page
            .call("POST", &format!("/api/runs/{run}/perf/issues"), Some(ask))
            .await;
        assert_eq!(refused.status, 400, "{}", refused.body);
        assert_eq!(refused.json()["error"], error);
    }
}

// ---------- remote access through a private Dev Tunnel (#1090) ----------

/// The boss of [`TrackerFixture`] with a fake devtunnel CLI (tests/fixtures/fake_devtunnel.cjs)
/// and a loopback stand-in for the Dev Tunnels relay, which the agent's check goes through.
struct TunnelFixture {
    agent: TrackerFixture,
    dir: std::path::PathBuf,
    devtunnel: std::path::PathBuf,
    relay: u16,
    upstream: Arc<std::sync::atomic::AtomicU16>,
    wedged: Arc<Mutex<Option<String>>>,
}

/// The agent of a [`TunnelFixture`], started.
struct TunnelUi {
    child: tokio::process::Child,
    port: u16,
    token: String,
    printed: Arc<Mutex<String>>,
}

impl TunnelFixture {
    async fn new() -> Self {
        let agent = TrackerFixture::new();
        let home = agent.home.path().to_path_buf();
        let dir = home.join("devtunnel-state");
        std::fs::create_dir_all(&dir).unwrap();
        let script = home.join("fake-devtunnel.cjs");
        std::fs::write(&script, include_str!("fixtures/fake_devtunnel.cjs")).unwrap();
        let devtunnel = home.join(if cfg!(windows) {
            "devtunnel.cmd"
        } else {
            "devtunnel"
        });
        let script = script.display();
        let launcher = if cfg!(windows) {
            format!("@node \"{script}\" %*\r\n")
        } else {
            format!("#!/bin/sh\nexec node '{script}' \"$@\"\n")
        };
        std::fs::write(&devtunnel, launcher).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&devtunnel, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let upstream = Arc::new(std::sync::atomic::AtomicU16::new(0));
        let wedged = Arc::new(Mutex::new(None));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let relay = listener.local_addr().unwrap().port();
        tokio::spawn(tunnel_relay(
            listener,
            dir.clone(),
            upstream.clone(),
            wedged.clone(),
        ));
        Self {
            agent,
            dir,
            devtunnel,
            relay,
            upstream,
            wedged,
        }
    }

    /// The agent with its web UI at `ui_port`, or at a port of its choosing.
    async fn start(&self, ui_port: Option<u16>) -> TunnelUi {
        let relay = format!("http://127.0.0.1:{}", self.relay);
        let port_arg = ui_port.map(|port| port.to_string());
        let args: Vec<&str> = match &port_arg {
            Some(port) => vec!["--ui-port", port],
            None => Vec::new(),
        };
        if let Some(port) = ui_port {
            self.upstream.store(port, Ordering::SeqCst);
        }
        let (child, port, token, printed) = self
            .agent
            .start_ui_args(
                &args,
                &[
                    ("PROOFKIN_DEVTUNNEL", self.devtunnel.to_str().unwrap()),
                    ("FAKE_DEVTUNNEL_DIR", self.dir.to_str().unwrap()),
                    ("PROOFKIN_TEST_TUNNEL_RELAY", &relay),
                ],
            )
            .await;
        self.upstream.store(port, Ordering::SeqCst);
        TunnelUi {
            child,
            port,
            token,
            printed,
        }
    }

    /// Runs `proofkin ARGS --profile boss`: whether it succeeded, and what it printed.
    async fn cli(&self, args: &[&str]) -> (bool, String, String) {
        let args = [args, &["--profile", "boss"]].concat();
        let out = tokio::time::timeout(wait(), self.agent.command(&args).output())
            .await
            .expect("the command finished")
            .unwrap();
        (
            out.status.success(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        )
    }

    /// The devtunnel commands run so far, each as its arguments.
    fn calls(&self) -> Vec<Vec<String>> {
        std::fs::read_to_string(self.dir.join("calls.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// The tunnels the fake CLI has, made and not deleted, with their ports' options.
    fn tunnels(&self) -> Value {
        std::fs::read_to_string(self.dir.join("tunnels.json"))
            .map(|text| serde_json::from_str::<Value>(&text).unwrap()["tunnels"].clone())
            .unwrap_or_else(|_| json!({}))
    }

    /// The tunnel IDs of the host processes started so far.
    fn hosted(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("hosts.log"))
            .unwrap_or_default()
            .lines()
            .map(|line| line.split(' ').next().unwrap().to_owned())
            .collect()
    }

    /// Ends the fake host processes left running, as when the agent is killed.
    async fn end_hosts(&self) {
        let stop = self.dir.join("stop-all");
        std::fs::write(&stop, "").unwrap();
        tokio::time::sleep(Duration::from_millis(800)).await;
        std::fs::remove_file(&stop).unwrap();
    }
}

impl Drop for TunnelFixture {
    fn drop(&mut self) {
        let _ = std::fs::write(self.dir.join("stop-all"), "");
    }
}

impl TunnelUi {
    async fn call(&self, method: &str, path: &str) -> Response {
        let host = format!("127.0.0.1:{}", self.port);
        request(self.port, method, path, &host, Some(&self.token), None).await
    }

    /// `METHOD PATH` of the web UI's API, which must succeed: what it answered.
    async fn tunnel(&self, method: &str, path: &str) -> Value {
        let res = self.call(method, path).await;
        assert_eq!(res.status, 200, "{method} {path}: {}", res.body);
        res.json()
    }

    /// The remote access status once `done` holds for it.
    async fn status_until(&self, what: &str, done: impl Fn(&Value) -> bool) -> Value {
        let deadline = tokio::time::Instant::now() + wait();
        loop {
            let status = self.tunnel("GET", "/api/tunnel").await;
            if done(&status) {
                return status;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "waiting for {what}: {status:#}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// The texts of the feed's items.
    async fn feed(&self) -> Vec<String> {
        self.tunnel("GET", "/api/state").await["feed"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["text"].as_str().unwrap_or_default().to_owned())
            .collect()
    }

    /// The host fake tunnel `n` forwards this web UI's port at.
    fn host_of(&self, n: u32) -> String {
        format!("fake-{n}-{}.test.devtunnels.ms", self.port)
    }
}

/// The check's parts, by name, and whether each passed.
fn check_parts(status: &Value) -> Vec<(String, bool)> {
    status["check"]["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|part| {
            (
                part["name"].as_str().unwrap().to_owned(),
                part["ok"] == json!(true),
            )
        })
        .collect()
}

/// A loopback stand-in for the Dev Tunnels relay. It lets a request through only with the
/// connect token of a tunnel the fake CLI still has, at that tunnel's host (otherwise it sends
/// it to a sign-in, as the relay does), and passes it on to the web UI as `devtunnel host`
/// does: Host unchanged, with the X-Forwarded headers. At the `wedged` host a live stream gets
/// no answer, as when the relay wedged the port (#1080).
async fn tunnel_relay(
    listener: tokio::net::TcpListener,
    dir: std::path::PathBuf,
    upstream: Arc<std::sync::atomic::AtomicU16>,
    wedged: Arc<Mutex<Option<String>>>,
) {
    while let Ok((client, _)) = listener.accept().await {
        let (dir, upstream, wedged) = (dir.clone(), upstream.clone(), wedged.clone());
        tokio::spawn(async move {
            let _ = relay_one(client, &dir, &upstream, &wedged).await;
        });
    }
}

async fn relay_one(
    mut client: TcpStream,
    dir: &std::path::Path,
    upstream: &std::sync::atomic::AtomicU16,
    wedged: &Mutex<Option<String>>,
) -> std::io::Result<()> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if client.read(&mut byte).await? == 0 {
            return Ok(());
        }
        head.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    let mut lines = head.split("\r\n").filter(|line| !line.is_empty());
    let first = lines.next().unwrap_or_default().to_owned();
    let path = first.split(' ').nth(1).unwrap_or_default().to_owned();
    let (mut host, mut auth, mut kept) = (String::new(), String::new(), Vec::new());
    for line in lines {
        let (name, value) = line.split_once(':').unwrap_or((line, ""));
        match name.trim().to_ascii_lowercase().as_str() {
            "x-tunnel-authorization" => auth = value.trim().to_owned(),
            "x-tunnel-skip-antiphishing-page" => {}
            name => {
                if name == "host" {
                    host = value.trim().to_owned();
                }
                kept.push(line.to_owned());
            }
        }
    }
    let tunnels: Value = std::fs::read_to_string(dir.join("tunnels.json"))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let allowed = auth
        .strip_prefix("tunnel fake-connect-token-")
        .is_some_and(|id| {
            let name = id.split('.').next().unwrap_or_default();
            tunnels["tunnels"].get(id).is_some() && host.starts_with(&format!("{name}-"))
        });
    if !allowed {
        client
            .write_all(
                b"HTTP/1.1 302 Found\r\nLocation: https://login.microsoftonline.com/\r\n\
                  Content-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await?;
        return Ok(());
    }
    let held = wedged.lock().unwrap().as_deref() == Some(host.as_str());
    if held && path.starts_with("/api/events") {
        tokio::time::sleep(Duration::from_secs(60)).await;
        return Ok(());
    }
    let port = loop {
        match upstream.load(Ordering::SeqCst) {
            0 => tokio::time::sleep(Duration::from_millis(50)).await,
            port => break port,
        }
    };
    let mut server = TcpStream::connect(("127.0.0.1", port)).await?;
    let mut out = format!("{first}\r\n");
    for line in kept {
        out += &format!("{line}\r\n");
    }
    out += &format!(
        "X-Forwarded-Host: {host}\r\nX-Forwarded-Proto: https\r\nX-Forwarded-For: 203.0.113.9\r\n\r\n"
    );
    server.write_all(out.as_bytes()).await?;
    tokio::io::copy_bidirectional(&mut client, &mut server).await?;
    Ok(())
}

/// Set up first says what the profile still needs (a GitHub app) and makes nothing; then it
/// makes a private tunnel (created without --allow-anonymous) whose one port forwards the web
/// UI's port over HTTP with Host and Origin unchanged, and allows its host with a GitHub
/// sign-in, without hosting it yet. A second Set up is refused, and a devtunnel CLI that isn't
/// signed in stops Start with the command that signs in (#1090).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tunnel_setup_makes_a_private_tunnel_whose_port_keeps_host_and_origin_and_adds_its_host() {
    let fixture = TunnelFixture::new().await;
    let mut ui = fixture.start(None).await;
    let status = ui.tunnel("GET", "/api/tunnel").await;
    assert_eq!(status["ready"], "ready", "{status:#}");
    assert_eq!(status["login"], "alice");
    assert_eq!(status["tunnel"], Value::Null);
    let missing = status["missing"].to_string();
    assert!(
        missing.contains("proofkin ui github-app <CLIENT-ID> --profile boss"),
        "{missing}"
    );
    let refused = ui.call("POST", "/api/tunnel/setup").await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    let error = refused.json()["error"].as_str().unwrap().to_owned();
    assert!(
        error.starts_with("Set up needs first: A GitHub app"),
        "{error}"
    );
    assert!(error.contains("proofkin ui github-app"), "{error}");
    assert!(fixture.calls().iter().all(|call| call[0] != "create"));

    let (ok, _, error) = fixture
        .cli(&["ui", "github-app", "Ov23liFakeClient1234"])
        .await;
    assert!(ok, "{error}");
    assert_eq!(ui.tunnel("GET", "/api/tunnel").await["missing"], json!([]));
    let set_up = ui.tunnel("POST", "/api/tunnel/setup").await;
    let host = ui.host_of(1);
    assert_eq!(
        set_up["tunnel"],
        json!({
            "id": "fake-1.test",
            "host": host,
            "url": format!("https://{host}/"),
            "port": ui.port,
            "on": false,
            "host_allowed": true,
        })
    );
    assert_eq!(set_up["hosted"], false);
    // Private: made without --allow-anonymous; its one port forwards the web UI's port.
    let port = ui.port.to_string();
    let tunnels = fixture.tunnels();
    assert_eq!(tunnels["fake-1.test"]["create"], json!([]));
    assert_eq!(
        tunnels["fake-1.test"]["ports"],
        json!([{
            "port": ui.port,
            "options": ["-p", port, "--protocol", "http", "--host-header", "unchanged",
                "--origin-header", "unchanged"],
        }])
    );
    assert!(
        fixture
            .calls()
            .iter()
            .flatten()
            .all(|arg| !arg.contains("anonymous") && arg != "-a"),
        "{:?}",
        fixture.calls()
    );
    assert!(fixture.hosted().is_empty(), "Set up doesn't host it");
    // Its host is allowed with a GitHub sign-in: the link alone doesn't open the web UI there.
    let state = ui.tunnel("GET", "/api/state").await;
    assert_eq!(state["me"]["ui_hosts"], json!([host]));
    assert_eq!(state["me"]["ui_hosts_link_only"], json!([]));
    let there = request(ui.port, "GET", "/api/state", &host, Some(&ui.token), None).await;
    assert_eq!(there.status, 401, "{}", there.body);
    assert_eq!(there.json()["github"], true);
    let saved = fixture
        .agent
        .profile
        .reload()
        .unwrap()
        .config
        .ui_tunnel
        .unwrap();
    assert_eq!(
        (saved.id.as_str(), saved.host.as_str(), saved.port, saved.on),
        ("fake-1.test", host.as_str(), ui.port, false)
    );
    assert!(
        ui.feed()
            .await
            .iter()
            .any(|text| text.contains("Remote access: set up the private Dev Tunnel fake-1.test")),
    );

    let again = ui.call("POST", "/api/tunnel/setup").await;
    assert_eq!(again.status, 409, "{}", again.body);
    assert_eq!(fixture.tunnels().as_object().unwrap().len(), 1);

    std::fs::write(fixture.dir.join("signed-out"), "").unwrap();
    let status = ui.tunnel("GET", "/api/tunnel").await;
    assert_eq!(status["ready"], "signed-out");
    assert_eq!(status["sign_in"], "devtunnel user login -g");
    let refused = ui.call("POST", "/api/tunnel/start").await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    let error = refused.json()["error"].as_str().unwrap().to_owned();
    assert!(error.contains("devtunnel user login -g"), "{error}");
    assert!(fixture.hosted().is_empty());
    ui.child.kill().await.unwrap();
}

/// Start hosts the tunnel as a child process and checks it end to end through the relay with
/// a connect token: the page loads, the API asks for a sign-in, MCP is refused, and a live
/// stream opens and carries an event. The host process's output goes to the profile's log; a
/// host process that crashes starts again; the token is never saved or printed, and the
/// check's session ends with it. A tunnel left on is hosted and checked again when the agent
/// starts; Stop ends hosting (#1090).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_started_tunnel_is_hosted_checked_end_to_end_and_restarted_after_a_crash() {
    let fixture = TunnelFixture::new().await;
    let (ok, _, error) = fixture
        .cli(&["ui", "github-app", "Ov23liFakeClient1234"])
        .await;
    assert!(ok, "{error}");
    let ui_port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut ui = fixture.start(Some(ui_port)).await;
    let host = ui.host_of(1);
    ui.tunnel("POST", "/api/tunnel/setup").await;
    let started = ui.tunnel("POST", "/api/tunnel/start").await;
    assert_eq!(started["tunnel"]["on"], true);
    assert_eq!(started["hosted"], true);
    assert_eq!(started["hosting"]["running"], true, "{started:#}");
    assert_eq!(fixture.hosted(), ["fake-1.test"]);
    assert_eq!(
        check_parts(&started),
        [
            ("page".to_owned(), true),
            ("sign-in".to_owned(), true),
            ("mcp".to_owned(), true),
            ("stream".to_owned(), true),
        ],
        "{started:#}"
    );
    assert_eq!(started["check"]["ok"], true);
    assert_eq!(started["check"]["wedged"], false);
    assert!(started["check"]["at_ms"].as_u64().unwrap() > 0);
    let token_call: Vec<String> = ["token", "fake-1.test", "--scopes", "connect"]
        .map(String::from)
        .to_vec();
    assert!(fixture.calls().contains(&token_call));
    assert!(
        ui.feed()
            .await
            .iter()
            .any(|text| text.contains(&format!("https://{host}/ passed its check"))),
    );
    // The host process's output is in the profile's log.
    let log = fixture.agent.profile.dir.join("devtunnel-host.log");
    let logged = std::fs::read_to_string(&log).unwrap();
    assert!(
        logged.contains("Ready to accept connections for tunnel: fake-1.test"),
        "{logged}"
    );
    assert_eq!(started["log"], log.display().to_string());

    // It crashes: it starts again, after a wait, and says so.
    std::fs::write(fixture.dir.join("crash-fake-1.test"), "").unwrap();
    let stopped = ui
        .status_until("the crash", |s| s["hosting"]["restarts"] == 1)
        .await;
    assert_eq!(stopped["hosted"], true);
    let restarted = ui
        .status_until("the restart", |s| s["hosting"]["running"] == true)
        .await;
    assert_eq!(restarted["hosting"]["restarts"], 1);
    let deadline = tokio::time::Instant::now() + wait();
    while fixture.hosted().len() < 2 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(fixture.hosted(), ["fake-1.test", "fake-1.test"]);
    assert!(
        ui.feed()
            .await
            .iter()
            .any(|text| text.contains("the Dev Tunnel fake-1.test stopped on its own")),
    );
    let logged = std::fs::read_to_string(&log).unwrap();
    assert!(
        logged.contains("Error: the relay closed the connection"),
        "{logged}"
    );
    assert_eq!(
        logged.matches("--- devtunnel host fake-1.test").count(),
        2,
        "{logged}"
    );
    let checked = ui.tunnel("POST", "/api/tunnel/check").await;
    assert_eq!(checked["check"]["ok"], true, "{checked:#}");

    // The connect token is kept nowhere: no file, no output. The check's sessions are gone.
    let mut files = vec![fixture.agent.home.path().to_path_buf()];
    while let Some(path) = files.pop() {
        if path.is_dir() {
            files.extend(std::fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
        } else if let Ok(bytes) = std::fs::read(&path) {
            let text = String::from_utf8_lossy(&bytes);
            assert!(
                !text.contains("fake-connect-token-fake-1.test"),
                "{} has the token",
                path.display()
            );
        }
    }
    assert!(!ui.printed.lock().unwrap().contains("fake-connect-token"));
    let sessions = std::fs::read_to_string(fixture.agent.profile.dir.join("ui-sessions.json"))
        .unwrap_or_default();
    assert!(!sessions.contains(&host), "{sessions}");

    // Killed with the tunnel on, the agent hosts it again when it starts, and checks it.
    ui.child.kill().await.unwrap();
    fixture.end_hosts().await;
    let mut ui = fixture.start(Some(ui_port)).await;
    let resumed = ui
        .status_until("the tunnel hosted again", |s| s["check"]["ok"] == true)
        .await;
    assert_eq!(resumed["hosted"], true);
    assert_eq!(fixture.hosted().len(), 3);
    assert!(
        ui.feed()
            .await
            .iter()
            .any(|text| text.contains(&format!("hosting the Dev Tunnel at https://{host}/ again"))),
    );

    let stopped = ui.tunnel("POST", "/api/tunnel/stop").await;
    assert_eq!(stopped["hosted"], false);
    assert_eq!(stopped["tunnel"]["on"], false);
    let saved = fixture.agent.profile.reload().unwrap().config.ui_tunnel;
    assert!(!saved.unwrap().on);
    ui.child.kill().await.unwrap();
}

/// When the relay wedged the tunnel's port, the check passes the page, the sign-in and MCP but
/// not the live stream, and says so: Replace is offered. `proofkin ui tunnel replace` asks for
/// --yes, naming what it deletes. Replace makes a new private tunnel, moves the web UI to its
/// host (the old one is refused), deletes the old tunnel, and hosts and checks the new one
/// (#1080, #1090).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tunnel_whose_live_stream_is_wedged_is_replaced_by_a_new_one_and_deleted() {
    let fixture = TunnelFixture::new().await;
    let (ok, _, error) = fixture
        .cli(&["ui", "github-app", "Ov23liFakeClient1234"])
        .await;
    assert!(ok, "{error}");
    let mut ui = fixture.start(None).await;
    let (old, new) = (ui.host_of(1), ui.host_of(2));
    ui.tunnel("POST", "/api/tunnel/setup").await;
    let started = ui.tunnel("POST", "/api/tunnel/start").await;
    assert_eq!(started["check"]["ok"], true, "{started:#}");

    *fixture.wedged.lock().unwrap() = Some(old.clone());
    let wedged = ui.tunnel("POST", "/api/tunnel/check").await;
    assert_eq!(
        check_parts(&wedged),
        [
            ("page".to_owned(), true),
            ("sign-in".to_owned(), true),
            ("mcp".to_owned(), true),
            ("stream".to_owned(), false),
        ],
        "{wedged:#}"
    );
    assert_eq!(wedged["check"]["ok"], false);
    assert_eq!(wedged["check"]["wedged"], true);
    let detail = wedged["check"]["parts"][3]["detail"].as_str().unwrap();
    assert!(
        detail.contains("wedged the tunnel's port (#1080)"),
        "{detail}"
    );
    assert!(
        ui.feed()
            .await
            .iter()
            .any(|text| text.contains("the relay wedged its port (#1080)")),
    );

    let (ok, _, error) = fixture.cli(&["ui", "tunnel", "replace"]).await;
    assert!(!ok);
    assert!(
        error.contains(&format!(
            "this deletes the Dev Tunnel fake-1.test, and the web UI stops answering at {old}"
        )),
        "{error}"
    );
    assert!(error.contains("--yes"), "{error}");
    assert!(fixture.tunnels().get("fake-1.test").is_some());

    let replaced = ui.tunnel("POST", "/api/tunnel/replace").await;
    assert_eq!(replaced["replaced"]["old_id"], "fake-1.test");
    assert_eq!(replaced["replaced"]["old_host"], old);
    assert_eq!(replaced["replaced"]["url"], format!("https://{new}/"));
    assert_eq!(replaced["replaced"]["warnings"], json!([]));
    assert_eq!(replaced["tunnel"]["id"], "fake-2.test");
    assert_eq!(replaced["tunnel"]["host"], new);
    assert_eq!(replaced["tunnel"]["on"], true);
    assert_eq!(replaced["hosted"], true);
    assert_eq!(replaced["check"]["ok"], true, "{replaced:#}");
    assert_eq!(replaced["check"]["id"], "fake-2.test");
    // The old tunnel is deleted; the new one is private, with the same port options.
    let delete_call: Vec<String> = ["delete", "fake-1.test", "-f"].map(String::from).to_vec();
    assert!(fixture.calls().contains(&delete_call));
    let tunnels = fixture.tunnels();
    assert_eq!(
        tunnels.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["fake-2.test"]
    );
    assert_eq!(tunnels["fake-2.test"]["create"], json!([]));
    assert_eq!(
        tunnels["fake-2.test"]["ports"][0]["options"],
        json!([
            "-p",
            ui.port.to_string(),
            "--protocol",
            "http",
            "--host-header",
            "unchanged",
            "--origin-header",
            "unchanged"
        ])
    );
    assert_eq!(fixture.hosted(), ["fake-1.test", "fake-2.test"]);
    // The web UI answers at the new host alone.
    let state = ui.tunnel("GET", "/api/state").await;
    assert_eq!(state["me"]["ui_hosts"], json!([new]));
    let gone = request(ui.port, "GET", "/", &old, None, None).await;
    assert_eq!(gone.status, 403);
    let page = request(ui.port, "GET", "/", &new, None, None).await;
    assert_eq!(page.status, 200);
    assert!(
        ui.feed()
            .await
            .iter()
            .any(|text| text.contains("replaced the Dev Tunnel fake-1.test with fake-2.test")),
    );
    ui.child.kill().await.unwrap();
}

/// `proofkin ui tunnel` does what the card does through the running agent: status, setup,
/// start (with its check), check, stop, and remove, which asks for --yes and then stops the
/// tunnel, removes its host and deletes it. Without a running agent it says how to start one
/// (#1090).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn proofkin_ui_tunnel_sets_up_starts_checks_and_removes_the_tunnel_from_the_command_line() {
    let fixture = TunnelFixture::new().await;
    let (ok, _, error) = fixture.cli(&["ui", "tunnel", "status"]).await;
    assert!(!ok);
    assert!(
        error.contains("has no running agent with a web UI on this computer"),
        "{error}"
    );
    let (ok, _, error) = fixture
        .cli(&["ui", "github-app", "Ov23liFakeClient1234"])
        .await;
    assert!(ok, "{error}");
    let mut ui = fixture.start(None).await;
    let host = ui.host_of(1);

    let (ok, out, error) = fixture.cli(&["ui", "tunnel", "status"]).await;
    assert!(ok, "{error}");
    assert!(
        out.contains("devtunnel CLI: ready, signed in as alice"),
        "{out}"
    );
    assert!(out.contains("No Dev Tunnel set up"), "{out}");
    let (ok, out, error) = fixture.cli(&["ui", "tunnel", "setup"]).await;
    assert!(ok, "{error}");
    assert!(
        out.contains(&format!("Dev Tunnel fake-1.test at https://{host}/")),
        "{out}"
    );
    assert!(out.contains("Not hosted"), "{out}");
    let (ok, out, error) = fixture.cli(&["ui", "tunnel", "start"]).await;
    assert!(ok, "{error}");
    assert!(out.contains("Hosted: running since"), "{out}");
    assert!(out.contains(": passed"), "{out}");
    assert!(out.contains("A live stream carries an event"), "{out}");
    let (ok, out, error) = fixture.cli(&["ui", "tunnel", "check"]).await;
    assert!(ok, "{error}");
    assert!(out.contains(": passed"), "{out}");
    let (ok, out, error) = fixture.cli(&["ui", "tunnel", "stop"]).await;
    assert!(ok, "{error}");
    assert!(out.contains("Not hosted"), "{out}");

    let (ok, _, error) = fixture.cli(&["ui", "tunnel", "remove"]).await;
    assert!(!ok);
    assert!(
        error.contains(&format!(
            "this deletes the Dev Tunnel fake-1.test, and the web UI stops answering at {host}"
        )),
        "{error}"
    );
    assert!(fixture.tunnels().get("fake-1.test").is_some());
    let (ok, out, error) = fixture.cli(&["ui", "tunnel", "remove", "--yes"]).await;
    assert!(ok, "{error}");
    assert!(
        out.contains("Removed the Dev Tunnel and its host."),
        "{out}"
    );
    assert!(out.contains("No Dev Tunnel set up"), "{out}");
    assert_eq!(fixture.tunnels(), json!({}));
    let delete_call: Vec<String> = ["delete", "fake-1.test", "-f"].map(String::from).to_vec();
    assert!(fixture.calls().contains(&delete_call));
    let profile = fixture.agent.profile.reload().unwrap();
    assert!(profile.config.ui_tunnel.is_none());
    assert!(profile.config.ui_hosts.is_empty());
    let gone = request(ui.port, "GET", "/", &host, None, None).await;
    assert_eq!(gone.status, 403);
    ui.child.kill().await.unwrap();
}

/// Every remote access action answers only this computer: through an allowed host, even with
/// the agent's link, each is refused (and says where to use it) before any devtunnel command
/// runs, as is one a proxy forwarded to 127.0.0.1; without a sign-in nothing opens at all
/// (#1090).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_remote_access_action_is_refused_through_an_allowed_host() {
    let fixture = TunnelFixture::new().await;
    let link_only = "relay.example.test";
    let (ok, _, error) = fixture
        .cli(&["ui", "hosts", "add", link_only, "--no-github-sign-in"])
        .await;
    assert!(ok, "{error}");
    let mut ui = fixture.start(None).await;
    let local = format!("127.0.0.1:{}", ui.port);
    for (method, path) in [
        ("GET", "/api/tunnel"),
        ("POST", "/api/tunnel/setup"),
        ("POST", "/api/tunnel/start"),
        ("POST", "/api/tunnel/stop"),
        ("POST", "/api/tunnel/check"),
        ("POST", "/api/tunnel/replace"),
        ("DELETE", "/api/tunnel"),
    ] {
        let through = request(ui.port, method, path, link_only, Some(&ui.token), None).await;
        assert_eq!(through.status, 403, "{method} {path}: {}", through.body);
        let said = through.json();
        assert_eq!(said["remote"], true);
        assert!(
            said["error"]
                .as_str()
                .unwrap()
                .contains("only on this computer"),
            "{said}"
        );
        let anonymous = request(ui.port, method, path, link_only, None, None).await;
        assert_eq!(anonymous.status, 401, "{method} {path}");
        let proxied = request_with(
            ui.port,
            method,
            path,
            &local,
            Some(&ui.token),
            None,
            &[("X-Forwarded-For", "203.0.113.9")],
        )
        .await;
        assert_eq!(proxied.status, 403, "{method} {path}");
    }
    assert!(fixture.calls().is_empty(), "{:?}", fixture.calls());
    let saved = fixture.agent.profile.reload().unwrap().config.ui_tunnel;
    assert!(saved.is_none());
    // At 127.0.0.1 with the link it answers.
    assert_eq!(ui.tunnel("GET", "/api/tunnel").await["ready"], "ready");
    ui.child.kill().await.unwrap();
}

/// The Remote access card on the Settings page shows each state: not installed and not signed
/// in (with the commands that fix it), ready (Set up, or what it needs first), running and
/// healthy with its last check, and wedged with Replace offered; Replace and Remove ask first,
/// naming the tunnel and host they delete; through a tunnel host it offers nothing
/// (tests/tunnel.test.cjs, run in node).
#[test]
fn the_remote_access_card_shows_each_state_and_offers_replace_for_a_wedged_tunnel() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/tunnel.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the remote access card tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A model that drafts a repository's skill when asked for one (`(draft N)` in the Nth), keeping
/// each draft's prompt and whether it ran read-only in an empty folder; it echoes other tasks.
#[derive(Default)]
struct RepoReader {
    drafts: Mutex<Vec<(String, bool)>>,
}

impl RepoReader {
    fn drafts(&self) -> Vec<(String, bool)> {
        self.drafts.lock().unwrap().clone()
    }
}

#[async_trait]
impl Executor for RepoReader {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> anyhow::Result<Ran> {
        if !task.prompt.contains("## How to write the skill") {
            return Ok(Ran::new(format!("echo: {}", task.prompt), None));
        }
        let empty = std::fs::read_dir(&ctx.workspace)?.next().is_none();
        let n = {
            let mut drafts = self.drafts.lock().unwrap();
            drafts.push((task.prompt.clone(), ctx.access == Access::ReadOnly && empty));
            drafts.len()
        };
        Ok(Ran::new(
            format!(
                "Here it is.\n\n````markdown\n## Building and testing\nRun `make test` (draft {n}).\n````\n"
            ),
            None,
        ))
    }
}

/// What `owner`'s agent answers `boss`'s task in its folder app, whose step follows `skills`.
async fn app_task_output(boss: &Agent, owner: &Agent, skills: &[&str]) -> String {
    let mut task = LlmTask::new(Provider::Copilot, "Tell me about it").in_share("app");
    task.skills = skills.iter().map(|s| (*s).to_owned()).collect();
    let done = boss.delegate_verified(owner.id(), task).await.unwrap();
    assert!(done.ok && done.verified, "{done:?}");
    done.output
}

/// Learn this repository: the profile's model drafts a skill for a linked repository from its
/// docs and build files only (not its code), read-only in an empty folder. The draft is kept
/// for its owner to review and never used: the folder's tasks get no skill until the owner
/// saves one. The skill saved, as its owner edited it, goes with the folder's tasks, named by
/// its hash in their signed output, unless a task's step follows skills of its own (`skill=`).
/// Draft again starts from the saved skill, which stays in use until its owner saves again; a
/// draft can be discarded; the skill can also be committed as AGENTS.md on a new branch; an
/// empty skill is refused in the server's words; and Stop using takes it off the tasks.
#[tokio::test]
async fn a_drafted_repository_skill_is_used_only_once_its_owner_saves_it() {
    use proofkin::github::{Repo, RepoStore};
    use proofkin::repo_skill::FolderSkill;

    let home = tempfile::tempdir().unwrap();
    let repo = git_repo();
    std::fs::write(
        repo.path().join("README.md"),
        "# App\nRun `make test` before you push.\n",
    )
    .unwrap();
    std::fs::write(repo.path().join("Makefile"), "test:\n\tcargo test\n").unwrap();
    std::fs::create_dir(repo.path().join("src")).unwrap();
    std::fs::write(repo.path().join("src/main.rs"), "// SOURCE-CODE\n").unwrap();
    git(repo.path(), &["add", "-A"]);
    git(
        repo.path(),
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "-m",
            "app",
        ],
    );
    let dir = home.path().join("owner");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("profile.json"),
        r#"{"copilot": {"source": "token", "host": "github.com"}}"#,
    )
    .unwrap();
    let profile = Profile::open_in(home.path(), "owner").unwrap();
    let ((), shares) = profile
        .update_shares(|shares| shares.add("app", repo.path(), Access::ReadOnly).map(|_| ()))
        .unwrap();
    RepoStore {
        repos: vec![Repo {
            name: "app".into(),
            slug: "acme/app".into(),
            host: "github.com".into(),
            path: shares.get("app").unwrap().path.clone(),
            branch: "main".into(),
        }],
    }
    .save(&profile.repos_path())
    .unwrap();

    let reader = Arc::new(RepoReader::default());
    let executor: Arc<dyn Executor> = reader.clone();
    let boss_key = SecretKey::generate();
    let mut config = AgentConfig::new("owner", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.trust.allow(signoff_peer_with(
        "boss",
        boss_key.public(),
        Access::ReadOnly,
    ));
    config.shares = shares;
    config.executor = Some(executor.clone());
    let (owner, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile: profile.clone(),
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
        providers: Vec::new(),
        accounts: Vec::new(),
        workers: None,
    };
    let server = ui::start(
        owner.clone(),
        events,
        info,
        Some(executor),
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();
    let page = ChatPage {
        agent: owner.clone(),
        port,
        host: format!("127.0.0.1:{port}"),
        token: token.into(),
    };
    let mut config = AgentConfig::new("boss", boss_key);
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config
        .trust
        .allow(signoff_peer_with("owner", owner.id(), Access::ReadOnly));
    let (boss, _boss_events) = Agent::bind(config).await.unwrap();
    boss.connect(owner.addr()).await.unwrap();
    tokio::time::timeout(wait(), async {
        while boss.peers().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the boss sees the owner's agent");
    let skill_of = |answer: &Value| answer["saved"]["text"].as_str().map(str::to_owned);

    // Nothing drafted or saved yet; a folder that isn't a linked repository has no skill.
    let shown = page.call("GET", "/api/repos/app/skill", None).await;
    assert_eq!(shown.status, 200, "{}", shown.body);
    assert_eq!(
        shown.json(),
        json!({ "name": "app", "saved": null, "draft": null })
    );
    let unknown = page.call("GET", "/api/repos/nope/skill", None).await;
    assert_eq!(unknown.status, 404, "{}", unknown.body);
    assert!(unknown.json()["error"].is_string(), "{}", unknown.body);

    // The model reads the README and the Makefile, not the code, read-only in an empty folder.
    let drafted = page
        .call("POST", "/api/repos/app/skill/draft", Some(json!({})))
        .await;
    assert_eq!(drafted.status, 200, "{}", drafted.body);
    let drafted = drafted.json();
    assert_eq!(drafted["draft"]["files"], json!(["README.md", "Makefile"]));
    assert_eq!(
        drafted["draft"]["text"],
        "## Building and testing\nRun `make test` (draft 1)."
    );
    assert_eq!(drafted["saved"], Value::Null);
    let drafts = reader.drafts();
    assert_eq!(drafts.len(), 1);
    let (prompt, read_only) = &drafts[0];
    assert!(*read_only, "the draft ran read-only in an empty folder");
    assert!(
        prompt.contains("### README.md\n")
            && prompt.contains("Run `make test` before you push.")
            && prompt.contains("### Makefile\n")
            && prompt.contains("### The folder layout"),
        "{prompt}"
    );
    assert!(!prompt.contains("SOURCE-CODE"), "{prompt}");
    assert!(!prompt.contains("### src/main.rs"), "{prompt}");

    // An unsaved draft is never used: the folder's tasks get no skill.
    let output = app_task_output(&boss, &owner, &[]).await;
    assert!(output.starts_with("echo: Tell me about it"), "{output}");
    assert!(!output.contains("make test"), "{output}");
    assert!(!output.contains("**Skill**"), "{output}");
    let kept = page.call("GET", "/api/repos/app/skill", None).await.json();
    assert_eq!(kept["draft"]["text"], drafted["draft"]["text"]);
    assert_eq!(kept["saved"], Value::Null);
    assert!(
        profile
            .shares()
            .unwrap()
            .get("app")
            .unwrap()
            .skill
            .is_none(),
        "a draft isn't kept with the share"
    );

    // Saved as its owner edited it: it goes with the folder's tasks, unless their step follows
    // skills of its own.
    let text = "## Building and testing\nRun `make check` before you finish.";
    let saved = page
        .call(
            "PUT",
            "/api/repos/app/skill",
            Some(json!({ "text": format!("\n{text}\n\n") })),
        )
        .await;
    assert_eq!(saved.status, 200, "{}", saved.body);
    let saved = saved.json();
    assert_eq!(skill_of(&saved).as_deref(), Some(text));
    assert_eq!(saved["draft"], Value::Null);
    assert_eq!(saved["branch"], Value::Null);
    assert_eq!(
        profile
            .shares()
            .unwrap()
            .get("app")
            .unwrap()
            .skill
            .as_ref()
            .map(|s| s.text.as_str()),
        Some(text)
    );
    let summary = FolderSkill::new(text).unwrap().summary_line("app");
    let output = app_task_output(&boss, &owner, &[]).await;
    assert!(
        output.contains(&format!(
            "echo: Follow these instructions:\n\n\
             ### Skill: the repository's conventions (folder app)\n{text}\n\n---\nTell me about it"
        )),
        "{output}"
    );
    assert!(output.contains(summary.trim_end()), "{output}");
    let own = app_task_output(&boss, &owner, &["code-review"]).await;
    assert!(own.starts_with("echo: Tell me about it"), "{own}");
    assert!(
        !own.contains("make check") && !own.contains("**Skill**"),
        "{own}"
    );

    // Draft again starts from the saved skill, which stays in use until its owner saves again.
    let again = page
        .call("POST", "/api/repos/app/skill/draft", Some(json!({})))
        .await;
    assert_eq!(again.status, 200, "{}", again.body);
    let again = again.json();
    assert_eq!(again["draft"]["refresh"], true);
    assert_eq!(
        again["draft"]["text"],
        "## Building and testing\nRun `make test` (draft 2)."
    );
    assert_eq!(skill_of(&again).as_deref(), Some(text));
    let drafts = reader.drafts();
    let (prompt, read_only) = &drafts[1];
    assert!(*read_only);
    assert!(
        prompt.contains("### The skill its owner saved before") && prompt.contains(text),
        "{prompt}"
    );
    let output = app_task_output(&boss, &owner, &[]).await;
    assert!(output.contains(text), "{output}");
    assert!(!output.contains("(draft 2)"), "{output}");
    let discarded = page
        .call("DELETE", "/api/repos/app/skill/draft", None)
        .await;
    assert_eq!(discarded.status, 200, "{}", discarded.body);
    let discarded = discarded.json();
    assert_eq!(discarded["draft"], Value::Null);
    assert_eq!(skill_of(&discarded).as_deref(), Some(text));

    // Also committed as AGENTS.md, on a new branch for a pull request.
    let committed = page
        .call(
            "PUT",
            "/api/repos/app/skill",
            Some(json!({ "text": text, "agents_md": true })),
        )
        .await;
    assert_eq!(committed.status, 200, "{}", committed.body);
    let committed = committed.json();
    let branch = committed["branch"].as_str().unwrap().to_owned();
    assert!(branch.starts_with("p2p/owner/agents-md-"), "{branch}");
    assert_eq!(committed["saved"]["agents_md"], branch.as_str());
    assert_eq!(committed["unchanged"], false);
    let shown = std::process::Command::new("git")
        .arg("-C")
        .arg(repo.path())
        .args(["show", &format!("{branch}:AGENTS.md")])
        .output()
        .unwrap();
    assert!(shown.status.success(), "{shown:?}");
    assert_eq!(
        String::from_utf8_lossy(&shown.stdout).replace("\r\n", "\n"),
        format!("{text}\n")
    );

    // An empty skill is refused in the server's words, and keeps the one saved.
    let empty = page
        .call(
            "PUT",
            "/api/repos/app/skill",
            Some(json!({ "text": "  \n" })),
        )
        .await;
    assert_eq!(empty.status, 400, "{}", empty.body);
    assert_eq!(
        empty.json()["error"],
        "the skill is empty: write it, or stop using it"
    );
    let output = app_task_output(&boss, &owner, &[]).await;
    assert!(output.contains(text), "{output}");

    // Stop using: the folder's tasks get no skill again.
    let stopped = page.call("DELETE", "/api/repos/app/skill", None).await;
    assert_eq!(stopped.status, 200, "{}", stopped.body);
    assert_eq!(stopped.json()["saved"], Value::Null);
    let output = app_task_output(&boss, &owner, &[]).await;
    assert!(output.starts_with("echo: Tell me about it"), "{output}");
    assert!(!output.contains("**Skill**"), "{output}");
    boss.shutdown().await;
    owner.shutdown().await;
}

/// Issue #1152: a shared folder's Checks… dialog proposes the checks its files suggest, each
/// saying where it came from, less what its checks already run. Try checks runs the checks
/// as the owner kept or edited them once, here, in a clean checkout of the folder's commit,
/// and answers each one's result and time, saving nothing: a failing one shows as failed.
/// Save checks saves just the checks the owner kept, and the page shows them.
#[tokio::test]
async fn the_checks_dialog_proposes_tries_and_saves_only_the_checks_the_owner_keeps() {
    let home = tempfile::tempdir().unwrap();
    let repo = git_repo();
    std::fs::write(repo.path().join("go.mod"), "module example.com/shop\n").unwrap();
    let (agent, port, token) = ui_of(home.path(), "detector").await;
    let profile = Profile::open_in(home.path(), "detector").unwrap();
    let only_vet: std::collections::BTreeMap<String, String> =
        [("vet".to_owned(), "go vet ./...".to_owned())].into();
    let (_, shares) = profile
        .update_shares(|shares| {
            shares.add_with("shop", repo.path(), Access::Full, only_vet.clone(), false)?;
            Ok(())
        })
        .unwrap();
    agent.set_shares(shares);
    let page = ChatPage {
        agent,
        port,
        host: format!("127.0.0.1:{port}"),
        token,
    };
    let saved = || {
        profile
            .shares()
            .unwrap()
            .get("shop")
            .unwrap()
            .checks
            .clone()
    };

    let proposed = page
        .call("GET", "/api/shares/shop/checks/proposed", None)
        .await;
    assert_eq!(proposed.status, 200, "{}", proposed.body);
    let proposed = proposed.json();
    assert_eq!(proposed["checks"], json!({ "vet": "go vet ./..." }));
    // `vet` runs go vet already: only go test is proposed.
    assert_eq!(
        proposed["proposals"],
        json!([{ "name": "test", "command": "go test ./...", "source": "go.mod (go test)" }])
    );
    assert_eq!(proposed["workers"][0]["here"], true, "{proposed}");

    let ask = json!({ "checks": { "build": "git --version", "test": "exit 3" } });
    let tried = page
        .call("POST", "/api/shares/shop/checks/try", Some(ask))
        .await;
    assert_eq!(tried.status, 200, "{}", tried.body);
    let tried = tried.json();
    assert_eq!(tried["here"], true, "{tried}");
    let on = tried["on"].as_str().unwrap();
    assert!(
        on.contains(" at ") && on.ends_with(", in a clean checkout"),
        "{on}"
    );
    let result = |name: &str| {
        let results = tried["results"].as_array().unwrap();
        let found = results.iter().find(|r| r["name"] == name).unwrap();
        (
            found["passed"].as_bool().unwrap(),
            found["outcome"].as_str().unwrap().to_owned(),
        )
    };
    let (passed, outcome) = result("build");
    assert!(passed && outcome.starts_with("exit 0 in "), "{tried}");
    let (passed, outcome) = result("test");
    assert!(!passed && outcome.starts_with("exit 3 in "), "{tried}");
    assert_eq!(saved(), only_vet, "trying checks adds none");
    let none = page
        .call(
            "POST",
            "/api/shares/shop/checks/try",
            Some(json!({ "checks": {} })),
        )
        .await;
    assert_eq!(none.status, 400, "{}", none.body);
    assert_eq!(none.json()["error"], "pick at least one check to try");

    // The owner keeps vet and build, and drops test, which failed.
    let both = json!({ "build": "git --version", "vet": "go vet ./..." });
    let keep = page
        .call(
            "PUT",
            "/api/shares/shop/checks",
            Some(json!({ "checks": both })),
        )
        .await;
    assert_eq!(keep.status, 200, "{}", keep.body);
    assert_eq!(keep.json(), json!({ "name": "shop", "checks": both }));
    assert_eq!(serde_json::to_value(saved()).unwrap(), both);
    let state = page.call("GET", "/api/state", None).await.json();
    let shown = state["me"]["shares"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "shop")
        .map(|s| s["checks"].clone());
    assert_eq!(shown, Some(both.clone()), "{state}");

    let bad = page
        .call(
            "PUT",
            "/api/shares/shop/checks",
            Some(json!({ "checks": { "no good": "true" } })),
        )
        .await;
    assert_eq!(bad.status, 400, "{}", bad.body);
    assert!(
        bad.json()["error"]
            .as_str()
            .unwrap()
            .contains("invalid check name")
    );
    assert_eq!(serde_json::to_value(saved()).unwrap(), both);
    let unknown = page
        .call(
            "PUT",
            "/api/shares/nope/checks",
            Some(json!({ "checks": {} })),
        )
        .await;
    assert_eq!(unknown.status, 404, "{}", unknown.body);
    page.agent.shutdown().await;
}

/// Issue #1152: Try checks on a connected worker runs, once, the checks of those names its
/// folder of that name has, with the worker's own commands, and reports each one's result
/// and time: a check failing there shows as failed, and the names it hasn't are skipped. Its
/// signed run is kept, so the time of the check that passed seeds the check history (#1109);
/// none is added to the folder's checks.
#[tokio::test]
async fn try_checks_on_a_worker_reports_a_failing_check_and_seeds_the_check_history() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let checks = [
        ("lint".to_owned(), "echo linted".to_owned()),
        ("test".to_owned(), "exit 3".to_owned()),
    ]
    .into();
    let (page, _worker, _events) = check_run_page(home.path(), folder.path(), checks).await;
    let mine = git_repo();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (_, shares) = profile
        .update_shares(|shares| {
            shares.add("app", mine.path(), Access::Full)?;
            Ok(())
        })
        .unwrap();
    page.agent.set_shares(shares);

    let proposed = page
        .call("GET", "/api/shares/app/checks/proposed", None)
        .await;
    assert_eq!(proposed.status, 200, "{}", proposed.body);
    let workers = proposed.json()["workers"].clone();
    assert_eq!(workers[0]["here"], true, "{workers}");
    assert_eq!(workers[1]["name"], "worker", "{workers}");
    assert_eq!(workers[1]["here"], false, "{workers}");
    assert_eq!(workers[1]["checks"], json!(["lint", "test"]), "{workers}");

    let ask = json!({
        "worker": "worker",
        "checks": { "lint": "npm run lint", "test": "npm test", "typecheck": "tsc --noEmit" },
    });
    let tried = page
        .call("POST", "/api/shares/app/checks/try", Some(ask))
        .await;
    assert_eq!(tried.status, 200, "{}", tried.body);
    let tried = tried.json();
    assert_eq!(tried["here"], false, "{tried}");
    assert_eq!(tried["skipped"], json!(["typecheck"]), "{tried}");
    let results = tried["results"].as_array().unwrap();
    let lint = results.iter().find(|r| r["name"] == "lint").unwrap();
    assert_eq!(lint["command"], "echo linted", "the worker's own: {tried}");
    assert_eq!(lint["passed"], true, "{tried}");
    assert!(lint["outcome"].as_str().unwrap().starts_with("exit 0 in "));
    let test = results.iter().find(|r| r["name"] == "test").unwrap();
    assert_eq!(test["passed"], false, "{tried}");
    assert!(test["outcome"].as_str().unwrap().starts_with("exit 3 in "));

    let run = tried["run"].as_str().unwrap();
    let details = page.call("GET", &format!("/api/runs/{run}"), None).await;
    assert_eq!(details.status, 200, "{}", details.body);
    let details = details.json();
    assert_eq!(details["signatures"][0]["ok"], true, "{details}");
    let history = proofkin::check_history::CheckHistory::load(
        &profile.runs_dir(),
        proofkin::runs::unix_now(),
    );
    assert!(history.check_typical("worker", "app", "lint").is_some());
    assert_eq!(history.check_typical("worker", "app", "test"), None);
    assert!(
        profile
            .shares()
            .unwrap()
            .get("app")
            .unwrap()
            .checks
            .is_empty()
    );
    page.agent.shutdown().await;
}

/// Issue #1152: `proofkin share add` says which checks a folder's files propose (here the
/// run: steps of its CI workflow), and `share checks --detect` prints each with where it
/// came from; with no terminal to ask on it adds none. With --try, the kept checks run once
/// on the folder's default branch first: the one failing there is reported and left out, not
/// added silently, and the one that passed is added. `share checks --try` tries the folder's
/// checks again and changes nothing.
#[test]
fn share_checks_detect_try_reports_a_check_failing_on_the_default_branch_and_leaves_it_out() {
    let home = tempfile::tempdir().unwrap();
    let repo = git_repo();
    let workflows = repo.path().join(".github").join("workflows");
    std::fs::create_dir_all(&workflows).unwrap();
    std::fs::write(
        workflows.join("ci.yml"),
        "name: CI\non: [push]\njobs:\n  test:\n    runs-on: ubuntu-latest\n    steps:\n      \
         - uses: actions/checkout@v4\n      - name: Version\n        run: git --version\n      \
         - name: Unit tests\n        run: git ls-files --error-unmatch tests/missing.txt\n",
    )
    .unwrap();
    git(repo.path(), &["add", "-A"]);
    git(
        repo.path(),
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "ci",
        ],
    );
    let proofkin = |args: &[&str]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
            .args(args)
            .args(["--profile", "alice"])
            .env("PROOFKIN_HOME", home.path())
            .env("PROOFKIN_SECRET_STORE", "file")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let said = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace("\r\n", "\n");
        (out.status.success(), said(&out.stdout) + &said(&out.stderr))
    };
    let checks = || {
        Profile::open_in(&home.path().join("profiles"), "alice")
            .unwrap()
            .shares()
            .unwrap()
            .get("shop")
            .map(|s| s.checks.clone())
            .unwrap_or_default()
    };

    let path = repo.path().to_str().unwrap();
    let (ok, said) = proofkin(&["share", "add", "shop", path, "--access", "full"]);
    assert!(ok, "{said}");
    assert!(
        said.contains(
            "its files propose the checks ci-version, ci-unit-tests: see them and pick which to \
             keep with proofkin share checks shop --detect --try --profile alice"
        ),
        "{said}"
    );
    assert!(
        checks().is_empty(),
        "none is added before the owner keeps it"
    );

    let (ok, said) = proofkin(&["share", "checks", "shop", "--detect"]);
    assert!(ok, "{said}");
    for text in [
        "  ci-version: git --version\n      from .github/workflows/ci.yml, job \"test\", step \
         \"Version\"",
        "  ci-unit-tests: git ls-files --error-unmatch tests/missing.txt\n      from \
         .github/workflows/ci.yml, job \"test\", step \"Unit tests\"",
        "No checks were added: there is no terminal to ask on; add --yes to keep them all",
    ] {
        assert!(said.contains(text), "missing {text:?} in {said}");
    }
    assert!(checks().is_empty());

    let (ok, said) = proofkin(&["share", "checks", "shop", "--detect", "--try", "--yes"]);
    assert!(ok, "{said}");
    for text in [
        ", in a clean checkout:\n",
        "  passed ci-version: exit 0 in ",
        "  FAILED ci-unit-tests: exit 1 in ",
        "left out, as it failed on the default branch: ci-unit-tests",
        "'shop' adds the checks ci-version; its checks: ci-version",
    ] {
        assert!(said.contains(text), "missing {text:?} in {said}");
    }
    let only_version: std::collections::BTreeMap<String, String> =
        [("ci-version".to_owned(), "git --version".to_owned())].into();
    assert_eq!(checks(), only_version);

    let (ok, said) = proofkin(&["share", "checks", "shop", "--try"]);
    assert!(
        ok && said.contains("  passed ci-version: exit 0 in "),
        "{said}"
    );
    assert_eq!(checks(), only_version);
}

/// Issue #1153: a shared folder whose linked repository has no CI workflow says so, and Add CI
/// offers the workflow that runs the folder's checks with its stack's toolchain, saying what
/// the owner confirms before anything is pushed; once the repository has a workflow, nothing
/// is offered. The owner may let the boss merge the folder's pull requests there on this
/// agent's checks: off by default, kept when left out, and cleared when the folder stops
/// taking pull request steps.
#[tokio::test]
async fn a_linked_repository_without_ci_is_offered_add_ci_and_merging_on_this_agents_checks() {
    use proofkin::github::{Repo, RepoStore};

    async fn shown(page: &ChatPage) -> Value {
        let state = page.call("GET", "/api/state", None).await.json();
        let app = state["me"]["shares"]
            .as_array()
            .and_then(|shares| shares.iter().find(|s| s["name"] == "app"))
            .cloned();
        app.unwrap_or_else(|| panic!("no folder app in {state}"))
    }
    async fn pull_requests(page: &ChatPage, body: Value) -> Value {
        let set = page
            .call("PUT", "/api/shares/app/pull-requests", Some(body))
            .await;
        assert_eq!(set.status, 200, "{}", set.body);
        set.json()
    }

    let home = tempfile::tempdir().unwrap();
    let repo = git_repo();
    std::fs::write(repo.path().join("package.json"), "{\"name\": \"app\"}\n").unwrap();
    let (agent, port, token) = ui_of(home.path(), "owner").await;
    let profile = Profile::open_in(home.path(), "owner").unwrap();
    let checks: std::collections::BTreeMap<String, String> =
        [("test".to_owned(), "npm test".to_owned())].into();
    let (_, shares) = profile
        .update_shares(|shares| {
            shares.add_with("app", repo.path(), Access::Full, checks.clone(), true)?;
            Ok(())
        })
        .unwrap();
    RepoStore {
        repos: vec![Repo {
            name: "app".into(),
            slug: "acme/app".into(),
            host: "github.com".into(),
            path: shares.get("app").unwrap().path.clone(),
            branch: "main".into(),
        }],
    }
    .save(&profile.repos_path())
    .unwrap();
    agent.set_shares(shares);
    let page = ChatPage {
        agent,
        port,
        host: format!("127.0.0.1:{port}"),
        token,
    };

    // No workflow: the folder says so, and Add CI offers one that runs its checks.
    assert_eq!(shown(&page).await["no_ci"], true);
    let offered = page.call("GET", "/api/repos/app/add-ci", None).await;
    assert_eq!(offered.status, 200, "{}", offered.body);
    let offered = offered.json();
    let offer = &offered["offer"];
    assert_eq!(offer["path"], ".github/workflows/proofkin-checks.yml");
    assert_eq!(offer["runs_on"], "ubuntu-latest");
    assert_eq!(offer["toolchains"], json!(["Node.js"]));
    assert_eq!(offer["checks"], json!({ "test": "npm test" }));
    let workflow = offer["workflow"].as_str().unwrap();
    for text in [
        "    branches: [\"main\", \"proofkin/queue/**\"]\n  pull_request:\n",
        "      - uses: actions/setup-node@v4\n",
        "node-version: lts/*\n",
        "        run: |\n          npm test\n",
    ] {
        assert!(workflow.contains(text), "missing {text:?} in {workflow}");
    }
    let summary = offered["summary"].as_str().unwrap();
    assert!(
        summary.starts_with("'app' has no CI workflow. Add CI opens a pull request that adds")
            && summary.contains("runs the checks test on pull requests"),
        "{summary}"
    );
    // Asking writes nothing.
    assert!(!repo.path().join(".github").exists());

    // Merging on this agent's checks is off by default ...
    let on = pull_requests(&page, json!({ "on": true })).await;
    assert_eq!(on["merge_without_ci"], false, "{on}");
    // ... until the owner opts in, which stays when left out ...
    let opt_in = json!({ "on": true, "merge_without_ci": true });
    let opted = pull_requests(&page, opt_in).await;
    assert_eq!(opted["merge_without_ci"], true, "{opted}");
    let kept = pull_requests(&page, json!({ "on": true, "approval": true })).await;
    assert_eq!(kept["merge_without_ci"], true, "{kept}");
    assert_eq!(shown(&page).await["merge_without_ci"], true);
    // ... and goes with the folder's pull request steps.
    let off = pull_requests(&page, json!({ "on": false })).await;
    assert_eq!(off["merge_without_ci"], false, "{off}");
    assert!(shown(&page).await.get("merge_without_ci").is_none());
    let saved = profile.shares().unwrap();
    assert!(!saved.get("app").unwrap().merge_without_ci);

    // With a workflow, nothing is offered.
    let workflows = repo.path().join(".github").join("workflows");
    std::fs::create_dir_all(&workflows).unwrap();
    std::fs::write(workflows.join("ci.yml"), "on: push\n").unwrap();
    assert_eq!(shown(&page).await["no_ci"], false);
    let none = page.call("GET", "/api/repos/app/add-ci", None).await;
    assert_eq!(none.status, 200, "{}", none.body);
    assert_eq!(none.json(), json!({ "offer": null, "summary": null }));
    // A folder that isn't a linked repository is refused in the server's words.
    let unknown = page.call("GET", "/api/repos/nope/add-ci", None).await;
    assert_eq!(unknown.status, 400, "{}", unknown.body);
    assert!(
        unknown.json()["error"]
            .as_str()
            .unwrap()
            .contains("no linked repository 'nope'"),
        "{}",
        unknown.body
    );
    page.agent.shutdown().await;
}
