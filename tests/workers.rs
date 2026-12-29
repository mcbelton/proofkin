//! Digital workers from their owner's web UI, end to end: a worker created there
//! runs as a real proofkin agent that the owner's agent starts, connects to its
//! owner, and is stopped, started and deleted from there; and deleting a running
//! worker, with a stand-in for its program. Then how the owner's agent keeps its
//! workers supervised: a worker stops once that agent is killed, one found running
//! outside it is ended there and started here unless it connects, and one that stops
//! on its own starts again after growing waits. Its own test binary because its tests
//! set this process's environment (profiles home, secrets in files) once, which the
//! workers they start inherit.

mod common;
#[path = "common/factory.rs"]
mod factory_fixture;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use common::wait;
use proofkin::mcp::McpServer;
use proofkin::plan::{Plan, SquadStore, StepState, run_plan};
use proofkin::service::Retry;
use proofkin::trust::{DEFAULT_TASKS_PER_HOUR, TrustedPeer};
use proofkin::ui::{self, UiInfo};
use proofkin::workers::{self, Launch, Process, Supervisor, Waits, WorkerSpec};
use proofkin::{
    Access, Agent, AgentConfig, EndpointAddr, EndpointId, Event, Executor, ExecutorConfig, LlmTask,
    Network, Profile, Provider, Ran, SdkExecutor, SecretKey, TaskContext, Ticket,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc::UnboundedReceiver;

const EXE: &str = env!("CARGO_BIN_EXE_proofkin");

struct Ui {
    port: u16,
    token: String,
}

impl Ui {
    async fn call(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        let body = if body.is_null() {
            String::new()
        } else {
            body.to_string()
        };
        let req = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            self.port,
            self.token,
            body.len()
        );
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).await.unwrap();
        stream.write_all(req.as_bytes()).await.unwrap();
        let mut raw = String::new();
        stream.read_to_string(&mut raw).await.unwrap();
        let (head, body) = raw.split_once("\r\n\r\n").expect("HTTP response");
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        (status, serde_json::from_str(body).unwrap_or(Value::Null))
    }

    /// Worker `name` as `GET /api/workers` shows it, once `done` holds for it.
    async fn until(&self, name: &str, what: &str, done: impl Fn(&Value) -> bool) -> Value {
        let mut last = Value::Null;
        tokio::time::timeout(wait(), async {
            loop {
                let (_, list) = self.call("GET", "/api/workers", Value::Null).await;
                if let Some(w) = list["workers"]
                    .as_array()
                    .and_then(|ws| ws.iter().find(|w| w["name"] == name))
                {
                    if done(w) {
                        return w.clone();
                    }
                    last = w.clone();
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{name} never got {what}: {last}"))
    }
}

fn is_online(w: &Value) -> bool {
    w["online"] == true && w["process"]["state"] == "running"
}

/// The profiles home of this binary's tests: the environment is set once, before any
/// of them reads it.
fn shared_home() -> &'static Path {
    static HOME: OnceLock<tempfile::TempDir> = OnceLock::new();
    HOME.get_or_init(|| {
        let home = tempfile::tempdir().unwrap();
        // SAFETY: every test here calls this first, so nothing reads the environment
        // while it is set.
        unsafe {
            std::env::set_var("PROOFKIN_HOME", home.path());
            std::env::set_var("PROOFKIN_SECRET_STORE", "file");
            // Set where Proofkin's service runs these tests: an agent they start by hand
            // would take itself for a service, and not read its input.
            std::env::remove_var(proofkin::service::SERVICE_ENV);
        }
        home
    })
    .path()
}

async fn codex_worker_page(owner_name: &str) -> (Ui, Agent, Arc<Supervisor>, tempfile::TempDir) {
    let home = shared_home();
    let mut owner = Profile::open(owner_name).unwrap();
    owner.config.codex = Some(proofkin::profile::CodexAuth::Login);
    owner.save().unwrap();
    let fake = tempfile::tempdir().unwrap();
    let script = fake.path().join("index.mjs");
    let cli = fake
        .path()
        .join("node_modules")
        .join("@openai")
        .join("codex")
        .join("bin");
    std::fs::create_dir_all(&cli).unwrap();
    std::fs::write(
        cli.join("codex.js"),
        "console.log('Logged in for the test');",
    )
    .unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("fake_bridge.mjs");
    std::fs::copy(fixture, &script).unwrap();

    let mut config = AgentConfig::new(&owner.name, owner.identity().unwrap());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let (agent, events) = Agent::bind(config).await.unwrap();
    let supervisor = Supervisor::new(
        owner.clone(),
        agent.clone(),
        Launch {
            exe: EXE.into(),
            network: Network::Local,
            ip: Some([127, 0, 0, 1].into()),
            bridge: Some(script),
        },
    );
    let page = ui::start(
        agent.clone(),
        events,
        UiInfo {
            profile: owner,
            network: Network::Local,
            serving: false,
            access: Access::ReadOnly,
            workspace: home.into(),
            providers: Vec::new(),
            accounts: Vec::new(),
            workers: Some(supervisor.clone()),
        },
        None,
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let (listen, session) = page.url.split_once("/#t=").unwrap();
    let port = listen.rsplit_once(':').unwrap().1;
    let ui = Ui {
        port: port.parse().unwrap(),
        token: session.to_owned(),
    };
    (ui, agent, supervisor, fake)
}

#[tokio::test]
async fn a_worker_paused_from_the_workers_card_waits_at_your_request_until_resumed() {
    let (ui, agent, supervisor, _bridge) = codex_worker_page("pause-owner").await;
    let (status, created) = ui
        .call(
            "POST",
            "/api/workers",
            json!({
                "name": "pause-helper", "providers": ["codex"], "start_with_owner": true,
            }),
        )
        .await;
    assert_eq!(status, 200, "{created}");
    assert_eq!(created["started"], true, "{created}");
    ui.until("pause-helper", "online", is_online).await;
    let peer = agent.peers()[0].id;

    let send = |prompt| LlmTask::new(Provider::Codex, prompt);
    let (status, changed) = ui
        .call(
            "POST",
            "/api/workers/pause-helper/control",
            json!({ "state": "paused" }),
        )
        .await;
    assert_eq!(status, 200, "{changed}");
    ui.until("pause-helper", "paused", |w| {
        is_online(w) && w["paused"] == true
    })
    .await;
    let plan = Plan::parse("build @pause-helper using codex Build it").unwrap();
    let squads = SquadStore::default();
    let (updates, mut seen) = tokio::sync::mpsc::unbounded_channel();
    let run = run_plan(&agent, &squads, &plan, |_, state| {
        if let StepState::WaitingForPeer { progress } = state {
            let _ = updates.send(progress.text.clone());
        }
    });
    let waiting = tokio::time::timeout(wait(), async {
        tokio::select! {
            text = seen.recv() => text.unwrap(),
            states = run => panic!("the step did not wait: {states:?}"),
        }
    })
    .await
    .unwrap();
    assert_eq!(
        waiting,
        "waiting for pause-helper to resume: paused at your request"
    );
    let refused = tokio::time::timeout(
        wait(),
        agent
            .rejoin_task(peer, agent.new_task_id(), send("don't run this"), None)
            .finish(|_| {}),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(refused.refused && !refused.ok);
    assert_eq!(refused.output, "pause-helper is paused by its owner");

    let (status, changed) = ui
        .call(
            "POST",
            "/api/workers/pause-helper/control",
            json!({ "state": "online" }),
        )
        .await;
    assert_eq!(status, 200, "{changed}");
    ui.until("pause-helper", "resumed", |w| {
        is_online(w) && w["paused"] == false
    })
    .await;
    tokio::time::timeout(wait(), async {
        while !agent
            .peers()
            .iter()
            .any(|p| p.id == peer && p.load.is_some_and(|load| !load.paused))
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let answer = tokio::time::timeout(wait(), agent.delegate(peer, send("accept this")))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        answer.lines().collect::<Vec<_>>(),
        [
            "codex|read-only|true|accept this",
            "",
            "---",
            "**Model** `codex-default-model` (codex)",
        ]
    );
    supervisor.stop_all().await;
    agent.shutdown().await;
}

#[tokio::test]
async fn a_digital_worker_goes_offline_after_its_step_and_online_starts_it_again() {
    let (ui, agent, supervisor, _bridge) = codex_worker_page("control-owner").await;
    let name = "control-helper";
    let (status, created) = ui
        .call(
            "POST",
            "/api/workers",
            json!({
                "name": name, "providers": ["codex"], "start_with_owner": true,
            }),
        )
        .await;
    assert_eq!(status, 200, "{created}");
    ui.until(name, "online", is_online).await;
    let worker = Profile::open(name).unwrap();
    let peer = agent.peers()[0].id;
    assert!(
        agent.peers()[0].can_control,
        "the worker lets its owner control it"
    );
    let task = agent
        .send_task(
            peer,
            LlmTask::new(Provider::Codex, "hold for worker release"),
            None,
        )
        .unwrap();
    tokio::time::timeout(wait(), async {
        while !worker.data_folder().join("worker-ready").is_file() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    let path = format!("/api/workers/{name}/control");
    let (status, report) = ui.call("POST", &path, json!({"state": "offline"})).await;
    assert_eq!(status, 200, "{report}");
    assert_eq!(report, json!({"state": "waiting", "steps_left": 1}));
    assert!(worker.is_running());
    assert!(worker.reload().unwrap().config.paused);
    std::fs::write(worker.data_folder().join("worker-release"), "done").unwrap();
    let result = tokio::time::timeout(wait(), task.finish(|_| {}))
        .await
        .unwrap()
        .unwrap();
    assert!(result.ok, "{}", result.output);
    ui.until(name, "stopped and disconnected", |w| {
        w["process"]["state"] == "stopped" && w["online"] == false && !worker.is_running()
    })
    .await;
    assert!(supervisor.start_all().is_empty(), "Offline is intentional");

    let (status, report) = ui.call("POST", &path, json!({"state": "online"})).await;
    assert_eq!(status, 200, "{report}");
    assert_eq!(report, json!({"state": "applied"}));
    ui.until(name, "started again", is_online).await;
    assert_eq!(agent.peers()[0].id, peer);
    let result = tokio::time::timeout(
        wait(),
        agent.delegate(peer, LlmTask::new(Provider::Codex, "back online")),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(result.contains("back online"), "{result}");
    supervisor.stop_all().await;
    agent.shutdown().await;
}

#[tokio::test]
async fn a_plan_restarts_its_own_digital_worker_after_offline() {
    let (ui, agent, supervisor, _bridge) = codex_worker_page("plan-owner").await;
    let (status, created) = ui
        .call(
            "POST",
            "/api/workers",
            json!({
                "name": "plan-helper", "providers": ["codex"], "start_with_owner": true,
            }),
        )
        .await;
    assert_eq!(status, 200, "{created}");
    ui.until("plan-helper", "online", is_online).await;
    let worker = Profile::open("plan-helper").unwrap();
    let peer = agent.peers()[0].id;
    let plan = Plan::parse(concat!(
        "night offline @plan-helper\n",
        "back after night online @plan-helper\n",
        "build after back @plan-helper using codex Run after restarting",
    ))
    .unwrap();
    let states = tokio::time::timeout(
        wait(),
        run_plan(&agent, &SquadStore::default(), &plan, |id, state| {
            if id == "night" && state.finished() {
                assert!(worker.reload().unwrap().config.standby);
            }
        }),
    )
    .await
    .unwrap();
    for (id, output) in [
        ("night", "plan-helper went offline"),
        ("back", "plan-helper is online again"),
        ("build", "Run after restarting"),
    ] {
        let state = serde_json::to_value(&states[id]).unwrap();
        assert!(
            state["output"].as_str().is_some_and(|s| s.contains(output)),
            "{state}"
        );
    }
    assert_eq!(agent.peers()[0].id, peer);
    assert!(!worker.reload().unwrap().config.standby);
    supervisor.stop_all().await;
    agent.shutdown().await;
}

#[tokio::test]
async fn owners_create_start_stop_and_delete_digital_workers_from_the_web_ui() {
    let home = shared_home();
    let boss = Profile::open("boss").unwrap();
    boss.save().unwrap();
    let app = tempfile::tempdir().unwrap();
    boss.update_shares(|s| {
        let checks = [("test".to_owned(), "echo ok".to_owned())].into();
        s.add_with("app", app.path(), Access::WorkspaceWrite, checks, false)?;
        Ok(())
    })
    .unwrap();
    let mut config = AgentConfig::new("boss", boss.identity().unwrap());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.shares = boss.shares().unwrap();
    let (agent, events) = Agent::bind(config).await.unwrap();
    let launch = Launch {
        exe: EXE.into(),
        network: Network::Local,
        ip: Some([127, 0, 0, 1].into()),
        bridge: None,
    };
    let supervisor = Supervisor::new(boss.clone(), agent.clone(), launch);
    let info = UiInfo {
        profile: boss.clone(),
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        workspace: home.to_path_buf(),
        providers: Vec::new(),
        accounts: Vec::new(),
        workers: Some(supervisor.clone()),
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
    let ui = Ui {
        port: port.parse().unwrap(),
        token: token.to_owned(),
    };

    // Workers run on their owner's sign-ins: none to run Copilot on yet, and an
    // account the GitHub CLI doesn't have signs nobody in.
    let (status, listed) = ui.call("GET", "/api/workers", Value::Null).await;
    assert_eq!(status, 200);
    assert_eq!(listed["can_own"], true);
    assert_eq!(listed["folders"][0]["name"], "app");
    let (status, _) = ui
        .call(
            "POST",
            "/api/sign-in/copilot",
            json!({ "user": "no-such-account-p2p", "host": "github.com" }),
        )
        .await;
    assert_eq!(status, 400);
    assert!(
        !Profile::open("boss")
            .unwrap()
            .is_configured(proofkin::Provider::Copilot)
    );
    let (status, refused) = ui
        .call(
            "POST",
            "/api/workers",
            json!({ "name": "helper", "providers": ["copilot"] }),
        )
        .await;
    assert_eq!(status, 400);
    assert!(
        refused["error"]
            .as_str()
            .unwrap()
            .contains("isn't signed in to copilot"),
        "{refused}"
    );

    // Created with boss's folder 'app': it shares it as boss does, lets boss give it
    // tasks there, starts now and connects to boss.
    let (status, created) = ui
        .call(
            "POST",
            "/api/workers",
            json!({ "name": "helper", "role": "  test   engineer ", "folders": ["app"], "start_with_owner": true }),
        )
        .await;
    assert_eq!(status, 200, "{created}");
    assert_eq!(created["started"], true, "{created}");
    let helper = Profile::open("helper").unwrap();
    assert_eq!(helper.config.owner.as_deref(), Some("boss"));
    let shares = helper.shares().unwrap();
    let app_share = shares.get("app").unwrap();
    assert_eq!(
        (app_share.max_access, app_share.checks["test"].as_str()),
        (Access::WorkspaceWrite, "echo ok")
    );
    let grant = helper
        .trust()
        .unwrap()
        .get_by_name("boss")
        .cloned()
        .unwrap();
    assert!(grant.can_delegate);
    assert_eq!(
        (grant.access, grant.shares.as_slice()),
        (
            Access::WorkspaceWrite,
            &["data".to_owned(), "app".to_owned()][..]
        )
    );
    assert!(
        !agent.trusted().get_by_name("helper").unwrap().can_delegate,
        "its owner lets it chat, not spend its accounts"
    );
    let online = ui.until("helper", "online", is_online).await;
    assert_eq!(
        (&online["role"], &online["folders"]),
        (&json!("test engineer"), &json!(["app"]))
    );
    let peer = agent
        .peers()
        .into_iter()
        .find(|p| p.name == "helper")
        .unwrap();
    assert_eq!(
        (peer.owner.as_deref(), peer.role.as_deref()),
        (Some("boss"), Some("test engineer"))
    );

    // One agent per profile: started again, here or by hand, it is refused.
    let (status, again) = ui
        .call("POST", "/api/workers/helper/start", Value::Null)
        .await;
    assert_eq!(status, 400);
    assert!(again["error"].as_str().unwrap().contains("already running"));
    let by_hand = std::process::Command::new(EXE)
        .args([
            "--name",
            "helper",
            "--network",
            "local",
            "--listen",
            "127.0.0.1:0",
        ])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!by_hand.status.success());
    assert!(
        String::from_utf8_lossy(&by_hand.stderr).contains("already running"),
        "{}",
        String::from_utf8_lossy(&by_hand.stderr)
    );

    // Stopped, it quits and leaves; started again, it's back.
    let (status, _) = ui
        .call("POST", "/api/workers/helper/stop", Value::Null)
        .await;
    assert_eq!(status, 200);
    ui.until("helper", "stopped", |w| {
        w["process"]["state"] == "stopped" && w["online"] == false
    })
    .await;
    let (status, _) = ui
        .call("POST", "/api/workers/helper/start", Value::Null)
        .await;
    assert_eq!(status, 200);
    ui.until("helper", "online again", is_online).await;

    // Deleted while it runs: it stops, leaves the allowlist and its squads (one left
    // empty goes), and its profile goes; its data folder stays.
    agent.allow(TrustedPeer {
        name: "alice".into(),
        id: SecretKey::generate().public(),
        addrs: Default::default(),
        can_delegate: false,
        can_upgrade: false,
        can_control: false,
        paused: false,
        tasks_per_hour: DEFAULT_TASKS_PER_HOUR,
        access: Access::ReadOnly,
        shares: Vec::new(),
        m365: None,
        own: false,
        github: None,
        agents: Vec::new(),
    });
    for (squad, members) in [
        ("mixed", json!(["helper", "alice"])),
        ("solo", json!(["helper"])),
    ] {
        let (status, saved) = ui
            .call(
                "POST",
                "/api/squads",
                json!({ "name": squad, "members": members }),
            )
            .await;
        assert_eq!(status, 200, "{saved}");
    }
    std::fs::create_dir_all(helper.data_folder()).unwrap();
    std::fs::write(helper.data_folder().join("notes.md"), "kept").unwrap();
    // It runs a release of a factory agent: deleting it ends that deployment.
    let factory = proofkin::factory::FactoryStore::of(&boss);
    factory
        .update_state("fin-analyst", |s| {
            s.deployments
                .push(proofkin::factory::store::DeploymentRecord {
                    worker: "helper".into(),
                    version: "1.0.0".into(),
                    state: proofkin::factory::store::DeployState::Running,
                    previous_version: None,
                    canary: None,
                    folders: Vec::new(),
                    budgets: Default::default(),
                    note: None,
                    at: String::new(),
                });
            Ok(())
        })
        .unwrap();
    let (status, deleted) = ui.call("DELETE", "/api/workers/helper", Value::Null).await;
    assert_eq!(status, 200, "{deleted}");
    assert_eq!(deleted["squads"], json!(["mixed", "solo"]));
    assert_eq!(deleted["deployments_ended"], json!(["fin-analyst"]));
    let agent_now = factory.state("fin-analyst").unwrap().unwrap();
    assert!(agent_now.deployments.is_empty());
    assert!(
        agent_now
            .history
            .iter()
            .any(|c| c.what == "its worker helper was deleted: its deployment of 1.0.0 ended"),
        "{:?}",
        agent_now.history
    );
    assert!(!helper.dir.exists());
    assert!(helper.data_folder().join("notes.md").is_file());
    assert!(agent.trusted().get_by_name("helper").is_none());
    let (_, state) = ui.call("GET", "/api/state", Value::Null).await;
    // The built-in #any, every peer on the allowlist, lost it too.
    let alice = json!([{ "name": "alice", "online": false }]);
    assert_eq!(
        state["squads"],
        json!([
            { "name": "any", "built_in": true, "members": alice },
            { "name": "mixed", "members": alice },
        ])
    );

    // One that runs outside this agent isn't deleted from here until it stops.
    let (status, _) = ui
        .call("POST", "/api/workers", json!({ "name": "aide" }))
        .await;
    assert_eq!(status, 200);
    let mut outside = tokio::process::Command::new(EXE)
        .args([
            "--name",
            "aide",
            "--network",
            "local",
            "--listen",
            "127.0.0.1:0",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    ui.until("aide", "running outside", |w| {
        w["process"]["state"] == "elsewhere"
    })
    .await;
    let (status, kept) = ui.call("DELETE", "/api/workers/aide", Value::Null).await;
    assert_eq!(status, 409, "{kept}");
    assert!(
        kept["error"]
            .as_str()
            .unwrap()
            .contains("outside this agent")
    );
    let mut input = outside.stdin.take().unwrap();
    input.write_all(b"/quit\n").await.unwrap();
    drop(input);
    outside.wait().await.unwrap();
    let (status, _) = ui.call("DELETE", "/api/workers/aide", Value::Null).await;
    assert_eq!(status, 200);

    // One that can't run stops on its own: the page gets why, the feed says so.
    let (status, _) = ui
        .call("POST", "/api/workers", json!({ "name": "broken" }))
        .await;
    assert_eq!(status, 200);
    std::fs::write(Profile::open("broken").unwrap().trust_path(), "not json").unwrap();
    let (status, _) = ui
        .call("POST", "/api/workers/broken/start", Value::Null)
        .await;
    assert_eq!(status, 200);
    let exited = ui
        .until("broken", "exited", |w| w["process"]["state"] == "exited")
        .await;
    assert_eq!(exited["process"]["code"], 1);
    assert!(
        exited["process"]["log"]
            .as_str()
            .unwrap()
            .contains("peers.json"),
        "{exited}"
    );
    let (_, state) = ui.call("GET", "/api/state", Value::Null).await;
    let said = "broken stopped on its own (exit code 1); it starts again in 5 s";
    assert!(
        state["feed"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["text"].as_str().is_some_and(|t| t.contains(said))),
        "{}",
        state["feed"]
    );

    // Workers that start with their owner start when its agent starts (start_all),
    // and stop when it stops (stop_all).
    let (status, _) = ui
        .call("POST", "/api/workers", json!({ "name": "early" }))
        .await;
    assert_eq!(status, 200);
    let (status, _) = ui
        .call(
            "PATCH",
            "/api/workers/early",
            json!({ "start_with_owner": true }),
        )
        .await;
    assert_eq!(status, 200);
    let started: Vec<(String, bool)> = supervisor
        .start_all()
        .into_iter()
        .map(|(name, r)| (name, r.is_ok()))
        .collect();
    assert_eq!(started, [("early".to_owned(), true)]);
    ui.until("early", "online", is_online).await;
    supervisor.stop_all().await;
    ui.until("early", "stopped with its owner", |w| {
        w["process"]["state"] == "stopped"
    })
    .await;
    for name in ["early", "broken"] {
        let (status, _) = ui
            .call("DELETE", &format!("/api/workers/{name}"), Value::Null)
            .await;
        assert_eq!(status, 200, "{name}");
    }
    let (_, listed) = ui.call("GET", "/api/workers", Value::Null).await;
    assert_eq!(listed["workers"], json!([]));
    agent.shutdown().await;
}

/// A stand-in, in `dir`, for the program a worker runs: it takes no instance lock, and
/// ends when its input closes (a stop closes it).
fn stand_in(dir: &Path) -> PathBuf {
    script(
        dir,
        "worker",
        "@findstr \"^\" >nul\r\n",
        "#!/bin/sh\ncat >/dev/null\n",
    )
}

/// Script `name` in `dir`: `windows` there (as `name.cmd`), `unix` elsewhere.
fn script(dir: &Path, name: &str, windows: &str, unix: &str) -> PathBuf {
    let (name, text) = if cfg!(windows) {
        (format!("{name}.cmd"), windows)
    } else {
        (name.to_owned(), unix)
    };
    let exe = dir.join(name);
    std::fs::write(&exe, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    exe
}

/// `owner`'s agent and web UI, whose supervisor runs its workers as [`stand_in`]s
/// kept in `bin`.
async fn owner_with_stand_ins(owner: &str, bin: &Path) -> (Agent, Arc<Supervisor>, Ui) {
    let home = shared_home();
    let me = Profile::open(owner).unwrap();
    me.save().unwrap();
    let mut config = AgentConfig::new(owner, me.identity().unwrap());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let (agent, events) = Agent::bind(config).await.unwrap();
    let launch = Launch {
        exe: stand_in(bin),
        network: Network::Local,
        ip: Some([127, 0, 0, 1].into()),
        bridge: None,
    };
    let supervisor = Supervisor::new(me.clone(), agent.clone(), launch);
    let info = UiInfo {
        profile: me,
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        workspace: home.to_path_buf(),
        providers: Vec::new(),
        accounts: Vec::new(),
        workers: Some(supervisor.clone()),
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
    let ui = Ui {
        port: port.parse().unwrap(),
        token: token.to_owned(),
    };
    (agent, supervisor, ui)
}

/// Creates worker `name` from the web UI and starts it.
async fn create_and_start(ui: &Ui, name: &str) -> Profile {
    let (status, created) = ui
        .call("POST", "/api/workers", json!({ "name": name }))
        .await;
    assert_eq!(status, 200, "{created}");
    let (status, started) = ui
        .call("POST", &format!("/api/workers/{name}/start"), Value::Null)
        .await;
    assert_eq!(status, 200, "{started}");
    Profile::open(name).unwrap()
}

/// Deleting a worker its owner's agent runs takes one request: the stop waits until the
/// worker's instance lock is free, which the system can release a moment after its
/// process ends (here it is held 500 ms longer).
#[tokio::test]
async fn a_running_worker_is_deleted_in_one_request_though_its_lock_outlasts_its_process() {
    let bin = tempfile::tempdir().unwrap();
    let (agent, supervisor, ui) = owner_with_stand_ins("chief", bin.path()).await;
    let slow = create_and_start(&ui, "slow").await;
    let lock = slow.lock_instance().unwrap();
    let mut changes = supervisor.subscribe();
    let let_go = tokio::spawn(async move {
        // Its process started before this subscribed: the next change is its end.
        while changes.recv().await.unwrap() != "slow" {}
        tokio::time::sleep(Duration::from_millis(500)).await;
        drop(lock);
    });
    let (status, deleted) = ui.call("DELETE", "/api/workers/slow", Value::Null).await;
    assert_eq!(status, 200, "{deleted}");
    assert_eq!(deleted["deleted"], "slow");
    assert!(!slow.dir.exists());
    let_go.await.unwrap();
    agent.shutdown().await;
}

/// A worker whose instance lock is still held once it is stopped (its process didn't
/// end) isn't deleted, and the refusal says so; once it lets go, it is.
#[tokio::test]
async fn a_worker_whose_lock_stays_held_is_not_deleted_and_the_refusal_says_why() {
    let bin = tempfile::tempdir().unwrap();
    let (agent, _, ui) = owner_with_stand_ins("lead", bin.path()).await;
    let stuck = create_and_start(&ui, "stuck").await;
    let lock = stuck.lock_instance().unwrap();
    let (status, kept) = ui.call("DELETE", "/api/workers/stuck", Value::Null).await;
    assert_eq!(status, 409, "{kept}");
    assert!(
        kept["error"]
            .as_str()
            .unwrap()
            .contains("'stuck' was stopped, but its process didn't end"),
        "{kept}"
    );
    assert!(stuck.dir.join("profile.json").is_file());
    assert!(agent.trusted().get_by_name("stuck").is_some());
    drop(lock);
    let (status, deleted) = ui.call("DELETE", "/api/workers/stuck", Value::Null).await;
    assert_eq!(status, 200, "{deleted}");
    assert!(!stuck.dir.exists());
    agent.shutdown().await;
}

/// `GET /api/workers` gives what each worker is set up with, for its row and Edit dialog: all
/// of it for a worker with everything set, and empty values, not missing ones, for one with
/// nothing. An MCP server is given by folder, name and tools: its command and secrets stay in
/// the profile.
#[tokio::test]
async fn the_workers_list_gives_each_workers_settings_folders_servers_memory_and_squads() {
    shared_home();
    let bin = tempfile::tempdir().unwrap();
    let desk = tempfile::tempdir().unwrap();
    let mut owner = Profile::open("details-owner").unwrap();
    owner.config.codex = Some(proofkin::profile::CodexAuth::Login);
    owner.save().unwrap();
    let share = json!({ "name": "desk", "path": desk.path(), "max_access": Access::ReadOnly });
    owner
        .update_shares(|mine| {
            mine.shares.push(serde_json::from_value(share)?);
            Ok(())
        })
        .unwrap();
    let (agent, _, ui) = owner_with_stand_ins("details-owner", bin.path()).await;
    for spec in [
        json!({
            "name": "details-full", "role": "Work IQ research", "providers": ["codex"],
            "folders": ["desk"], "start_with_owner": false,
        }),
        json!({ "name": "details-bare" }),
    ] {
        let (status, created) = ui.call("POST", "/api/workers", spec).await;
        assert_eq!(status, 200, "{created}");
    }
    for (squad, members) in [
        ("research", json!(["details-full"])),
        ("everyone", json!(["details-bare", "details-full"])),
        ("others", json!(["details-bare"])),
    ] {
        let body = json!({ "name": squad, "members": members });
        let (status, saved) = ui.call("POST", "/api/squads", body).await;
        assert_eq!(status, 200, "{saved}");
    }

    let mut full = Profile::open("details-full").unwrap();
    full.config.workiq_from_owner = true;
    full.config.models =
        serde_json::from_value(json!({ "codex": { "default": "a-model" } })).unwrap();
    full.config.memory.context = vec!["glossary".into(), "architecture".into()];
    full.config.memory.lessons = Some("details-lessons".into());
    full.config.memory.retention_days = Some(30);
    full.save().unwrap();
    let servers = json!({
        "workiq": { "workiq": true },
        "tickets": { "command": "ticket-server", "env": { "TICKETS_KEY": "hush-hush" } },
    });
    full.update_shares(|mine| {
        let desk = mine.shares.iter_mut().find(|s| s.name == "desk").unwrap();
        desk.mcp = serde_json::from_value(servers)?;
        Ok(())
    })
    .unwrap();

    let shown = ui
        .until("details-full", "its settings", |w| {
            w["workiq"] == true
                && w["mcp"] != json!([])
                && w["squads"]
                    .as_array()
                    .is_some_and(|squads| squads.len() == 2)
        })
        .await;
    assert_eq!(shown["role"], "Work IQ research");
    assert_eq!(shown["providers"], json!(["codex"]));
    assert_eq!(
        shown["models"],
        json!({ "codex": { "default": "a-model" } })
    );
    assert_eq!(shown["folders"], json!(["desk"]));
    assert_eq!(
        shown["mcp"],
        json!([
            { "folder": "desk", "server": "tickets", "changes": false },
            { "folder": "desk", "server": "workiq", "changes": false },
        ])
    );
    assert_eq!(
        shown["memory"],
        json!({
            "context": ["glossary", "architecture"],
            "lessons": "details-lessons",
            "retention_days": 30,
        })
    );
    let mut squads: Vec<&str> = shown["squads"]
        .as_array()
        .unwrap()
        .iter()
        .map(|squad| squad.as_str().unwrap())
        .collect();
    squads.sort_unstable();
    assert_eq!(squads, ["everyone", "research"]);
    assert_eq!(shown["release"], Value::Null);
    assert_eq!(
        shown["data_folder"],
        full.data_folder().display().to_string()
    );
    let text = shown.to_string();
    assert!(
        !text.contains("hush-hush") && !text.contains("ticket-server"),
        "{text}"
    );

    for squad in ["everyone", "others"] {
        let path = format!("/api/squads/{squad}");
        let (status, removed) = ui.call("DELETE", &path, Value::Null).await;
        assert_eq!(status, 200, "{removed}");
    }
    let bare = ui
        .until("details-bare", "out of its squads", |w| {
            w["squads"] == json!([])
        })
        .await;
    assert_eq!(bare["role"], Value::Null);
    assert_eq!(bare["providers"], json!([]));
    assert_eq!(bare["models"], json!({}));
    assert_eq!(bare["folders"], json!([]));
    assert_eq!(bare["mcp"], json!([]));
    assert_eq!(bare["workiq"], false);
    assert_eq!(
        bare["memory"],
        json!({ "context": [], "lessons": null, "retention_days": null })
    );
    assert_eq!(bare["release"], Value::Null);
    agent.shutdown().await;
}

/// A worker that runs a factory agent's release names that agent and release.
#[tokio::test]
async fn the_workers_list_names_the_factory_agent_and_release_a_deployed_worker_runs() {
    use proofkin::factory::deploy::{PIN_FILE, Pin, RELEASE_DIR};
    use proofkin::factory::store::DeployState;

    let bin = tempfile::tempdir().unwrap();
    let (agent, _, ui) = owner_with_stand_ins("release-owner", bin.path()).await;
    let (status, created) = ui
        .call("POST", "/api/workers", json!({ "name": "release-helper" }))
        .await;
    assert_eq!(status, 200, "{created}");
    let release = Profile::open("release-helper")
        .unwrap()
        .dir
        .join(RELEASE_DIR);
    std::fs::create_dir_all(&release).unwrap();
    let pin = Pin {
        agent: "fin-analyst".into(),
        version: "1.2.0".into(),
        manifest_sha256: "ab".repeat(32),
        state: DeployState::Running,
        budgets: Default::default(),
    };
    std::fs::write(release.join(PIN_FILE), serde_json::to_vec(&pin).unwrap()).unwrap();
    let shown = ui
        .until("release-helper", "its release", |w| !w["release"].is_null())
        .await;
    assert_eq!(
        shown["release"],
        json!({ "agent": "fin-analyst", "version": "1.2.0", "state": DeployState::Running })
    );
    agent.shutdown().await;
}

/// Gives `owner`'s factory agent `name`, which follows its skills `skills`: drafted from a
/// template, its build evaluated (every run passed) and released, signed off where it asks.
fn released_agent(owner: &Profile, name: &str, skills: &[&str]) {
    use proofkin::factory::blueprint::from_value;
    use proofkin::factory::release::{self, Asked, ReleaseState};
    use proofkin::factory::store::{Draft, Provenance};
    use proofkin::factory::{FactoryStore, build, templates};

    let store = FactoryStore::of(owner);
    let template = "researcher";
    let mut blueprint = templates::get(template).unwrap();
    blueprint["name"] = json!(name);
    blueprint["approvers"] = json!([]);
    blueprint["skills"] = json!(skills);
    let draft = Draft {
        blueprint: blueprint.clone(),
        provenance: Provenance {
            source: "template".into(),
            template: Some(template.into()),
            at: "2026-11-24T09:00:00Z".into(),
            ..Provenance::default()
        },
        tries: 0,
    };
    store
        .create_draft(name, &draft, &owner.name, "drafted")
        .unwrap();
    templates::write_fixtures(template, &store.fixtures_dir(name)).unwrap();
    let bp = from_value(&blueprint).unwrap();
    let build = build::build(&bp, &owner.skills()).unwrap();
    store.save_build(&build).unwrap();
    let key = owner.identity().unwrap();
    let evaluation = factory_fixture::passed(&store, &bp, &build.hash, &key, 1);
    let asked = Asked {
        evaluation: evaluation.id,
        by: owner.name.clone(),
        ..Asked::default()
    };
    let mut made = release::request(&store, &owner.name, &key, name, &asked).unwrap();
    if made.state != ReleaseState::Released {
        let version = made.manifest.version.clone();
        let report = release::report_of(&store, name, &version).unwrap();
        let yes = release::own_answer(&owner.name, &key, &made, &report, true, "ok").unwrap();
        made = release::answer(&store, name, &version, yes).unwrap();
    }
    assert_eq!(made.state, ReleaseState::Released);
}

/// A deployed worker's skills are those its release was built with, though its owner has since
/// deleted one and made the other private: in the list and in an edit's answer.
#[tokio::test]
async fn a_deployed_workers_skills_are_its_releases_whatever_its_owner_has_now() {
    use proofkin::knowledge::scope::Scope;

    let folders = tempfile::tempdir().unwrap();
    shared_home();
    let mut owner = Profile::open("pinning-owner").unwrap();
    owner.config.codex = Some(proofkin::profile::CodexAuth::Login);
    owner.save().unwrap();
    owner
        .update_shares(|mine| {
            mine.add("desk", folders.path(), Access::ReadOnly)?;
            Ok(())
        })
        .unwrap();
    keep_skill(&owner, "short-words", "Use short words.");
    keep_skill(&owner, "tone", "Be kind.");
    keep_skill(&owner, "songs", "Sing each answer.");
    released_agent(&owner, "pinned-helper", &["short-words", "tone"]);
    let bin = tempfile::tempdir().unwrap();
    let (agent, _, ui) = owner_with_stand_ins("pinning-owner", bin.path()).await;
    let body = json!({ "folders": ["desk"], "start": false, "canary": false });
    let path = "/api/factory/agents/pinned-helper/deployments";
    let (status, deployed) = ui.call("POST", path, body).await;
    assert_eq!(status, 202, "{deployed}");
    let helper = Profile::open("pinned-helper").unwrap();
    assert!(helper.config.skills.is_empty(), "its release has them");

    assert!(owner.skills().remove("tone").unwrap());
    owner
        .skills()
        .set_scope("short-words", Scope::Private)
        .unwrap();
    let pinned = |w: &Value| {
        assert_eq!(w["release"]["version"], "1.0.0", "{w}");
        assert_eq!(w["skills"], json!(["short-words", "tone"]), "{w}");
        assert_eq!(w["skills_gone"], json!([]), "{w}");
    };
    let listed = |w: &Value| !w["release"].is_null();
    pinned(&ui.until("pinned-helper", "its release", listed).await);
    let starts = json!({ "start_with_owner": false });
    pinned(&edited(&ui, "pinned-helper", starts).await);
    agent.shutdown().await;
}

/// The More… menu's log and audit log are the named worker's, stopped or not, and only a
/// worker of this profile has them: not this profile, another owner's worker, or a path.
#[tokio::test]
async fn a_workers_log_and_audit_log_are_read_by_name_for_this_profiles_workers_only() {
    use proofkin::audit::{AuditLog, LimitsRecord};

    let bin = tempfile::tempdir().unwrap();
    let (agent, _, ui) = owner_with_stand_ins("records-owner", bin.path()).await;
    let (status, created) = ui
        .call("POST", "/api/workers", json!({ "name": "records-helper" }))
        .await;
    assert_eq!(status, 200, "{created}");
    let helper = Profile::open("records-helper").unwrap();
    let log = helper.dir.join("agent.log");
    let read = |path: &str| {
        let path = format!("/api/workers/records-helper/{path}");
        let ui = &ui;
        async move { ui.call("GET", &path, Value::Null).await }
    };

    let file = log.display().to_string();
    let never_started = json!({ "name": "records-helper", "file": file, "text": "", "cut": false });
    assert_eq!(read("log").await, (200, never_started));
    let empty = json!({ "enabled": true, "entries": [], "next": null });
    assert_eq!(read("audit").await, (200, empty));

    std::fs::write(&log, "ready\nserving\n").unwrap();
    let (_, short) = read("log").await;
    assert_eq!(short["text"], "ready\nserving\n");
    assert_eq!(short["cut"], false);
    let lines: String = (0..40_000).map(|n| format!("line {n}\n")).collect();
    std::fs::write(&log, &lines).unwrap();
    let (_, long) = read("log").await;
    let text = long["text"].as_str().unwrap();
    assert_eq!(long["cut"], true);
    assert!(text.len() <= 256 * 1024 && text.len() > 255 * 1024);
    assert!(text.starts_with("line ") && lines.ends_with(&format!("\n{text}")));

    let audit = AuditLog::new(helper.audit_path());
    for by in ["first", "second"] {
        audit.record_limits(LimitsRecord {
            ts_ms: 1,
            limits_by: by.into(),
            requester: None,
            limits: Default::default(),
            ranges: Default::default(),
            reset: true,
        });
    }
    let (status, newest) = read("audit?limit=1").await;
    assert_eq!(status, 200, "{newest}");
    assert_eq!(newest["entries"].as_array().unwrap().len(), 1, "{newest}");
    assert_eq!(newest["entries"][0]["limits_by"], "second");
    assert!(newest["entries"][0]["limits_text"].is_string(), "{newest}");
    let (_, older) = read(&format!("audit?limit=1&before={}", newest["next"])).await;
    assert_eq!(older["entries"][0]["limits_by"], "first", "{older}");
    let (status, refused) = read("audit?before=soon").await;
    assert_eq!(status, 400, "{refused}");
    let (_, own) = ui.call("GET", "/api/audit", Value::Null).await;
    assert_eq!(own["entries"], json!([]), "the owner's own log is apart");

    let mut theirs = Profile::open("records-theirs").unwrap();
    theirs.config.owner = Some("someone-else".into());
    theirs.save().unwrap();
    std::fs::write(theirs.dir.join("agent.log"), "not yours").unwrap();
    for name in [
        "records-owner",
        "records-theirs",
        "records-nobody",
        "..",
        "..%2Frecords-helper",
        "..%5Crecords-helper",
        "records-helper%2Frelease",
    ] {
        for what in ["log", "audit"] {
            let path = format!("/api/workers/{name}/{what}");
            let (status, refused) = ui.call("GET", &path, Value::Null).await;
            assert_eq!(status, 400, "{path}: {refused}");
            assert!(refused["error"].is_string(), "{path}: {refused}");
        }
    }
    agent.shutdown().await;
}

/// Owner `name` for the edit tests, signed in to Codex and Work IQ. It shares the folders of
/// `folders` in read-only `desk`, writable `lab` and `gone`, which isn't there, and knows
/// topics `glossary` and `architecture`.
fn editing_owner(name: &str, folders: &Path) {
    shared_home();
    let mut owner = Profile::open(name).unwrap();
    owner.config.codex = Some(proofkin::profile::CodexAuth::Login);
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
    owner.save().unwrap();
    owner
        .update_shares(|mine| {
            for (folder, access) in [
                ("desk", Access::ReadOnly),
                ("lab", Access::WorkspaceWrite),
                ("gone", Access::ReadOnly),
            ] {
                let path = folders.join(folder);
                if folder != "gone" {
                    std::fs::create_dir_all(&path)?;
                }
                let share = json!({ "name": folder, "path": path, "max_access": access });
                mine.shares.push(serde_json::from_value(share)?);
            }
            Ok(())
        })
        .unwrap();
    let knows = owner.knowledge();
    knows.write("glossary", "A widget is a part.", "").unwrap();
    knows.write("architecture", "One crate.", "").unwrap();
}

/// What worker `name`'s audit log says its owner changed, oldest first, once every record is
/// checked to name `by` and to read in words.
async fn edits_in_audit(ui: &Ui, name: &str, by: &str) -> Vec<Value> {
    let path = format!("/api/workers/{name}/audit?kind=worker_edit");
    let (status, page) = ui.call("GET", &path, Value::Null).await;
    assert_eq!(status, 200, "{page}");
    let mut edits: Vec<Value> = page["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            assert_eq!(entry["by"], by, "{entry}");
            let text = entry["worker_edit_text"].as_str().unwrap();
            assert!(text.starts_with(&format!("Changed by {by}: ")), "{entry}");
            entry["worker_edit"].clone()
        })
        .collect();
    edits.reverse();
    edits
}

/// The feed's lines about changes to worker `name`, oldest first.
async fn edits_in_feed(ui: &Ui, name: &str) -> Vec<String> {
    let (_, state) = ui.call("GET", "/api/state", Value::Null).await;
    let about = format!("Changed digital worker {name}: ");
    state["feed"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|line| line["text"].as_str())
        .filter(|text| text.starts_with(&about))
        .map(str::to_owned)
        .collect()
}

/// Everything saved in `worker`'s profile folder, by path, but its lock files.
fn saved(worker: &Profile) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut folders = vec![worker.dir.clone()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if !path.to_string_lossy().ends_with(".lock") {
                files.insert(path.clone(), std::fs::read(&path).unwrap());
            }
        }
    }
    files
}

/// `PATCH /api/workers/{name}` changes each setting of the Edit dialog on its own: the answer
/// is the worker with that one changed and the rest as they were, and the feed and the
/// worker's audit log say what changed and who did it. Asking for what already is, or for
/// nothing, changes and records nothing.
#[tokio::test]
async fn editing_a_worker_changes_each_setting_alone_and_records_it() {
    let bin = tempfile::tempdir().unwrap();
    let folders = tempfile::tempdir().unwrap();
    editing_owner("edit-owner", folders.path());
    let (agent, _, ui) = owner_with_stand_ins("edit-owner", bin.path()).await;
    let spec = json!({ "name": "edit-helper", "role": "Reviews", "folders": ["desk"] });
    let (status, created) = ui.call("POST", "/api/workers", spec).await;
    assert_eq!(status, 200, "{created}");
    let mut expected = ui.until("edit-helper", "listed", |_| true).await;

    let mut recorded = Vec::new();
    // What is asked, where it shows in the worker, what it is then, and the words for it.
    for (body, at, now, words) in [
        (
            json!({ "role": "  Release   notes " }),
            "/role",
            json!("Release notes"),
            r#"role set to "Release notes""#,
        ),
        (
            json!({ "role": null }),
            "/role",
            Value::Null,
            "role cleared",
        ),
        (
            json!({ "providers": ["codex", "codex"] }),
            "/providers",
            json!(["codex"]),
            "providers set to codex",
        ),
        (
            json!({ "providers": [] }),
            "/providers",
            json!([]),
            "providers set to none",
        ),
        (
            json!({ "folders": ["desk", "lab"] }),
            "/folders",
            json!(["desk", "lab"]),
            "folder lab added",
        ),
        (
            json!({ "folders": ["lab"] }),
            "/folders",
            json!(["lab"]),
            "folder desk removed",
        ),
        (
            json!({ "workiq": true }),
            "/workiq",
            json!(true),
            "Work IQ turned on",
        ),
        (
            json!({ "workiq": false }),
            "/workiq",
            json!(false),
            "Work IQ turned off",
        ),
        (
            json!({ "memory": { "context": ["glossary", "architecture"] } }),
            "/memory/context",
            json!(["glossary", "architecture"]),
            "memory topics set to glossary, architecture",
        ),
        (
            json!({ "memory": { "lessons": "edit-lessons" } }),
            "/memory/lessons",
            json!("edit-lessons"),
            "lessons topic set to edit-lessons",
        ),
        (
            json!({ "memory": { "retention_days": 30 } }),
            "/memory/retention_days",
            json!(30),
            "lessons kept 30 days",
        ),
        (
            json!({ "memory": { "context": [] } }),
            "/memory/context",
            json!([]),
            "memory topics set to none",
        ),
        (
            json!({ "memory": { "lessons": null } }),
            "/memory/lessons",
            Value::Null,
            "lessons topic set to none",
        ),
        (
            json!({ "memory": { "retention_days": null } }),
            "/memory/retention_days",
            Value::Null,
            "lessons kept as long as by default",
        ),
        (
            json!({ "start_with_owner": true }),
            "/start_with_owner",
            json!(true),
            "starts with its owner's agent",
        ),
        (
            json!({ "start_with_owner": false }),
            "/start_with_owner",
            json!(false),
            "no longer starts with its owner's agent",
        ),
    ] {
        *expected.pointer_mut(at).unwrap() = now;
        for _ in 0..2 {
            let (status, edited) = ui
                .call("PATCH", "/api/workers/edit-helper", body.clone())
                .await;
            assert_eq!(status, 200, "{body}: {edited}");
            assert_eq!(edited, expected, "{body}");
        }
        recorded.push(words);
    }
    let (status, same) = ui
        .call("PATCH", "/api/workers/edit-helper", json!({}))
        .await;
    assert_eq!((status, &same), (200, &expected), "all of it was saved");

    let helper = Profile::open("edit-helper").unwrap();
    let topic = helper.knowledge().read("glossary").unwrap();
    assert!(topic.trim().ends_with("A widget is a part."), "{topic}");
    let audited = edits_in_audit(&ui, "edit-helper", "edit-owner").await;
    let each: Vec<Value> = recorded.iter().map(|words| json!([words])).collect();
    assert_eq!(audited, each);
    let fed = edits_in_feed(&ui, "edit-helper").await;
    let lines: Vec<String> = recorded
        .iter()
        .map(|words| format!("Changed digital worker edit-helper: {words}"))
        .collect();
    assert_eq!(fed, lines);
    agent.shutdown().await;
}

/// An edit with one thing the worker can't have is refused whole, naming the field: every
/// file of the worker's profile stays as it was, though the rest of the edit was fine, and
/// nothing is recorded.
#[tokio::test]
async fn an_edit_refused_for_one_setting_changes_nothing_and_names_it() {
    let bin = tempfile::tempdir().unwrap();
    let folders = tempfile::tempdir().unwrap();
    editing_owner("refusing-owner", folders.path());
    let (agent, _, ui) = owner_with_stand_ins("refusing-owner", bin.path()).await;
    let spec = json!({
        "name": "refusing-helper", "role": "Reviews", "providers": ["codex"],
        "folders": ["desk"],
    });
    let (status, created) = ui.call("POST", "/api/workers", spec).await;
    assert_eq!(status, 200, "{created}");
    let helper = Profile::open("refusing-helper").unwrap();
    let before = saved(&helper);

    let good = json!({
        "role": "Release notes", "providers": [], "folders": ["lab"], "workiq": false,
        "memory": { "context": ["glossary"], "lessons": "refusing-lessons", "retention_days": 7 },
        "start_with_owner": true,
    });
    let with = |at: &str, bad: Value| {
        let mut body = good.clone();
        *body.pointer_mut(at).unwrap() = bad;
        body
    };
    for (body, field, why) in [
        (
            with("/role", json!("r".repeat(201))),
            "role: ",
            "at most 200 characters",
        ),
        (
            with("/providers", json!(["codex", "claude"])),
            "providers: ",
            "isn't signed in to claude",
        ),
        (
            with("/folders", json!(["desk", "attic"])),
            "folders: ",
            "you share no folder 'attic'",
        ),
        (
            with("/folders", json!(["lab", "data"])),
            "folders: ",
            "its own data folder",
        ),
        (
            with("/folders", json!(["lab", "gone"])),
            "folders: ",
            "is not an existing folder",
        ),
        (
            with("/memory/context", json!(["glossary", "rumors"])),
            "memory.context: ",
            "rumors",
        ),
        (
            with("/memory/context", json!(["all"])),
            "memory.context: ",
            "name the topics it reads",
        ),
        (
            with("/memory/lessons", json!("../elsewhere")),
            "memory.lessons: ",
            "can't name a knowledge topic",
        ),
        (
            with("/memory/retention_days", json!(0)),
            "memory.retention_days: ",
            "lessons are kept 1 to",
        ),
    ] {
        let (status, refused) = ui.call("PATCH", "/api/workers/refusing-helper", body).await;
        assert_eq!(status, 400, "{field}{refused}");
        let error = refused["error"].as_str().unwrap();
        assert!(error.starts_with(field) && error.contains(why), "{error}");
        assert!(saved(&helper) == before, "changed though refused: {error}");
    }

    let mut owner = Profile::open("refusing-owner").unwrap();
    owner.config.workiq = None;
    owner.save().unwrap();
    let (status, refused) = ui
        .call(
            "PATCH",
            "/api/workers/refusing-helper",
            with("/workiq", json!(true)),
        )
        .await;
    assert_eq!(status, 400, "{refused}");
    let error = refused["error"].as_str().unwrap();
    assert!(
        error.starts_with("workiq: ") && error.contains("isn't signed in to Work IQ"),
        "{error}"
    );
    assert!(saved(&helper) == before, "changed though refused: {error}");

    let audited = edits_in_audit(&ui, "refusing-helper", "refusing-owner").await;
    assert!(audited.is_empty(), "{audited:?}");
    let fed = edits_in_feed(&ui, "refusing-helper").await;
    assert!(fed.is_empty(), "{fed:?}");
    for path in [
        "/api/workers/refusing-owner",
        "/api/workers/refusing-nobody",
    ] {
        let (status, refused) = ui.call("PATCH", path, good.clone()).await;
        assert_eq!(status, 400, "{path}: {refused}");
    }

    let (status, edited) = ui
        .call("PATCH", "/api/workers/refusing-helper", good.clone())
        .await;
    assert_eq!(status, 200, "the rest of each edit was fine: {edited}");
    let audited = edits_in_audit(&ui, "refusing-helper", "refusing-owner").await;
    assert_eq!(audited.len(), 1, "one edit is one record: {audited:?}");
    agent.shutdown().await;
}

/// Two edits that each replace a worker's folders, asked for at once: the worker ends up with
/// the folders of the later one, also on its allowlist, not with both lists together.
#[tokio::test]
async fn folder_lists_sent_at_once_replace_each_other() {
    let bin = tempfile::tempdir().unwrap();
    let folders = tempfile::tempdir().unwrap();
    editing_owner("racing-owner", folders.path());
    let (agent, _, ui) = owner_with_stand_ins("racing-owner", bin.path()).await;
    let spec = json!({ "name": "racing-helper" });
    let (status, created) = ui.call("POST", "/api/workers", spec).await;
    assert_eq!(status, 200, "{created}");
    let helper = Profile::open("racing-helper").unwrap();

    // Both are under way before either can save.
    let held = proofkin::store::FileLock::acquire(&helper.shares_path()).unwrap();
    let edit = |folder: &'static str| {
        let body = json!({ "folders": [folder] });
        ui.call("PATCH", "/api/workers/racing-helper", body)
    };
    let (desk, lab, ()) = tokio::join!(edit("desk"), edit("lab"), async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        drop(held);
    });
    assert_eq!((desk.0, lab.0), (200, 200), "{desk:?} {lab:?}");

    let last = workers::folders(&helper);
    assert!(last == ["desk"] || last == ["lab"], "{last:?}");
    let trust = helper.trust().unwrap();
    let granted = &trust.get_by_name("racing-owner").unwrap().shares;
    assert_eq!(granted, &["data".to_owned(), last[0].clone()]);
    let first = if last == ["desk"] { "lab" } else { "desk" };
    let audited = edits_in_audit(&ui, "racing-helper", "racing-owner").await;
    let added = json!([format!("folder {first} added")]);
    let replaced = json!([
        format!("folder {} added", last[0]),
        format!("folder {first} removed")
    ]);
    assert_eq!(audited.len(), 2, "{audited:?}");
    assert!(
        audited.contains(&added) && audited.contains(&replaced),
        "{audited:?}"
    );
    agent.shutdown().await;
}

/// A worker's models set while edits of it are saved: each keeps what the others saved.
#[tokio::test]
async fn models_set_during_an_edit_keep_what_the_edit_saved() {
    let bin = tempfile::tempdir().unwrap();
    let folders = tempfile::tempdir().unwrap();
    editing_owner("models-owner", folders.path());
    let (agent, _, ui) = owner_with_stand_ins("models-owner", bin.path()).await;
    let spec = json!({ "name": "models-helper", "role": "Reviews", "providers": ["codex"] });
    let (status, created) = ui.call("POST", "/api/workers", spec).await;
    assert_eq!(status, 200, "{created}");
    let config = Profile::open("models-helper")
        .unwrap()
        .dir
        .join("profile.json");

    let held = proofkin::store::FileLock::acquire(&config).unwrap();
    // On a thread of its own: a request that waits for the lock can't keep it from letting go.
    let holder = std::thread::spawn(move || {
        // Both requests wait for the lock by now; its holder saves an edit of its own first.
        std::thread::sleep(Duration::from_millis(500));
        let mut saved: Value = serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
        saved["role"] = json!("Release notes");
        std::fs::write(&config, serde_json::to_vec(&saved).unwrap()).unwrap();
        drop(held);
    });
    let models = json!({ "provider": "codex", "allowed": ["one-model"] });
    let (set, edited) = tokio::join!(
        ui.call("PUT", "/api/workers/models-helper/models", models),
        ui.call(
            "PATCH",
            "/api/workers/models-helper",
            json!({ "start_with_owner": true })
        ),
    );
    holder.join().unwrap();
    assert_eq!((set.0, edited.0), (200, 200), "{set:?} {edited:?}");

    let helper = Profile::open("models-helper").unwrap();
    assert_eq!(helper.config.role.as_deref(), Some("Release notes"));
    assert!(helper.config.start_with_owner);
    let codex = &helper.config.models[&proofkin::llm::Provider::Codex];
    assert_eq!(codex.allowed, ["one-model"]);
    agent.shutdown().await;
}

/// An edit that can't be saved whole leaves every file of the worker's profile as it was, and
/// records nothing: when its allowlist can't be read, and when saving fails once its folders and
/// one of its topics are saved.
#[tokio::test]
async fn an_edit_that_fails_while_it_is_saved_is_undone() {
    let bin = tempfile::tempdir().unwrap();
    let folders = tempfile::tempdir().unwrap();
    editing_owner("undoing-owner", folders.path());
    let (agent, _, ui) = owner_with_stand_ins("undoing-owner", bin.path()).await;
    let spec = json!({ "name": "undoing-helper", "role": "Reviews", "folders": ["desk"] });
    let (status, created) = ui.call("POST", "/api/workers", spec).await;
    assert_eq!(status, 200, "{created}");
    let helper = Profile::open("undoing-helper").unwrap();
    let knows = helper.knowledge();
    knows.write("glossary", "An older copy.", "").unwrap();
    let body = json!({
        "role": "Release notes", "folders": ["lab"],
        "memory": { "context": ["glossary", "architecture"] },
    });

    // The new topic, architecture, can't be recorded there, after glossary was written.
    let sharing = knows.dir().join(proofkin::knowledge::scope::FILE);
    for broken in [helper.trust_path(), sharing] {
        let good = std::fs::read(&broken).unwrap();
        std::fs::write(&broken, "{").unwrap();
        let before = saved(&helper);
        let (status, refused) = ui
            .call("PATCH", "/api/workers/undoing-helper", body.clone())
            .await;
        assert_eq!(status, 400, "{}: {refused}", broken.display());
        assert!(
            saved(&helper) == before,
            "changed though refused: {refused}"
        );
        std::fs::write(&broken, good).unwrap();
    }
    let audited = edits_in_audit(&ui, "undoing-helper", "undoing-owner").await;
    assert!(audited.is_empty(), "{audited:?}");

    let (status, edited) = ui.call("PATCH", "/api/workers/undoing-helper", body).await;
    assert_eq!(status, 200, "nothing else was wrong with it: {edited}");
    assert_eq!(edited["folders"], json!(["lab"]));
    agent.shutdown().await;
}

/// A topic of the worker's changed by someone else while an edit is being saved, after the edit
/// copied it and before the edit fails, keeps that change once the edit is undone. An edit that
/// names a topic twice doesn't wait for itself.
#[tokio::test]
async fn an_edit_that_is_undone_keeps_a_topic_changed_meanwhile() {
    let bin = tempfile::tempdir().unwrap();
    let folders = tempfile::tempdir().unwrap();
    editing_owner("meanwhile-owner", folders.path());
    let (agent, _, ui) = owner_with_stand_ins("meanwhile-owner", bin.path()).await;
    let spec = json!({ "name": "meanwhile-helper" });
    let (status, created) = ui.call("POST", "/api/workers", spec).await;
    assert_eq!(status, 200, "{created}");
    let helper = Profile::open("meanwhile-helper").unwrap();
    let knows = helper.knowledge();
    knows.write("glossary", "An older copy.", "").unwrap();

    // The edit copies glossary, then waits to record the new topic, architecture, and can't.
    let sharing = knows.dir().join(proofkin::knowledge::scope::FILE);
    let good = std::fs::read(&sharing).unwrap();
    let held = proofkin::store::FileLock::acquire(&sharing).unwrap();
    std::fs::write(&sharing, "{").unwrap();
    // On threads of their own: the request may keep this one until it is answered.
    let meanwhile = std::thread::spawn({
        let knows = knows.clone();
        move || {
            let copied = (0..400).any(|_| {
                std::thread::sleep(Duration::from_millis(20));
                knows
                    .read("glossary")
                    .is_ok_and(|text| text.contains("A widget is a part."))
            });
            let writer = std::thread::spawn(move || knows.write("glossary", "Newer words.", ""));
            std::thread::sleep(Duration::from_millis(500));
            drop(held);
            writer.join().unwrap().unwrap();
            copied
        }
    });
    let body = json!({ "memory": { "context": ["glossary", "architecture"] } });
    let (status, refused) = ui
        .call("PATCH", "/api/workers/meanwhile-helper", body)
        .await;
    assert!(meanwhile.join().unwrap(), "glossary was copied first");
    assert_eq!(status, 400, "{refused}");
    assert_eq!(knows.read("glossary").unwrap(), "Newer words.\n");

    std::fs::write(&sharing, good).unwrap();
    let body = json!({ "memory": { "context": ["glossary", "glossary"] } });
    let (status, edited) = ui
        .call("PATCH", "/api/workers/meanwhile-helper", body)
        .await;
    assert_eq!(status, 200, "{edited}");
    agent.shutdown().await;
}

/// A worker that runs a factory agent's release gets its role, providers, folders, MCP servers,
/// skills and memory from it, so an edit of any of them is refused and says where to change them;
/// its Work IQ use and whether it starts with its owner can still change, but Work IQ can't be
/// turned off while its release gives it a folder's Work IQ server.
#[tokio::test]
async fn a_deployed_workers_edit_is_refused_for_what_its_release_sets() {
    use proofkin::factory::deploy::{PIN_FILE, Pin, RELEASE_DIR};
    use proofkin::factory::store::DeployState;

    let bin = tempfile::tempdir().unwrap();
    let folders = tempfile::tempdir().unwrap();
    editing_owner("deployed-owner", folders.path());
    let (agent, _, ui) = owner_with_stand_ins("deployed-owner", bin.path()).await;
    let (status, created) = ui
        .call(
            "POST",
            "/api/workers",
            json!({ "name": "deployed-helper", "providers": ["codex"] }),
        )
        .await;
    assert_eq!(status, 200, "{created}");
    let helper = Profile::open("deployed-helper").unwrap();
    let release = helper.dir.join(RELEASE_DIR);
    std::fs::create_dir_all(&release).unwrap();
    let pin = Pin {
        agent: "fin-analyst".into(),
        version: "1.2.0".into(),
        manifest_sha256: "ab".repeat(32),
        state: DeployState::Running,
        budgets: Default::default(),
    };
    std::fs::write(release.join(PIN_FILE), serde_json::to_vec(&pin).unwrap()).unwrap();

    let before = saved(&helper);
    for (body, fields) in [
        (json!({ "role": "Mine" }), "role"),
        (json!({ "providers": [] }), "providers"),
        (json!({ "folders": ["desk"] }), "folders"),
        (json!({ "mcp": [] }), "mcp"),
        (json!({ "skills": [] }), "skills"),
        (json!({ "memory": { "context": ["glossary"] } }), "memory"),
        (
            json!({ "role": null, "folders": [], "workiq": true, "start_with_owner": true }),
            "role, folders",
        ),
    ] {
        let (status, refused) = ui.call("PATCH", "/api/workers/deployed-helper", body).await;
        assert_eq!(status, 400, "{refused}");
        let why = "Set by release 1.2.0 of factory agent fin-analyst: change them there";
        assert_eq!(refused["error"], format!("{fields}: {why}"));
        assert!(saved(&helper) == before, "changed though refused: {fields}");
    }
    // Its models have a route of their own, also to use its owner's again.
    let provider = helper.config.providers[0];
    let models = "/api/workers/deployed-helper/models";
    for body in [
        json!({ "provider": provider, "allowed": ["another-model"] }),
        json!({ "provider": provider, "inherit": true }),
    ] {
        let (status, refused) = ui.call("PUT", models, body).await;
        assert_eq!(status, 400, "{refused}");
        let why = "models: Set by release 1.2.0 of factory agent fin-analyst: change them there";
        assert_eq!(refused["error"], why);
        assert!(
            saved(&helper) == before,
            "its models changed though refused"
        );
    }

    let (status, edited) = ui
        .call(
            "PATCH",
            "/api/workers/deployed-helper",
            json!({ "workiq": true, "start_with_owner": true }),
        )
        .await;
    assert_eq!(status, 200, "{edited}");
    assert_eq!(edited["workiq"], true);
    assert_eq!(edited["start_with_owner"], true);

    // Its Work IQ stays on under a server its release gives it, and the rest still changes.
    let share = json!({
        "name": "desk", "path": folders.path().join("desk"), "max_access": Access::ReadOnly,
        "mcp": { "workiq": { "workiq": true } },
    });
    helper
        .update_shares(|mine| {
            mine.shares.push(serde_json::from_value(share)?);
            Ok(())
        })
        .unwrap();
    let before = saved(&helper);
    let path = "/api/workers/deployed-helper";
    let (status, refused) = ui.call("PATCH", path, json!({ "workiq": false })).await;
    assert_eq!(status, 400, "{refused}");
    let error = refused["error"].as_str().unwrap();
    assert!(error.starts_with("mcp, workiq: "), "{error}");
    assert!(saved(&helper) == before, "changed though refused: workiq");
    let body = json!({ "start_with_owner": false });
    let (status, edited) = ui.call("PATCH", path, body).await;
    assert_eq!(status, 200, "{edited}");
    assert_eq!(edited["start_with_owner"], false);

    // A release that can't be read still sets them.
    std::fs::write(release.join(PIN_FILE), "{").unwrap();
    let before = saved(&helper);
    let role = json!({ "role": "Mine" });
    let inherit = json!({ "provider": provider, "inherit": true });
    for (method, path, body, field) in [
        ("PATCH", "/api/workers/deployed-helper", role, "role"),
        ("PUT", models, inherit, "models"),
    ] {
        let (status, refused) = ui.call(method, path, body).await;
        assert_eq!(status, 400, "{refused}");
        let error = refused["error"].as_str().unwrap();
        let why = format!("{field}: the factory release it runs can't be read");
        assert!(error.starts_with(&why), "{error}");
        assert!(saved(&helper) == before, "changed though refused: {field}");
    }
    agent.shutdown().await;
}

/// The answer says `applies_on_start` only when the worker runs and reads what changed when it
/// starts: not for its Work IQ use, a folder taken off or its start with its owner, which hold
/// at once, nor for a worker that is stopped.
#[tokio::test]
async fn an_edit_says_when_a_running_worker_reads_it_only_at_its_next_start() {
    let bin = tempfile::tempdir().unwrap();
    let folders = tempfile::tempdir().unwrap();
    editing_owner("running-owner", folders.path());
    let (agent, supervisor, ui) = owner_with_stand_ins("running-owner", bin.path()).await;
    create_and_start(&ui, "running-helper").await;
    let edit = |body: Value| {
        let ui = &ui;
        async move {
            let (status, edited) = ui
                .call("PATCH", "/api/workers/running-helper", body.clone())
                .await;
            assert_eq!(status, 200, "{body}: {edited}");
            edited
        }
    };
    for (body, on_start) in [
        (json!({ "role": "Reviews" }), true),
        (json!({ "role": "Reviews" }), false),
        (json!({ "providers": ["codex"] }), true),
        (json!({ "folders": ["desk"] }), true),
        (json!({ "folders": [] }), false),
        (json!({ "memory": { "context": ["glossary"] } }), true),
        (json!({ "workiq": true }), false),
        (json!({ "start_with_owner": true }), false),
        (json!({ "start_with_owner": false, "role": null }), true),
    ] {
        let edited = edit(body.clone()).await;
        assert_eq!(edited["process"]["state"], "running", "{edited}");
        let says = if on_start { json!(true) } else { Value::Null };
        assert_eq!(edited["applies_on_start"], says, "{body}");
    }
    let fed = edits_in_feed(&ui, "running-helper").await;
    let later = " (some of it applies when it next starts)";
    let marked = fed.iter().filter(|line| line.ends_with(later)).count();
    assert_eq!((fed.len(), marked), (8, 5), "{fed:?}");

    assert!(supervisor.stop("running-helper").await);
    let edited = edit(json!({ "role": "Reviews" })).await;
    assert_eq!(edited["applies_on_start"], Value::Null, "{edited}");
    agent.shutdown().await;
}

/// A worker whose role, folders and memory change stays the same worker: its key, squads,
/// place on its owner's allowlist and its own allowlist stay. A folder that stays keeps its
/// settings and MCP servers, and its owner may give it tasks in exactly the folders it has.
#[tokio::test]
async fn an_edited_worker_keeps_its_key_squads_allowlists_and_folder_settings() {
    let bin = tempfile::tempdir().unwrap();
    let folders = tempfile::tempdir().unwrap();
    editing_owner("keeping-owner", folders.path());
    let (agent, _, ui) = owner_with_stand_ins("keeping-owner", bin.path()).await;
    let spec = json!({ "name": "keeping-helper", "folders": ["desk"] });
    let (status, created) = ui.call("POST", "/api/workers", spec).await;
    assert_eq!(status, 200, "{created}");
    let squad = json!({ "name": "keepers", "members": ["keeping-helper"] });
    let (status, squad) = ui.call("POST", "/api/squads", squad).await;
    assert_eq!(status, 200, "{squad}");

    let helper = Profile::open("keeping-helper").unwrap();
    helper
        .update_shares(|mine| {
            let desk = mine.shares.iter_mut().find(|s| s.name == "desk").unwrap();
            desk.mcp = serde_json::from_value(json!({ "tickets": { "command": "tickets" } }))?;
            desk.task_limit = std::num::NonZeroU32::new(3);
            Ok(())
        })
        .unwrap();
    helper
        .update_trust(|trust| {
            let boss = trust.peers.iter_mut().find(|p| p.own).unwrap();
            boss.tasks_per_hour = 7;
            let mut friend = boss.clone();
            friend.name = "keeping-friend".into();
            friend.id = SecretKey::generate().public();
            friend.own = false;
            trust.allow(friend);
            Ok(())
        })
        .unwrap();
    let as_json = |peer: &TrustedPeer| serde_json::to_value(peer).unwrap();
    let desk = || {
        let shares = Profile::open("keeping-helper").unwrap().shares().unwrap();
        serde_json::to_value(shares.get("desk").unwrap()).unwrap()
    };
    let allowed = |name: &str| {
        let trust = Profile::open("keeping-helper").unwrap().trust().unwrap();
        trust.get_by_name(name).unwrap().clone()
    };
    let on_owners = || as_json(agent.trusted().get_by_name("keeping-helper").unwrap());
    let key = helper.identity().unwrap().public();
    let (desk_was, on_owners_was) = (desk(), on_owners());
    let (boss, friend) = (allowed("keeping-owner"), allowed("keeping-friend"));

    for (folders, granted, access) in [
        (
            json!(["lab", "desk"]),
            vec!["data", "desk", "lab"],
            Access::WorkspaceWrite,
        ),
        (json!(["desk"]), vec!["data", "desk"], Access::ReadOnly),
    ] {
        let body = json!({
            "role": format!("Works in {} folders", granted.len()), "folders": folders,
            "memory": { "context": ["glossary"], "retention_days": granted.len() },
        });
        let (status, edited) = ui.call("PATCH", "/api/workers/keeping-helper", body).await;
        assert_eq!(status, 200, "{edited}");
        assert_eq!(edited["squads"], json!(["keepers"]));
        let now = Profile::open("keeping-helper").unwrap();
        assert_eq!(now.identity().unwrap().public(), key);
        assert_eq!(desk(), desk_was);
        let mut expected = boss.clone();
        expected.shares = granted.into_iter().map(str::to_owned).collect();
        expected.access = access;
        assert_eq!(as_json(&allowed("keeping-owner")), as_json(&expected));
        assert_eq!(as_json(&allowed("keeping-friend")), as_json(&friend));
        assert_eq!(on_owners(), on_owners_was);
    }
    agent.shutdown().await;
}

/// Has `owner`'s folder `folder` offer just the MCP servers `servers`.
fn offer(owner: &Profile, folder: &str, servers: Value) {
    owner
        .update_shares(|mine| {
            let share = mine.shares.iter_mut().find(|s| s.name == folder).unwrap();
            share.mcp = serde_json::from_value(servers)?;
            Ok(())
        })
        .unwrap();
}

/// An [`editing_owner`] whose folders offer MCP servers. `desk` offers three tools of
/// `tickets`, all of `wiki`'s, Work IQ with changes and `idle`, which is paused; `lab` offers
/// one tool of `tickets`, and Work IQ for reading.
fn offering_owner(name: &str, folders: &Path) -> Profile {
    editing_owner(name, folders);
    let owner = Profile::open(name).unwrap();
    let tickets = |tools: Value| {
        let env = json!({ "TICKETS_KEY": "hush-hush" });
        json!({ "command": "ticket-server", "env": env, "tools": tools })
    };
    offer(
        &owner,
        "desk",
        json!({
            "tickets": tickets(json!(["read", "comment", "close"])),
            "wiki": { "command": "wiki-server" },
            "idle": { "command": "idle-server", "paused": true },
            "workiq": { "workiq": true, "changes": true },
        }),
    );
    offer(
        &owner,
        "lab",
        json!({ "tickets": tickets(json!(["read"])), "workiq": { "workiq": true } }),
    );
    owner
}

/// The MCP servers saved for `folder` of profile `name`.
fn servers_of(name: &str, folder: &str) -> BTreeMap<String, McpServer> {
    let shares = Profile::open(name).unwrap().shares().unwrap();
    shares.get(folder).unwrap().mcp.clone()
}

/// Worker `name` once `body` changed it.
async fn edited(ui: &Ui, name: &str, body: Value) -> Value {
    let path = format!("/api/workers/{name}");
    let (status, edited) = ui.call("PATCH", &path, body.clone()).await;
    assert_eq!(status, 200, "{body}: {edited}");
    edited
}

/// A worker has no MCP server until it is given one, and then just that one, in that folder,
/// with the tools it is given and otherwise as its owner's folder offers it. An edit that
/// leaves `mcp` out keeps its servers, one that sends it replaces them all, and an empty list
/// takes them away. The answer has them in the form they are sent in.
#[tokio::test]
async fn a_worker_gets_only_the_servers_and_tools_it_is_given_in_each_folder() {
    let bin = tempfile::tempdir().unwrap();
    let folders = tempfile::tempdir().unwrap();
    let owner = offering_owner("giving-owner", folders.path());
    let (agent, _, ui) = owner_with_stand_ins("giving-owner", bin.path()).await;
    let one_tool = |tool: &str| json!([{ "folder": "desk", "server": "tickets", "tools": [tool] }]);
    for spec in [
        json!({ "name": "giving-bare", "folders": ["desk", "lab"] }),
        json!({
            "name": "giving-helper", "folders": ["desk", "lab"], "mcp": one_tool("comment"),
        }),
    ] {
        let (status, created) = ui.call("POST", "/api/workers", spec).await;
        assert_eq!(status, 200, "{created}");
    }
    let none = BTreeMap::new();
    assert_eq!(servers_of("giving-bare", "desk"), none);
    assert_eq!(servers_of("giving-bare", "lab"), none);

    let offered = servers_of("giving-owner", "desk");
    // As its owner's folder `folder` has `server`, marked as given from there.
    let from = |folder: &str, server: &McpServer| McpServer {
        given_from: Some(folder.to_owned()),
        ..server.clone()
    };
    let with_tool = |tool: &str| {
        let mut tickets = from("desk", &offered["tickets"]);
        tickets.tools = vec![tool.to_owned()];
        BTreeMap::from([("tickets".to_owned(), tickets)])
    };
    assert_eq!(servers_of("giving-helper", "desk"), with_tool("comment"));
    assert_eq!(servers_of("giving-helper", "lab"), none);

    let worker = edited(&ui, "giving-helper", json!({ "mcp": one_tool("read") })).await;
    assert_eq!(servers_of("giving-helper", "desk"), with_tool("read"));
    assert_eq!(servers_of("giving-helper", "lab"), none);
    let shown = json!([
        { "folder": "desk", "server": "tickets", "tools": ["read"], "changes": false },
    ]);
    assert_eq!(worker["mcp"], shown);
    // What it answers can be sent back as it is, and changes nothing.
    edited(&ui, "giving-helper", json!({ "mcp": shown })).await;
    let worker = edited(&ui, "giving-helper", json!({ "role": "Reviews" })).await;
    assert_eq!(worker["mcp"], shown, "left out, so kept");
    assert_eq!(servers_of("giving-helper", "desk"), with_tool("read"));

    let body = json!({ "mcp": [
        { "folder": "lab", "server": "tickets" },
        { "folder": "desk", "server": "tickets", "tools": ["read", "read"] },
        { "folder": "desk", "server": "wiki" },
    ] });
    let worker = edited(&ui, "giving-helper", body).await;
    assert_eq!(
        worker["mcp"],
        json!([
            { "folder": "desk", "server": "tickets", "tools": ["read"], "changes": false },
            { "folder": "desk", "server": "wiki", "changes": false },
            { "folder": "lab", "server": "tickets", "tools": ["read"], "changes": false },
        ])
    );
    let desk = servers_of("giving-helper", "desk");
    assert_eq!(desk["wiki"], from("desk", &offered["wiki"]));
    let in_lab = from("lab", &servers_of("giving-owner", "lab")["tickets"]);
    assert_eq!(servers_of("giving-helper", "lab")["tickets"], in_lab);

    // A folder's servers go with it, and don't come back with it.
    edited(&ui, "giving-helper", json!({ "folders": ["desk"] })).await;
    let both = json!({ "folders": ["desk", "lab"] });
    edited(&ui, "giving-helper", both).await;
    assert_eq!(servers_of("giving-helper", "desk"), desk);
    assert_eq!(servers_of("giving-helper", "lab"), none);

    let to_lab = json!([{ "folder": "lab", "server": "tickets" }]);
    let body = json!({ "folders": ["lab"], "mcp": to_lab });
    edited(&ui, "giving-helper", body).await;
    assert_eq!(servers_of("giving-helper", "lab")["tickets"], in_lab);
    // Sent again once its owner set the server up otherwise, it is given as it is now.
    let moved = json!({ "tickets": { "command": "new-ticket-server", "tools": ["read"] } });
    offer(&owner, "lab", moved);
    edited(&ui, "giving-helper", json!({ "role": "Reviews" })).await;
    assert_eq!(servers_of("giving-helper", "lab")["tickets"], in_lab);
    edited(&ui, "giving-helper", json!({ "mcp": to_lab })).await;
    assert_eq!(
        servers_of("giving-helper", "lab")["tickets"],
        from("lab", &servers_of("giving-owner", "lab")["tickets"])
    );

    let worker = edited(&ui, "giving-helper", json!({ "mcp": [] })).await;
    assert_eq!(worker["mcp"], json!([]));
    assert_eq!(worker["folders"], json!(["lab"]));
    assert_eq!(servers_of("giving-helper", "lab"), none);

    assert_eq!(
        json!(edits_in_audit(&ui, "giving-helper", "giving-owner").await),
        json!([
            ["MCP server tickets in desk set to read"],
            [r#"role set to "Reviews""#],
            [
                "MCP server wiki given in desk: all its tools",
                "MCP server tickets given in lab: read",
            ],
            ["folder lab removed"],
            ["folder lab added"],
            [
                "folder desk removed",
                "MCP server tickets given in lab: read",
            ],
            ["MCP server tickets in lab set up as you offer it"],
            ["MCP server tickets taken away in lab"],
        ])
    );
    agent.shutdown().await;
}

/// Keeps the MCP servers each task it runs is given.
#[derive(Default)]
struct Given(Mutex<Vec<BTreeMap<String, McpServer>>>);

#[async_trait]
impl Executor for Given {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> anyhow::Result<Ran> {
        self.0.lock().unwrap().push(ctx.mcp.clone());
        Ok(Ran::new("done", task.model.clone()))
    }
}

/// [`Given`], whose tasks that say "hold" keep their slots until they are let go.
struct Holding {
    given: Given,
    go: tokio::sync::Semaphore,
}

#[async_trait]
impl Executor for Holding {
    fn providers(&self) -> Vec<Provider> {
        self.given.providers()
    }

    async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> anyhow::Result<Ran> {
        if task.prompt == "hold" {
            self.go.acquire().await?.forget();
            return Ok(Ran::new("held", None));
        }
        self.given.execute(task, ctx).await
    }
}

/// A task that waits for a slot gets what its owner's folder offers once it has one, not what it
/// offered when the task came: a tool taken off meanwhile is gone, and a server that is paused,
/// or no longer names the task's peer, has it refused before anything of it runs.
#[tokio::test]
async fn a_queued_task_of_a_worker_gets_only_what_is_still_offered_when_it_starts() {
    let bin = tempfile::tempdir().unwrap();
    let folders = tempfile::tempdir().unwrap();
    let owner = offering_owner("queueing-owner", folders.path());
    let offering = |tools: &[&str], paused: bool, peers: &[&str]| {
        let tickets = json!({
            "command": "ticket-server", "access": "read-only",
            "tools": tools, "paused": paused, "peers": peers,
        });
        offer(&owner, "desk", json!({ "tickets": tickets }));
    };
    let whole = || offering(&["read", "close"], false, &["bob-laptop"]);
    whole();
    let (agent, _, ui) = owner_with_stand_ins("queueing-owner", bin.path()).await;
    let spec = json!({
        "name": "queueing-helper", "folders": ["desk"],
        "mcp": [{ "folder": "desk", "server": "tickets" }],
    });
    let (status, created) = ui.call("POST", "/api/workers", spec).await;
    assert_eq!(status, 200, "{created}");
    let helper = Profile::open("queueing-helper").unwrap();
    let bob_key = SecretKey::generate();
    let boss = helper.trust().unwrap().peers[0].clone();
    let mut bob_there = boss.clone();
    bob_there.name = "bob-laptop".into();
    bob_there.id = bob_key.public();
    bob_there.addrs.clear();
    bob_there.own = false;
    for profile in [&helper, &owner] {
        profile
            .update_trust(|trust| {
                trust.allow(bob_there.clone());
                Ok(())
            })
            .unwrap();
    }

    let model = Arc::new(Holding {
        given: Given::default(),
        go: tokio::sync::Semaphore::new(0),
    });
    let local = |name: &str, key: SecretKey| {
        let mut config = AgentConfig::new(name, key);
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config
    };
    let mut config = local("queueing-helper", helper.identity().unwrap());
    config.trust = helper.trust().unwrap();
    config.shares = helper.shares().unwrap();
    config.executor = Some(model.clone());
    config.worktrees_dir = helper.worktrees_dir();
    config.owner = helper.config.owner.clone();
    config.owner_id = Some(agent.id());
    config.offers_profile = Some(helper);
    let (worker, _) = Agent::bind(config).await.unwrap();
    let mut knows = boss;
    knows.name = "queueing-helper".into();
    knows.id = worker.id();
    knows.addrs.clear();
    let mut config = local("bob-laptop", bob_key);
    config.trust.allow(knows);
    let (bob, _) = Agent::bind(config).await.unwrap();
    for peer in [&agent, &bob] {
        peer.connect(worker.addr()).await.unwrap();
        until("the worker connects", || {
            peer.peers().iter().any(|p| p.id == worker.id())
        })
        .await;
    }
    // What becomes of a task of `peer` that asks for the server and waits while `change` is made.
    let queued = async |peer: &Agent, change: &dyn Fn()| {
        let send = |prompt: &str, mcp: &[&str]| {
            let mut task = LlmTask::new(Provider::Copilot, prompt).in_share("desk");
            task.mcp = mcp.iter().map(|&server| server.to_owned()).collect();
            peer.send_task(worker.id(), task, None).unwrap()
        };
        let load = |running: u32, queued: u32| {
            peer.peers().iter().any(|p| {
                let at = |load: proofkin::agent::PeerLoad| {
                    (load.running, load.queued) == (running, queued)
                };
                p.id == worker.id() && p.load.is_some_and(at)
            })
        };
        whole();
        let holds = [send("hold", &[]), send("hold", &[])];
        until("both slots are taken", || load(2, 0)).await;
        let waits = send("Close ticket 7.", &["tickets"]);
        until("the task waits", || load(2, 1)).await;
        change();
        model.go.add_permits(holds.len());
        for hold in holds {
            assert!(hold.finish(|_| {}).await.unwrap().ok);
        }
        let done = waits.finish(|_| {}).await.unwrap();
        until("the slots are free", || load(0, 0)).await;
        let given = model.given.0.lock().unwrap().pop();
        assert_eq!((done.ok, done.refused), (given.is_some(), given.is_none()));
        given
            .map(|given| given["tickets"].tools.clone())
            .ok_or(done.output)
    };

    let both = Ok(vec!["read".to_owned(), "close".to_owned()]);
    assert_eq!(queued(&bob, &|| {}).await, both);
    let narrowed = || offering(&["read"], false, &["bob-laptop"]);
    assert_eq!(queued(&agent, &narrowed).await, Ok(vec!["read".to_owned()]));
    let paused = || offering(&["read", "close"], true, &["bob-laptop"]);
    let why = queued(&agent, &paused).await.unwrap_err();
    assert!(why.contains("isn't offered now by its owner's"), "{why}");
    let unnamed = || offering(&["read", "close"], false, &[]);
    let why = queued(&bob, &unnamed).await.unwrap_err();
    assert!(why.contains("doesn't name bob-laptop now"), "{why}");
    bob.shutdown().await;
    worker.shutdown().await;
    agent.shutdown().await;
}

/// A worker's next task gets no more of a server than its owner's folder offers then: a tool
/// taken off is gone, and a server that is paused, whose plugin is off, that is removed or whose
/// folder isn't shared is refused, and `GET /api/workers` says so each time. What is offered
/// again works again. A server its owner set up on the worker itself isn't held to the offer.
#[tokio::test]
async fn a_workers_next_task_gets_only_what_its_owners_folder_still_offers() {
    let bin = tempfile::tempdir().unwrap();
    let folders = tempfile::tempdir().unwrap();
    let owner = offering_owner("holding-owner", folders.path());
    let tickets = |tools: &[&str], more: Value| {
        let mut server = json!({
            "command": "ticket-server", "tools": tools, "access": "read-only",
        });
        let more = more.as_object().unwrap().clone();
        server.as_object_mut().unwrap().extend(more);
        json!({ "tickets": server })
    };
    let whole = tickets(&["read", "comment", "close"], json!({}));
    offer(&owner, "desk", whole.clone());
    let (agent, _, ui) = owner_with_stand_ins("holding-owner", bin.path()).await;
    let spec = json!({
        "name": "holding-helper", "folders": ["desk"],
        "mcp": [{ "folder": "desk", "server": "tickets", "tools": ["read", "close"] }],
    });
    let (status, created) = ui.call("POST", "/api/workers", spec).await;
    assert_eq!(status, 200, "{created}");
    let helper = Profile::open("holding-helper").unwrap();
    helper
        .update_shares(|mine| {
            let notes = json!({ "command": "notes-server", "access": "read-only" });
            mine.add_mcp("desk", "notes", serde_json::from_value(notes)?)
        })
        .unwrap();

    let model = Arc::new(Given::default());
    let mut config = AgentConfig::new("holding-helper", helper.identity().unwrap());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.trust = helper.trust().unwrap();
    config.shares = helper.shares().unwrap();
    config.executor = Some(model.clone());
    config.worktrees_dir = helper.worktrees_dir();
    config.owner = helper.config.owner.clone();
    config.owner_id = Some(agent.id());
    config.offers_profile = Some(helper);
    let (worker, _) = Agent::bind(config).await.unwrap();
    agent.connect(worker.addr()).await.unwrap();
    until("the worker connects", || {
        agent.peers().iter().any(|peer| peer.id == worker.id())
    })
    .await;
    // The tools of `server` its next task gets, or why it is refused.
    let next = async |server: &str| {
        let mut task = LlmTask::new(Provider::Copilot, "Close ticket 7.").in_share("desk");
        task.mcp = vec![server.to_owned()];
        let done = agent.delegate_verified(worker.id(), task).await.unwrap();
        if done.ok {
            let given = model.0.lock().unwrap().pop().unwrap();
            Ok(given[server].tools.clone())
        } else {
            assert!(done.refused, "{done:?}");
            assert!(model.0.lock().unwrap().is_empty(), "refused, so not run");
            Err(done.output)
        }
    };
    let gone = |all: bool, tools: &[&str]| {
        json!([{
            "folder": "desk", "server": "tickets", "all": all, "tools": tools, "changes": false,
        }])
    };
    let told = async || edited(&ui, "holding-helper", json!({})).await["mcp_gone"].clone();
    let both = Ok(vec!["read".to_owned(), "close".to_owned()]);

    assert_eq!(next("tickets").await, both);
    assert_eq!(told().await, json!([]));
    offer(&owner, "desk", tickets(&["read", "comment"], json!({})));
    assert_eq!(next("tickets").await, Ok(vec!["read".to_owned()]));
    let narrowed = gone(false, &["close"]);
    assert_eq!(told().await, narrowed);
    let listed = |w: &Value| w["mcp_gone"] == narrowed;
    ui.until("holding-helper", "what it goes without", listed)
        .await;
    for off in [
        tickets(&["comment"], json!({})),
        tickets(&["read", "close"], json!({ "paused": true })),
        tickets(&["read", "close"], json!({ "plugin_off": true })),
        json!({}),
    ] {
        offer(&owner, "desk", off.clone());
        let why = next("tickets").await.unwrap_err();
        assert!(
            why.contains("isn't offered now by its owner's folder 'desk'"),
            "{off}: {why}"
        );
        assert_eq!(told().await, gone(true, &[]), "{off}");
        assert_eq!(next("notes").await, Ok(vec![]), "{off}");
    }
    offer(&owner, "desk", whole);
    assert_eq!(next("tickets").await, both, "offered again");
    assert_eq!(told().await, json!([]));
    owner
        .update_shares(|mine| {
            mine.shares.retain(|share| share.name != "desk");
            Ok(())
        })
        .unwrap();
    assert!(next("tickets").await.is_err());
    assert_eq!(told().await, gone(true, &[]));
    assert_eq!(next("notes").await, Ok(vec![]));
    worker.shutdown().await;
    agent.shutdown().await;
}

/// A worker given all of Work IQ's tools, none of them listed, goes without those its owner's
/// folder stops offering, and `mcp_gone` names them. One given every tool of a server whose tools
/// only the server knows has none to name.
#[tokio::test]
async fn a_worker_given_every_work_iq_tool_is_told_which_of_them_are_gone() {
    use proofkin::workiq::changes::TOOLS;
    use proofkin::workiq::gateway::DEFAULT_TOOLS;

    let bin = tempfile::tempdir().unwrap();
    let folders = tempfile::tempdir().unwrap();
    let owner = offering_owner("every-owner", folders.path());
    let (agent, _, ui) = owner_with_stand_ins("every-owner", bin.path()).await;
    let spec = json!({
        "name": "every-helper", "folders": ["desk"], "workiq": true,
        "mcp": [
            { "folder": "desk", "server": "wiki" },
            { "folder": "desk", "server": "workiq", "changes": true },
        ],
    });
    let (status, created) = ui.call("POST", "/api/workers", spec).await;
    assert_eq!(status, 200, "{created}");
    assert_eq!(
        servers_of("every-helper", "desk")["workiq"].tools,
        Vec::<String>::new()
    );
    let worker = edited(&ui, "every-helper", json!({})).await;
    assert_eq!(worker["mcp_gone"], json!([]));

    offer(
        &owner,
        "desk",
        json!({
            "wiki": { "command": "wiki-server", "tools": ["search"] },
            "workiq": { "workiq": true, "changes": true, "tools": ["ask"] },
        }),
    );
    let lost: Vec<&str> = DEFAULT_TOOLS
        .into_iter()
        .chain(TOOLS)
        .filter(|tool| *tool != "ask")
        .collect();
    let worker = edited(&ui, "every-helper", json!({})).await;
    assert_eq!(
        worker["mcp_gone"],
        json!([{
            "folder": "desk", "server": "workiq", "all": false, "tools": lost, "changes": false,
        }])
    );
    agent.shutdown().await;
}

/// Another person's peer uses a server a worker was given only while the owner's folder lets it
/// too: by its name, by a squad of the owner's it is in, or as the owner's own on their allowlist.
/// The names the worker's copy of the offer keeps don't do. A peer that only the worker knows, as
/// its owner's own, isn't held to those names.
#[tokio::test]
async fn a_peer_its_owner_no_longer_names_cant_use_a_workers_server() {
    let bin = tempfile::tempdir().unwrap();
    let folders = tempfile::tempdir().unwrap();
    let owner = offering_owner("naming-owner", folders.path());
    let naming = |peers: Value| {
        let tickets = json!({
            "command": "ticket-server", "access": "read-only", "peers": peers,
        });
        offer(&owner, "desk", json!({ "tickets": tickets }));
    };
    naming(json!(["bob-laptop"]));
    let (agent, _, ui) = owner_with_stand_ins("naming-owner", bin.path()).await;
    let spec = json!({
        "name": "naming-helper", "folders": ["desk"],
        "mcp": [{ "folder": "desk", "server": "tickets" }],
    });
    let (status, created) = ui.call("POST", "/api/workers", spec).await;
    assert_eq!(status, 200, "{created}");
    let helper = Profile::open("naming-helper").unwrap();
    let copy = || servers_of("naming-helper", "desk")["tickets"].peers.clone();
    assert_eq!(copy(), ["bob-laptop"]);

    let (bob_key, tablet_key) = (SecretKey::generate(), SecretKey::generate());
    let bob_id = bob_key.public();
    helper
        .update_trust(|trust| {
            let boss = trust.peers.iter().find(|p| p.own).unwrap().clone();
            for (name, key, own) in [
                ("bob-laptop", &bob_key, false),
                ("my-tablet", &tablet_key, true),
            ] {
                let mut peer = boss.clone();
                peer.name = name.into();
                peer.id = key.public();
                peer.addrs.clear();
                peer.own = own;
                trust.allow(peer);
            }
            Ok(())
        })
        .unwrap();
    let mut bob_there = helper.trust().unwrap().get(&bob_id).unwrap().clone();
    bob_there.can_delegate = false;
    owner
        .update_trust(|trust| {
            trust.allow(bob_there);
            Ok(())
        })
        .unwrap();

    let model = Arc::new(Given::default());
    let local = |name: &str, key: SecretKey| {
        let mut config = AgentConfig::new(name, key);
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config
    };
    let mut config = local("naming-helper", helper.identity().unwrap());
    config.trust = helper.trust().unwrap();
    config.shares = helper.shares().unwrap();
    config.executor = Some(model.clone());
    config.worktrees_dir = helper.worktrees_dir();
    config.owner = helper.config.owner.clone();
    config.owner_id = Some(agent.id());
    config.offers_profile = Some(helper.clone());
    let (worker, _) = Agent::bind(config).await.unwrap();
    let mut knows = helper
        .trust()
        .unwrap()
        .peers
        .iter()
        .find(|p| p.own)
        .unwrap()
        .clone();
    knows.name = "naming-helper".into();
    knows.id = worker.id();
    knows.addrs.clear();
    let mut peers = Vec::new();
    for (name, key) in [("bob-laptop", bob_key), ("my-tablet", tablet_key)] {
        let mut config = local(name, key);
        config.trust.allow(knows.clone());
        let (peer, _) = Agent::bind(config).await.unwrap();
        peer.connect(worker.addr()).await.unwrap();
        until("the worker connects", || {
            peer.peers().iter().any(|p| p.id == worker.id())
        })
        .await;
        peers.push(peer);
    }
    let (bob, tablet) = (&peers[0], &peers[1]);
    // Why a task of `peer` that asks for the server is refused, if it is.
    let refusal = async |peer: &Agent| {
        let mut task = LlmTask::new(Provider::Copilot, "Close ticket 7.").in_share("desk");
        task.mcp = vec!["tickets".to_owned()];
        let done = peer.delegate_verified(worker.id(), task).await.unwrap();
        assert_eq!(done.ok, !done.refused, "{done:?}");
        (!done.ok).then_some(done.output)
    };
    let not_named = "folder 'desk' doesn't name bob-laptop now";

    assert_eq!(refusal(bob).await, None);
    naming(json!([]));
    let why = refusal(bob).await.expect("no longer named");
    assert!(why.contains(not_named), "{why}");
    assert_eq!(copy(), ["bob-laptop"], "the worker's copy still names it");
    assert_eq!(refusal(tablet).await, None, "its owner's own");

    let squad = |members: &[&str]| {
        let mut squads = SquadStore::default();
        let members = members.iter().map(|&m| m.to_owned()).collect();
        squads.set("reviewers", members).unwrap();
        squads.save(&owner.squads_path()).unwrap();
    };
    naming(json!(["#reviewers"]));
    squad(&["bob-laptop"]);
    assert_eq!(refusal(bob).await, None, "in a squad it names");
    squad(&["carol-pc"]);
    let why = refusal(bob).await.expect("no longer in the squad");
    assert!(why.contains(not_named), "{why}");

    let mark = |own: bool| {
        owner
            .update_trust(|trust| {
                trust.set_own(&bob_id, own);
                Ok(())
            })
            .unwrap();
    };
    mark(true);
    assert_eq!(refusal(bob).await, None, "now its owner's own");
    mark(false);
    assert!(refusal(bob).await.is_some());
    for peer in peers {
        peer.shutdown().await;
    }
    worker.shutdown().await;
    agent.shutdown().await;
}

/// A server, a tool or changes that a worker can't have are refused when it is created and when
/// it is edited, naming the field: no worker is made, and one there keeps every file as it was.
/// So is Work IQ's server for a worker that wouldn't use its owner's Work IQ sign-in, whichever
/// of the two is asked for.
#[tokio::test]
async fn servers_a_worker_cant_have_are_refused_on_create_and_edit_and_change_nothing() {
    let bin = tempfile::tempdir().unwrap();
    let folders = tempfile::tempdir().unwrap();
    let mut owner = offering_owner("strict-owner", folders.path());
    let (agent, _, ui) = owner_with_stand_ins("strict-owner", bin.path()).await;
    let read = json!({ "folder": "desk", "server": "tickets", "tools": ["read"] });
    let workiq = json!({ "folder": "desk", "server": "workiq" });
    for spec in [
        json!({
            "name": "strict-helper", "folders": ["desk", "lab"], "workiq": true,
            "mcp": [read, workiq],
        }),
        json!({ "name": "strict-plain", "folders": ["desk", "lab"], "mcp": [read] }),
    ] {
        let (status, created) = ui.call("POST", "/api/workers", spec).await;
        assert_eq!(status, 200, "{created}");
    }
    let helper = Profile::open("strict-helper").unwrap();
    let plain = Profile::open("strict-plain").unwrap();
    let before = (saved(&helper), saved(&plain));
    let new = helper.dir.parent().unwrap().join("strict-new");
    let refused = async |method: &str, path: &str, body: Value, field: &str, why: &str| {
        let (status, refused) = ui.call(method, path, body.clone()).await;
        assert_eq!(status, 400, "{method} {body}: {refused}");
        let error = refused["error"].as_str().unwrap();
        assert!(
            error.starts_with(field) && error.contains(why),
            "{method} {body}: {error}"
        );
        let now = (saved(&helper), saved(&plain));
        assert!(now == before, "changed though refused: {error}");
        assert!(!new.exists(), "created though refused: {error}");
    };
    let to_create = |workiq: bool, mcp: &Value| {
        json!({
            "name": "strict-new", "folders": ["desk", "lab"], "workiq": workiq, "mcp": mcp,
        })
    };
    let (all, edit_helper, edit_plain) = (
        "/api/workers",
        "/api/workers/strict-helper",
        "/api/workers/strict-plain",
    );

    for (bad, why) in [
        (
            json!({ "folder": "gone", "server": "tickets" }),
            "'gone' isn't one of the worker's folders",
        ),
        (
            json!({ "folder": "data", "server": "workiq" }),
            "'data' isn't one of the worker's folders",
        ),
        (
            json!({ "folder": "desk", "server": "calendar" }),
            "your folder 'desk' offers no MCP server 'calendar' now",
        ),
        (
            json!({ "folder": "desk", "server": "idle" }),
            "your folder 'desk' offers no MCP server 'idle' now",
        ),
        (
            json!({ "folder": "lab", "server": "tickets", "tools": ["read", "comment"] }),
            "your folder 'lab' doesn't offer the tool 'comment' of 'tickets'",
        ),
        (
            json!({ "folder": "desk", "server": "wiki", "tools": ["*"] }),
            "your folder 'desk' doesn't offer the tool '*' of 'wiki'",
        ),
        (
            json!({ "folder": "desk", "server": "wiki", "tools": [] }),
            "leave tools out for all it offers",
        ),
        (
            json!({ "folder": "desk", "server": "wiki", "changes": true }),
            "changes is only for Work IQ's server",
        ),
        (
            json!({ "folder": "lab", "server": "workiq", "changes": true }),
            "your folder 'lab' offers Work IQ only for reading, so changes can't be true",
        ),
        (
            json!({ "folder": "lab", "server": "workiq", "tools": ["create_entity"] }),
            "your folder 'lab' doesn't offer the tool 'create_entity' of 'workiq'",
        ),
        (
            json!({ "folder": "desk", "server": "workiq", "tools": ["ask", "create_entity"] }),
            "'create_entity' of 'workiq' in 'desk' changes Microsoft 365: set changes to true",
        ),
        (read.clone(), "it lists 'tickets' of 'desk' twice"),
    ] {
        let mcp = json!([read, bad]);
        refused("POST", all, to_create(true, &mcp), "mcp: ", why).await;
        let body = json!({ "role": "Reviews", "mcp": mcp });
        refused("PATCH", edit_helper, body, "mcp: ", why).await;
    }

    let both = "mcp, workiq: ";
    let why = "a folder's Work IQ server needs \"Uses your Work IQ sign-in\"";
    let with_workiq = json!([read, workiq]);
    refused("POST", all, to_create(false, &with_workiq), both, why).await;
    let left_out = json!({ "name": "strict-new", "folders": ["desk"], "mcp": with_workiq });
    refused("POST", all, left_out, both, why).await;
    for (path, body) in [
        (edit_helper, json!({ "role": "Reviews", "workiq": false })),
        (
            edit_helper,
            json!({ "workiq": false, "mcp": [{ "folder": "lab", "server": "workiq" }] }),
        ),
        (edit_plain, json!({ "mcp": with_workiq })),
    ] {
        refused("PATCH", path, body, both, why).await;
    }

    owner.config.workiq = None;
    owner.save().unwrap();
    let signed_out = "isn't signed in to Work IQ";
    let body = to_create(true, &json!([]));
    refused("POST", all, body, "workiq: ", signed_out).await;
    let body = to_create(false, &with_workiq);
    refused("POST", all, body, "mcp: ", signed_out).await;
    let body = json!({ "mcp": with_workiq });
    refused("PATCH", edit_helper, body, "mcp: ", signed_out).await;
    let body = json!({ "workiq": true });
    refused("PATCH", edit_plain, body, "workiq: ", signed_out).await;

    owner
        .update_shares(|mine| mine.remove("lab").map(|_| ()))
        .unwrap();
    let body = json!({ "mcp": [{ "folder": "lab", "server": "tickets" }] });
    let why = "you share no folder 'lab'";
    refused("PATCH", edit_plain, body, "mcp: ", why).await;

    for name in ["strict-helper", "strict-plain"] {
        let audited = edits_in_audit(&ui, name, "strict-owner").await;
        assert!(audited.is_empty(), "{audited:?}");
    }
    // Both given up at once is fine, also signed out.
    let body = json!({ "workiq": false, "mcp": [read] });
    let worker = edited(&ui, "strict-helper", body).await;
    assert_eq!(worker["workiq"], false);
    assert_eq!(worker["mcp"].as_array().unwrap().len(), 1, "{worker}");
    agent.shutdown().await;
}

/// Work IQ's server is given for reading, without its change tools, unless `changes` is asked
/// for where the folder offers them. Leaving `changes` out of a later list takes them away.
#[tokio::test]
async fn a_worker_gets_work_iqs_server_for_reading_unless_changes_is_asked() {
    use proofkin::workiq::changes::TOOLS;

    let bin = tempfile::tempdir().unwrap();
    let folders = tempfile::tempdir().unwrap();
    let owner = offering_owner("reading-owner", folders.path());
    let (agent, _, ui) = owner_with_stand_ins("reading-owner", bin.path()).await;
    let ask = |more: Value| {
        let mut ask = json!({ "folder": "desk", "server": "workiq" });
        ask.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        json!([ask])
    };
    let spec = json!({
        "name": "reading-helper", "folders": ["desk"], "workiq": true, "mcp": ask(json!({})),
    });
    let (status, created) = ui.call("POST", "/api/workers", spec).await;
    assert_eq!(status, 200, "{created}");
    let has = || servers_of("reading-helper", "desk")["workiq"].clone();
    let change_tools = |server: &McpServer| {
        let tools = server.known_tools();
        TOOLS
            .iter()
            .filter(|t| tools.contains(&t.to_string()))
            .count()
    };
    assert!(!has().changes);
    assert_eq!(change_tools(&has()), 0);

    for (more, changes, count) in [
        (json!({ "changes": true }), true, TOOLS.len()),
        (json!({}), false, 0),
        (
            json!({ "changes": true, "tools": ["ask", "create_entity"] }),
            true,
            1,
        ),
        (json!({ "tools": ["ask"] }), false, 0),
    ] {
        let worker = edited(&ui, "reading-helper", json!({ "mcp": ask(more.clone()) })).await;
        assert_eq!(worker["mcp"][0]["changes"], changes, "{more}");
        assert_eq!(has().changes, changes, "{more}");
        assert_eq!(change_tools(&has()), count, "{more}");
    }

    // The folder lists its tools, some of which change things.
    let listing = |tools: Value| {
        let workiq = json!({ "workiq": true, "changes": true, "tools": tools });
        offer(&owner, "desk", json!({ "workiq": workiq }));
    };
    listing(json!(["fetch", "create_entity"]));
    edited(&ui, "reading-helper", json!({ "mcp": ask(json!({})) })).await;
    assert_eq!((has().tools, has().changes), (vec!["fetch".into()], false));
    // With only such tools there is nothing to read with, which mustn't become every tool.
    listing(json!(["create_entity"]));
    let was = has();
    let body = json!({ "mcp": ask(json!({})) });
    let (status, refused) = ui.call("PATCH", "/api/workers/reading-helper", body).await;
    assert_eq!(status, 400, "{refused}");
    let error = refused["error"].as_str().unwrap();
    assert!(
        error.starts_with("mcp: ") && error.contains("set changes to true"),
        "{error}"
    );
    assert_eq!(has(), was);
    let changing = json!({ "mcp": ask(json!({ "changes": true })) });
    edited(&ui, "reading-helper", changing).await;
    let tools = vec!["create_entity".to_owned()];
    assert_eq!((has().tools, has().changes), (tools, true));

    let audited = edits_in_audit(&ui, "reading-helper", "reading-owner").await;
    assert_eq!(
        audited[..2],
        [
            json!(["MCP server workiq in desk set to all its tools, with changes"]),
            json!(["MCP server workiq in desk set to all its tools, only for reading"]),
        ]
    );
    agent.shutdown().await;
}

/// `GET /api/workers` says what the page needs to offer them: the MCP servers each of the
/// owner's folders offers now and their tools, whether Work IQ's offers changes there, and
/// whether Work IQ is signed in. A server's command and secrets stay in the profile.
#[tokio::test]
async fn the_workers_list_says_what_each_folder_offers_and_if_work_iq_is_signed_in() {
    use proofkin::workiq::changes::TOOLS;
    use proofkin::workiq::gateway::DEFAULT_TOOLS;

    let bin = tempfile::tempdir().unwrap();
    let folders = tempfile::tempdir().unwrap();
    let mut owner = offering_owner("offers-owner", folders.path());
    // Signed in, so the list doesn't ask the GitHub CLI for accounts.
    owner.config.copilot = Some(proofkin::profile::CopilotAuth::Token {
        host: "github.com".into(),
    });
    owner.save().unwrap();
    let (agent, _, ui) = owner_with_stand_ins("offers-owner", bin.path()).await;
    let spec = json!({
        "name": "offers-helper", "folders": ["desk"],
        "mcp": [{ "folder": "desk", "server": "tickets" }],
    });
    let (status, created) = ui.call("POST", "/api/workers", spec).await;
    assert_eq!(status, 200, "{created}");

    let current = "/api/workers?accounts=true";
    let (status, list) = ui.call("GET", current, Value::Null).await;
    assert_eq!(status, 200, "{list}");
    assert_eq!(list["workiq"], true);
    let offers: BTreeMap<&str, &Value> = list["folders"]
        .as_array()
        .unwrap()
        .iter()
        .map(|folder| (folder["name"].as_str().unwrap(), &folder["mcp"]))
        .collect();
    let tickets = |tools: Value| json!({ "server": "tickets", "tools": tools, "workiq": false, "changes": false });
    let every: Vec<&str> = DEFAULT_TOOLS.into_iter().chain(TOOLS).collect();
    assert_eq!(
        *offers["desk"],
        json!([
            tickets(json!(["read", "comment", "close"])),
            { "server": "wiki", "tools": [], "workiq": false, "changes": false },
            { "server": "workiq", "tools": every, "workiq": true, "changes": true },
        ])
    );
    assert_eq!(
        *offers["lab"],
        json!([
            tickets(json!(["read"])),
            { "server": "workiq", "tools": DEFAULT_TOOLS, "workiq": true, "changes": false },
        ])
    );
    assert_eq!(*offers["gone"], json!([]));
    let text = list.to_string();
    assert!(
        text.contains("offers-helper") && !text.contains("hush-hush"),
        "{text}"
    );
    assert!(!text.contains("ticket-server"), "{text}");

    owner.config.workiq = None;
    owner.save().unwrap();
    let (_, list) = ui.call("GET", current, Value::Null).await;
    assert_eq!(list["workiq"], false);
    agent.shutdown().await;
}

/// Has `owner` keep skill `name`, which says `text`.
fn keep_skill(owner: &Profile, name: &str, text: &str) {
    let skill = format!("---\nname: {name}\ndescription: For the tests\n---\n{text}\n");
    owner.skills().add(name, &skill).unwrap();
}

/// A running worker's every task has the text of the skills its owner gave it, with its role, and
/// of no other skill of its owner's. Its next task, with no restart, follows an edit of them and
/// what its owner changed in one, and runs without one its owner deleted.
#[tokio::test]
async fn a_workers_next_task_follows_the_skills_it_has_as_its_owner_has_them_then() {
    let (ui, agent, supervisor, _bridge) = codex_worker_page("skilled-owner").await;
    let owner = Profile::open("skilled-owner").unwrap();
    keep_skill(&owner, "short-words", "Use short words.");
    keep_skill(&owner, "tone", "Be kind.");
    keep_skill(&owner, "songs", "Sing each answer.");
    let spec = json!({
        "name": "skilled-helper", "role": "Editor", "providers": ["codex"],
        "start_with_owner": true, "skills": ["short-words"],
    });
    let (status, created) = ui.call("POST", "/api/workers", spec).await;
    assert_eq!(status, 200, "{created}");
    ui.until("skilled-helper", "online", is_online).await;
    let peer = agent.peers()[0].id;
    let prompt = async || {
        let task = LlmTask::new(Provider::Codex, "Fix the title");
        tokio::time::timeout(wait(), agent.delegate(peer, task))
            .await
            .unwrap()
            .unwrap()
    };
    let with = |skills: &str| {
        let role = "You are working as: Editor. Act in that role.\n\nTask:\nFix the title\n";
        format!("codex|read-only|true|{skills}{role}")
    };

    let short = "\n### Skill: short-words\nUse short words.\n";
    let given = |skills: &str| with(&format!("Follow these instructions:\n{skills}\n---\n"));
    let got = prompt().await;
    assert!(got.starts_with(&given(short)), "{got}");

    let both = json!({ "skills": ["short-words", "tone"] });
    let worker = edited(&ui, "skilled-helper", both).await;
    assert!(worker["applies_on_start"].is_null(), "{worker}");
    let got = prompt().await;
    let tone = "\n### Skill: tone\nBe kind.\n";
    assert!(got.starts_with(&given(&format!("{short}{tone}"))), "{got}");

    keep_skill(&owner, "tone", "Be brief.");
    let got = prompt().await;
    let tone = "\n### Skill: tone\nBe brief.\n";
    assert!(got.starts_with(&given(&format!("{short}{tone}"))), "{got}");

    assert!(owner.skills().remove("tone").unwrap());
    let got = prompt().await;
    assert!(got.starts_with(&given(short)), "{got}");

    edited(&ui, "skilled-helper", json!({ "skills": [] })).await;
    let got = prompt().await;
    assert!(got.starts_with(&with("")), "{got}");
    supervisor.stop_all().await;
    agent.shutdown().await;
}

/// A task of a worker follows only the skills whose sharing reaches the peer that asked for it, by
/// the owner's allowlist and squads: not by what the worker's own allowlist calls that peer. Its
/// activity names those left out, and no more of them. The owner's task, and one of a peer of the
/// owner's own, follow them all.
#[tokio::test]
async fn a_workers_task_follows_only_the_skills_shared_with_the_peer_that_asked_for_it() {
    use proofkin::knowledge::scope::Scope;

    let (ui, agent, _, bridge) = codex_worker_page("sharing-owner").await;
    let owner = Profile::open("sharing-owner").unwrap();
    let peers = |peers: &[&str], squads: &[&str]| {
        let names = |names: &[&str]| names.iter().map(|&n| n.to_owned()).collect();
        Scope::Peers {
            peers: names(peers),
            squads: names(squads),
        }
    };
    let all = ["for-own", "for-bob", "for-squad", "for-all"];
    let text = |name: &str| format!("Words of {name}.");
    for (name, scope) in [
        ("for-own", Scope::Own),
        ("for-bob", peers(&["bob-laptop"], &[])),
        ("for-squad", peers(&[], &["reviewers"])),
        ("for-all", Scope::Any),
    ] {
        keep_skill(&owner, name, &text(name));
        owner.skills().set_scope(name, scope).unwrap();
    }
    let spec = json!({ "name": "sharing-helper", "providers": ["codex"], "skills": all });
    let (status, created) = ui.call("POST", "/api/workers", spec).await;
    assert_eq!(status, 200, "{created}");
    let helper = Profile::open("sharing-helper").unwrap();
    std::fs::create_dir_all(helper.data_folder()).unwrap();

    // The worker calls a stranger by the name the owner has for another peer.
    let (bob_key, stranger_key, tablet_key) = (
        SecretKey::generate(),
        SecretKey::generate(),
        SecretKey::generate(),
    );
    let boss = helper.trust().unwrap().peers[0].clone();
    let known = |name: &str, key: &SecretKey, own: bool| {
        let mut peer = boss.clone();
        peer.name = name.into();
        peer.id = key.public();
        peer.addrs.clear();
        peer.own = own;
        peer
    };
    helper
        .update_trust(|trust| {
            trust.allow(known("visitor", &bob_key, false));
            trust.allow(known("bob-laptop", &stranger_key, false));
            trust.allow(known("my-tablet", &tablet_key, true));
            Ok(())
        })
        .unwrap();
    owner
        .update_trust(|trust| {
            trust.allow(known("bob-laptop", &bob_key, false));
            Ok(())
        })
        .unwrap();

    let executor = SdkExecutor::start(ExecutorConfig {
        providers: vec![Provider::Codex],
        bridge_script: bridge.path().join("index.mjs"),
        profile: helper.clone(),
    })
    .await
    .unwrap();
    let local = |name: &str, key: SecretKey| {
        let mut config = AgentConfig::new(name, key);
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config
    };
    let helper_key = helper.identity().unwrap();
    let mut config = local("sharing-helper", helper_key.clone());
    config.trust = helper.trust().unwrap();
    config.shares = helper.shares().unwrap();
    config.executor = Some(executor);
    config.worktrees_dir = helper.worktrees_dir();
    config.owner = helper.config.owner.clone();
    config.owner_id = Some(agent.id());
    config.offers_profile = Some(helper.clone());
    let (worker, _) = Agent::bind(config).await.unwrap();
    let mut asking = vec![agent];
    for (name, key) in [
        ("bob-laptop", bob_key),
        ("stranger", stranger_key),
        ("my-tablet", tablet_key),
    ] {
        let mut config = local(name, key);
        config
            .trust
            .allow(known("sharing-helper", &helper_key, false));
        asking.push(Agent::bind(config).await.unwrap().0);
    }
    for peer in &asking {
        peer.connect(worker.addr()).await.unwrap();
        until("the worker connects", || {
            peer.peers().iter().any(|p| p.id == worker.id())
        })
        .await;
    }
    let [boss, bob, stranger, tablet] = asking.as_slice() else {
        unreachable!()
    };

    // The skills a task of `peer` follows; its activity names each of the others.
    let follows = async |peer: &Agent| {
        let task = LlmTask::new(Provider::Codex, "Fix the title");
        let mut activity = String::new();
        let done = peer
            .send_task(worker.id(), task, None)
            .unwrap()
            .keeping_logs()
            .finish(|progress| activity.push_str(&serde_json::to_string(&progress).unwrap()));
        let done = tokio::time::timeout(wait(), done).await.unwrap().unwrap();
        assert!(done.ok, "{done:?}");
        assert!(done.output.contains("Fix the title"), "{}", done.output);
        assert!(!activity.contains("Words of"), "{activity}");
        let (has, left_out): (Vec<_>, Vec<_>) = all
            .into_iter()
            .partition(|name| done.output.contains(&text(name)));
        for name in &has {
            assert!(!activity.contains(name), "{name}: {activity}");
        }
        for name in left_out {
            let said = format!("runs without skill '{name}'");
            assert!(activity.contains(&said), "{said}: {activity}");
            assert!(!done.output.contains(name), "{name}: {}", done.output);
        }
        has
    };

    assert_eq!(follows(boss).await, all, "its owner");
    assert_eq!(follows(tablet).await, all, "its owner's own");
    assert_eq!(follows(bob).await, ["for-bob", "for-all"]);
    assert_eq!(follows(stranger).await, ["for-all"]);

    let mut squads = SquadStore::default();
    squads
        .set("reviewers", vec!["bob-laptop".to_owned()])
        .unwrap();
    squads.save(&owner.squads_path()).unwrap();
    assert_eq!(follows(bob).await, ["for-bob", "for-squad", "for-all"]);
    assert_eq!(follows(stranger).await, ["for-all"]);

    for peer in asking {
        peer.shutdown().await;
    }
    worker.shutdown().await;
}

/// The API takes and gives a worker's skills as a list of names. Left out, a new worker has none
/// and an edit keeps them; an empty list takes them away. One its owner deleted, or made private,
/// is in `skills_gone` instead until an edit sends `skills`, and doesn't get another edit refused.
#[tokio::test]
async fn a_workers_skills_are_given_kept_and_cleared_and_name_those_its_owner_deleted() {
    use proofkin::knowledge::scope::Scope;

    let bin = tempfile::tempdir().unwrap();
    let folders = tempfile::tempdir().unwrap();
    editing_owner("skills-owner", folders.path());
    let owner = Profile::open("skills-owner").unwrap();
    for name in ["short-words", "tone", "songs"] {
        keep_skill(&owner, name, "Do it.");
    }
    let (agent, _, ui) = owner_with_stand_ins("skills-owner", bin.path()).await;
    for spec in [
        json!({ "name": "skills-bare" }),
        json!({ "name": "skills-helper", "skills": ["tone", " tone "] }),
    ] {
        let (status, created) = ui.call("POST", "/api/workers", spec).await;
        assert_eq!(status, 200, "{created}");
    }
    let skills = |w: &Value| (w["skills"].clone(), w["skills_gone"].clone());
    let shown = async |name: &str| {
        let list = "/api/workers?accounts=true";
        let (_, list) = ui.call("GET", list, Value::Null).await;
        let workers = list["workers"].as_array().unwrap();
        skills(workers.iter().find(|w| w["name"] == name).unwrap())
    };
    assert_eq!(shown("skills-bare").await, (json!([]), json!([])));
    assert_eq!(shown("skills-helper").await, (json!(["tone"]), json!([])));

    let all = json!(["songs", "tone", "short-words", "code-review"]);
    let worker = edited(&ui, "skills-helper", json!({ "skills": all })).await;
    assert_eq!(skills(&worker), (all.clone(), json!([])));
    let role = json!({ "role": "Reviews" });
    let worker = edited(&ui, "skills-helper", role).await;
    assert_eq!(skills(&worker), (all, json!([])), "left out, so kept");

    owner.skills().remove("tone").unwrap();
    owner.skills().set_scope("songs", Scope::Private).unwrap();
    let left = (
        json!(["short-words", "code-review"]),
        json!(["songs", "tone"]),
    );
    assert_eq!(shown("skills-helper").await, left);
    let worker = edited(&ui, "skills-helper", json!({ "role": null })).await;
    assert_eq!(skills(&worker), left, "not refused for the deleted one");
    let body = json!({ "skills": ["short-words"] });
    let worker = edited(&ui, "skills-helper", body).await;
    assert_eq!(skills(&worker), (json!(["short-words"]), json!([])));
    let worker = edited(&ui, "skills-helper", json!({ "skills": [] })).await;
    assert_eq!(skills(&worker), (json!([]), json!([])));

    assert_eq!(
        json!(edits_in_audit(&ui, "skills-helper", "skills-owner").await),
        json!([
            ["skills set to songs, tone, short-words, code-review"],
            [r#"role set to "Reviews""#],
            ["role cleared"],
            ["skills set to short-words"],
            ["skills set to none"],
        ])
    );
    agent.shutdown().await;
}

/// A skill its owner doesn't have, or keeps private, is refused when a worker is created and when
/// it is edited, naming the field and the skill: no worker is made, and one there keeps every
/// file as it was.
#[tokio::test]
async fn a_skill_its_owner_cant_give_a_worker_is_refused_by_name_and_changes_nothing() {
    use proofkin::knowledge::scope::Scope;

    let bin = tempfile::tempdir().unwrap();
    let folders = tempfile::tempdir().unwrap();
    editing_owner("unskilled-owner", folders.path());
    let owner = Profile::open("unskilled-owner").unwrap();
    for name in ["tone", "diary"] {
        keep_skill(&owner, name, "Do it.");
    }
    owner.skills().set_scope("diary", Scope::Private).unwrap();
    let (agent, _, ui) = owner_with_stand_ins("unskilled-owner", bin.path()).await;
    let spec = json!({ "name": "unskilled-helper", "skills": ["tone"] });
    let (status, created) = ui.call("POST", "/api/workers", spec).await;
    assert_eq!(status, 200, "{created}");
    let helper = Profile::open("unskilled-helper").unwrap();
    // A skill of the worker's own isn't one its owner has.
    keep_skill(&helper, "its-own", "Do it.");
    let before = saved(&helper);

    for (bad, why) in [
        ("nope", "skills: you have no skill 'nope'"),
        ("its-own", "skills: you have no skill 'its-own'"),
        ("../tone", "skills: you have no skill '../tone'"),
        (
            "diary",
            "skills: your skill 'diary' is private: change its sharing to give it to a worker",
        ),
    ] {
        let new = json!({ "name": "unskilled-new", "skills": ["tone", bad] });
        let (status, refused) = ui.call("POST", "/api/workers", new).await;
        assert_eq!((status, &refused["error"]), (400, &json!(why)));
        assert!(!helper.dir.with_file_name("unskilled-new").exists());
        let body = json!({ "role": "Reviews", "skills": ["tone", bad] });
        let path = "/api/workers/unskilled-helper";
        let (status, refused) = ui.call("PATCH", path, body).await;
        assert_eq!((status, &refused["error"]), (400, &json!(why)));
        assert!(saved(&helper) == before, "changed though refused: {why}");
    }
    agent.shutdown().await;
}

/// A worker given one tool of a server, a skill and Work IQ together has just those, of all its
/// owner has: when it is created with them, and when an edit gives it others.
#[tokio::test]
async fn a_worker_given_a_tool_a_skill_and_work_iq_together_gets_only_those() {
    let bin = tempfile::tempdir().unwrap();
    let folders = tempfile::tempdir().unwrap();
    let owner = offering_owner("together-owner", folders.path());
    keep_skill(&owner, "short-words", "Use short words.");
    keep_skill(&owner, "tone", "Be kind.");
    let (agent, _, ui) = owner_with_stand_ins("together-owner", bin.path()).await;
    let asks = |tool: &str, skill: &str| {
        json!({
            "folders": ["desk", "lab"], "workiq": true, "skills": [skill],
            "mcp": [{ "folder": "desk", "server": "tickets", "tools": [tool] }],
        })
    };
    let has_only = |tool: &str, skill: &str, text: &str| {
        let helper = Profile::open("together-helper").unwrap();
        assert!(helper.config.workiq_from_owner);
        let desk = servers_of("together-helper", "desk");
        assert_eq!(desk.keys().collect::<Vec<_>>(), ["tickets"]);
        assert_eq!(desk["tickets"].tools, [tool]);
        assert_eq!(servers_of("together-helper", "lab"), BTreeMap::new());
        assert_eq!(
            workers::instructions(&helper, None).unwrap().unwrap(),
            format!("\n### Skill: {skill}\n{text}\n")
        );
    };

    let mut spec = asks("read", "tone");
    spec["name"] = json!("together-helper");
    let (status, created) = ui.call("POST", "/api/workers", spec).await;
    assert_eq!(status, 200, "{created}");
    has_only("read", "tone", "Be kind.");

    edited(
        &ui,
        "together-helper",
        json!({ "workiq": false, "skills": [], "mcp": [] }),
    )
    .await;
    let body = asks("comment", "short-words");
    let worker = edited(&ui, "together-helper", body).await;
    has_only("comment", "short-words", "Use short words.");
    assert_eq!(worker["workiq"], true);
    assert_eq!(worker["skills"], json!(["short-words"]));
    assert_eq!(
        worker["mcp"],
        json!([
            { "folder": "desk", "server": "tickets", "tools": ["comment"], "changes": false },
        ])
    );
    agent.shutdown().await;
}

/// `owner`'s agent, what it says, and a supervisor that runs its workers with `exe` and
/// waits `waits` before it acts on its own.
async fn supervising(
    owner: &str,
    exe: PathBuf,
    waits: Waits,
) -> (Agent, UnboundedReceiver<Event>, Arc<Supervisor>) {
    shared_home();
    let me = Profile::open(owner).unwrap();
    me.save().unwrap();
    let mut config = AgentConfig::new(owner, me.identity().unwrap());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let (agent, events) = Agent::bind(config).await.unwrap();
    let launch = Launch {
        exe,
        network: Network::Local,
        ip: Some([127, 0, 0, 1].into()),
        bridge: None,
    };
    let supervisor = Supervisor::with_waits(me, agent.clone(), launch, waits);
    (agent, events, supervisor)
}

/// A new digital worker `name` of `agent`'s owner, which starts with it, and its key. It
/// knows its owner's key, but not where its agent is.
fn worker_starting_with(agent: &Agent, name: &str) -> (Profile, EndpointId) {
    let created = workers::create(
        &Profile::open(agent.name()).unwrap(),
        EndpointAddr::new(agent.id()),
        &agent.trusted(),
        &WorkerSpec {
            name: name.to_owned(),
            start_with_owner: true,
            ..WorkerSpec::default()
        },
    )
    .unwrap();
    agent.allow(created.entry);
    (created.worker, created.id)
}

/// Runs agent `name` as one does by hand; with `peer`, a ticket, it connects to that agent.
fn run_by_hand(name: &str, peer: Option<String>, input: Stdio) -> tokio::process::Child {
    run_by_hand_with(name, peer, input, &[])
}

/// [`run_by_hand`], with the environment variables `envs` set.
fn run_by_hand_with(
    name: &str,
    peer: Option<String>,
    input: Stdio,
    envs: &[(&str, &str)],
) -> tokio::process::Child {
    let mut command = tokio::process::Command::new(EXE);
    command.args([
        "--name",
        name,
        "--network",
        "local",
        "--listen",
        "127.0.0.1:0",
    ]);
    if let Some(ticket) = peer {
        command.arg("--peer").arg(ticket);
    }
    command
        .envs(envs.iter().copied())
        .stdin(input)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap()
}

/// Waits until `done` holds.
async fn until(what: &str, mut done: impl FnMut() -> bool) {
    tokio::time::timeout(wait(), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("still waiting until {what}"));
}

/// The first thing an agent says about `about` (see [`Event::PeerControl`]): whether it
/// warns, and its words.
async fn reported(events: &mut UnboundedReceiver<Event>, about: &str) -> (bool, String) {
    tokio::time::timeout(wait(), async {
        loop {
            match events.recv().await {
                Some(Event::PeerControl { warn, text }) if text.contains(about) => {
                    break (warn, text);
                }
                Some(_) => {}
                None => panic!("the agent stopped before it said anything about {about}"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the agent said nothing about {about}"))
}

/// A digital worker its owner's agent started stops once that agent ends, even killed
/// before it could stop it: the worker's input, which that agent held, closes.
#[tokio::test]
async fn a_digital_worker_stops_once_its_owners_agent_is_killed() {
    shared_home();
    let boss = Profile::open("warden").unwrap();
    boss.save().unwrap();
    let created = workers::create(
        &boss,
        EndpointAddr::new(boss.identity().unwrap().public()),
        &boss.trust().unwrap(),
        &WorkerSpec {
            name: "inmate".to_owned(),
            start_with_owner: true,
            ..WorkerSpec::default()
        },
    )
    .unwrap();
    boss.update_trust(|trust| {
        trust.allow(created.entry);
        Ok(())
    })
    .unwrap();
    let mut owner = run_by_hand("warden", None, Stdio::piped());
    until("warden's agent starts inmate", || {
        assert!(owner.try_wait().unwrap().is_none(), "warden's agent ended");
        created.worker.is_running()
    })
    .await;
    owner.kill().await.unwrap();
    until("inmate stops", || !created.worker.is_running()).await;
}

#[tokio::test]
async fn a_digital_worker_started_by_hand_keeps_running_without_input() {
    shared_home();
    let owner = Profile::open("caretaker").unwrap();
    owner.save().unwrap();
    let worker = owner.create_digital_worker("freelancer", None).unwrap();
    // A worker run by its owner's agent would end itself this long after its input closed
    // (30 s outside tests).
    let grace = Duration::from_millis(500);
    let mut outside = run_by_hand_with(
        &worker.name,
        None,
        Stdio::null(),
        &[("PROOFKIN_TEST_INPUT_CLOSED_GRACE_MS", "500")],
    );
    until("freelancer starts", || {
        assert!(outside.try_wait().unwrap().is_none(), "freelancer ended");
        worker.is_running()
    })
    .await;
    let exited = tokio::time::timeout(grace + Duration::from_secs(1), outside.wait()).await;
    assert!(exited.is_err(), "freelancer exited: {exited:?}");
    outside.kill().await.unwrap();
}

/// A worker that starts with its owner, found running outside its owner's agent and not
/// connected to it, is ended there once its time to connect is over, and started here,
/// where it runs supervised.
#[tokio::test]
async fn a_worker_found_running_outside_unconnected_is_ended_there_and_started_here() {
    let waits = Waits {
        to_connect: Duration::from_secs(3),
        ..Waits::default()
    };
    let (agent, mut events, supervisor) = supervising("overseer", EXE.into(), waits).await;
    let (stray, id) = worker_starting_with(&agent, "stray");
    let mut outside = run_by_hand("stray", None, Stdio::piped());
    let pid = outside.id().unwrap();
    until("stray runs outside", || {
        assert!(outside.try_wait().unwrap().is_none(), "stray ended");
        stray.instance_process().is_some_and(|p| p.pid == pid)
    })
    .await;
    let asked = std::time::Instant::now();
    let started = supervisor.start_all();
    let [(name, Err(refused))] = started.as_slice() else {
        panic!("{started:?}");
    };
    assert_eq!(name, "stray");
    let refused = format!("{refused:#}");
    assert!(
        refused.contains("unless it connects to this agent within 3 s"),
        "{refused}"
    );
    let (warn, said) = reported(&mut events, "Digital worker stray").await;
    assert!(warn, "{said}");
    assert!(
        said.ends_with("didn't connect to it within 3 s: it was ended there and runs here now"),
        "{said}"
    );
    assert!(
        asked.elapsed() >= Duration::from_secs(3),
        "it had 3 s to connect"
    );
    assert!(
        !outside.wait().await.unwrap().success(),
        "it was ended there"
    );
    assert!(matches!(
        supervisor.process(&stray),
        Process::Running { .. }
    ));
    until("stray connects to overseer", || {
        agent.peers().iter().any(|peer| peer.id == id)
    })
    .await;
    supervisor.stop_all().await;
    agent.shutdown().await;
}

/// A worker that starts with its owner, found running outside its owner's agent but
/// connected to it, is left there.
#[tokio::test]
async fn a_worker_found_running_outside_and_connected_is_left_there() {
    let waits = Waits {
        to_connect: Duration::from_secs(2),
        ..Waits::default()
    };
    let (agent, mut events, supervisor) = supervising("patron", EXE.into(), waits).await;
    let (loyal, id) = worker_starting_with(&agent, "loyal");
    let ticket = Ticket {
        name: "patron".to_owned(),
        addr: agent.addr(),
    }
    .encode();
    let mut outside = run_by_hand("loyal", Some(ticket), Stdio::piped());
    until("loyal connects to patron", || {
        assert!(outside.try_wait().unwrap().is_none(), "loyal ended");
        agent.peers().iter().any(|peer| peer.id == id)
    })
    .await;
    let started = supervisor.start_all();
    let [(_, Err(refused))] = started.as_slice() else {
        panic!("{started:?}");
    };
    let refused = format!("{refused:#}");
    assert!(refused.contains("within 2 s"), "{refused}");
    let (warn, said) = reported(&mut events, "Digital worker loyal").await;
    assert!(!warn, "{said}");
    assert!(
        said.ends_with("runs outside this agent and is connected to it: it is left there"),
        "{said}"
    );
    // Its time to connect is over: it runs there still.
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(outside.try_wait().unwrap().is_none(), "it was left running");
    assert_eq!(supervisor.process(&loyal), Process::Elsewhere);
    let mut input = outside.stdin.take().unwrap();
    input.write_all(b"/quit\n").await.unwrap();
    drop(input);
    outside.wait().await.unwrap();
    supervisor.stop_all().await;
    agent.shutdown().await;
}

/// A worker that stops on its own starts again, after a wait that doubles with each stop
/// up to the longest, so one that keeps failing doesn't restart in a tight loop; stopping
/// it ends that.
#[tokio::test]
async fn a_worker_that_stops_on_its_own_starts_again_after_growing_waits_until_stopped() {
    let bin = tempfile::tempdir().unwrap();
    let failing = script(
        bin.path(),
        "failing",
        "@exit /b 3\r\n",
        "#!/bin/sh\nexit 3\n",
    );
    let ms = Duration::from_millis;
    let waits = Waits {
        restart: Retry {
            initial: ms(250),
            max: ms(1000),
            reset_after: Duration::from_secs(60),
        },
        ..Waits::default()
    };
    let (agent, _events, supervisor) = supervising("foreman", failing, waits).await;
    let (flaky, _) = worker_starting_with(&agent, "flaky");
    let mut changes = supervisor.subscribe();
    supervisor.start("flaky").unwrap();
    // Each stop on its own: when, its exit code, and when it starts again.
    let mut stops: Vec<(u128, Option<i32>, u128)> = Vec::new();
    tokio::time::timeout(wait(), async {
        while stops.len() < 4 {
            // A lag only skips names: look all the same.
            if changes.recv().await.is_ok_and(|name| name != "flaky") {
                continue;
            }
            if let Process::Exited {
                at_ms,
                code,
                restart_at_ms: Some(again),
                ..
            } = supervisor.process(&flaky)
                && stops.last().is_none_or(|&(last, ..)| last != at_ms)
            {
                stops.push((at_ms, code, again));
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("flaky didn't stop on its own 4 times: {stops:?}"));
    let waited: Vec<u128> = stops.iter().map(|&(at, _, again)| again - at).collect();
    assert_eq!(waited, [250, 500, 1000, 1000]);
    assert!(
        stops.iter().all(|&(_, code, _)| code == Some(3)),
        "{stops:?}"
    );
    // Each start again waited until it was due.
    for pair in stops.windows(2) {
        assert!(pair[1].0 >= pair[0].2, "{stops:?}");
    }
    assert!(
        supervisor.stop("flaky").await,
        "it was waiting to start again"
    );
    assert!(matches!(
        supervisor.process(&flaky),
        Process::Stopped { .. }
    ));
    // Past when it was due to start again (at most 1000 ms after it stopped), it hasn't.
    tokio::time::sleep(ms(1500)).await;
    assert!(matches!(
        supervisor.process(&flaky),
        Process::Stopped { .. }
    ));
    supervisor.stop_all().await;
    agent.shutdown().await;
}
