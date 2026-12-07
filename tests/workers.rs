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

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use common::wait;
use proofkin::plan::{Plan, SquadStore, StepState, run_plan};
use proofkin::service::Retry;
use proofkin::trust::{DEFAULT_TASKS_PER_HOUR, TrustedPeer};
use proofkin::ui::{self, UiInfo};
use proofkin::workers::{self, Launch, Process, Supervisor, Waits, WorkerSpec};
use proofkin::{
    Access, Agent, AgentConfig, EndpointAddr, EndpointId, Event, LlmTask, Network, Profile,
    Provider, SecretKey, Ticket,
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
