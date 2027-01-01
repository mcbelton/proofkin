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
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use common::wait;
use proofkin::mcp::{ArgRule, McpOrigin, McpServer};
use proofkin::plan::{Plan, SquadStore, StepState, run_plan};
use proofkin::service::Retry;
use proofkin::shares::{Share, ShareStore};
use proofkin::trust::{DEFAULT_TASKS_PER_HOUR, TrustedPeer};
use proofkin::ui::{self, UiInfo};
use proofkin::workers::follow::{self, Changed, Followed};
use proofkin::workers::{self, Launch, Process, Supervisor, Waits, WorkerSpec};
use proofkin::{
    Access, Agent, AgentConfig, EndpointAddr, EndpointId, Event, Executor, ExecutorConfig, LlmTask,
    Network, Profile, Provider, Ran, SdkExecutor, SecretKey, TaskContext, Ticket,
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::mpsc::UnboundedReceiver;

const EXE: &str = env!("CARGO_BIN_EXE_proofkin");

struct Ui {
    port: u16,
    token: String,
}

impl Ui {
    async fn call(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        self.try_call(method, path, body)
            .await
            .unwrap_or_else(|error| panic!("{method} {path}: {error}"))
    }

    /// [`Self::call`], for one that the web UI may not answer.
    async fn try_call(
        &self,
        method: &str,
        path: &str,
        body: Value,
    ) -> std::io::Result<(u16, Value)> {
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
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).await?;
        stream.write_all(req.as_bytes()).await?;
        let mut raw = String::new();
        stream.read_to_string(&mut raw).await?;
        let not_http = || std::io::Error::other(format!("not an HTTP response: {raw:?}"));
        let (head, body) = raw.split_once("\r\n\r\n").ok_or_else(not_http)?;
        let status = head.split(' ').nth(1).and_then(|s| s.parse().ok());
        let status = status.ok_or_else(not_http)?;
        Ok((status, serde_json::from_str(body).unwrap_or(Value::Null)))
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

/// The longest an ending of a test here gets. It outlasts the limits a stop has of its own
/// (`src/workers.rs`: 25 s in all, or 60 s for a worker that went offline), so what the stop
/// says it gave up on comes first, and is well below the 300 s at which nextest ends a test
/// without a word on what it waited for (issue #4663).
const ENDING: Duration = Duration::from_secs(90);

/// Waits for `ending`, the call `call` of `whose`. Once [`ENDING`] has passed it fails, naming
/// both and what `seen`, which only runs then, finds.
async fn end(
    whose: &str,
    call: &str,
    ending: impl Future<Output = ()>,
    seen: impl Future<Output = String>,
) {
    if tokio::time::timeout(ENDING, ending).await.is_err() {
        let (secs, seen) = (ENDING.as_secs(), seen.await);
        panic!("{whose}: {call} didn't end within {secs} s{seen}");
    }
}

/// Stops the workers of `agent`'s owner, within [`ENDING`]. Its failure says what `said` has of
/// what their stops gave up on. It doesn't look at their profiles, whose disk may be what is
/// stuck: the failure would then never come.
async fn stop_all(supervisor: &Supervisor, agent: &Agent, said: impl Said) {
    let whose = format!("the workers of {}", agent.name());
    let stops = supervisor.stop_all();
    end(&whose, "Supervisor::stop_all", stops, gave_up(said)).await;
}

/// Stops `agent`, within [`ENDING`].
async fn shutdown(agent: &Agent) {
    let whose = format!("agent {}", agent.name());
    let nothing = std::future::ready(String::new());
    end(&whose, "Agent::shutdown", agent.shutdown(), nothing).await;
}

/// What `said` has of what the stops of workers gave up on, for a failure's message, or why
/// that isn't known.
async fn gave_up(said: impl Said) -> String {
    match said.lines().await {
        Ok(mut lines) => {
            lines.retain(|line| line.starts_with("The stop of digital worker "));
            format!("; stops that gave up: {lines:?}")
        }
        Err(why) => format!("; stops that gave up: unknown, as {why}"),
    }
}

/// Where an owner's agent says what it does: its events, or the feed of the web UI that takes
/// them.
trait Said {
    /// What it said, or why that can't be read.
    async fn lines(self) -> Result<Vec<String>, String>;
}

impl Said for &mut UnboundedReceiver<Event> {
    async fn lines(self) -> Result<Vec<String>, String> {
        Ok(std::iter::from_fn(|| self.try_recv().ok())
            .filter_map(|event| match event {
                Event::PeerControl { text, .. } => Some(text),
                _ => None,
            })
            .collect())
    }
}

impl Said for &Ui {
    async fn lines(self) -> Result<Vec<String>, String> {
        let state = self.try_call("GET", "/api/state", Value::Null);
        let (status, state) = tokio::time::timeout(Duration::from_secs(10), state)
            .await
            .map_err(|_| "the web UI didn't answer within 10 s".to_owned())?
            .map_err(|error| format!("the web UI can't be asked: {error}"))?;
        let feed = state["feed"]
            .as_array()
            .ok_or_else(|| format!("the web UI answered {status} without its feed"))?;
        Ok(feed
            .iter()
            .filter_map(|line| line["text"].as_str())
            .map(str::to_owned)
            .collect())
    }
}

/// An ending that never comes fails, and its message names whose it was, the call it waited for
/// and what a stop said it gave up on.
#[tokio::test(start_paused = true)]
async fn an_ending_held_open_fails_and_names_what_it_waited_for() {
    let (says, mut events) = tokio::sync::mpsc::unbounded_channel();
    let on = "The stop of digital worker stuck gave up after 10 s waiting for its tasks to stop";
    for text in ["Digital worker stuck started", on] {
        let text = text.to_owned();
        says.send(Event::PeerControl { warn: true, text }).unwrap();
    }
    let held = tokio::spawn(async move {
        let never = std::future::pending();
        let seen = gave_up(&mut events);
        end("the workers of keeper", "Supervisor::stop_all", never, seen).await;
    });
    let failed = held.await.unwrap_err().into_panic();
    assert_eq!(
        *failed.downcast::<String>().unwrap(),
        format!(
            "the workers of keeper: Supervisor::stop_all didn't end within 90 s; stops that gave \
             up: [{on:?}]"
        )
    );
}

/// The web UI that has what the stops said may be gone too: the failure still names what it
/// waited for, and doesn't make up a stop.
#[tokio::test(start_paused = true)]
async fn an_ending_held_open_is_named_though_the_web_ui_is_gone() {
    let gone = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let ui = Ui {
        port: gone.local_addr().unwrap().port(),
        token: String::new(),
    };
    drop(gone);
    let held = tokio::spawn(async move {
        let never = std::future::pending();
        end(
            "the workers of keeper",
            "Supervisor::stop_all",
            never,
            gave_up(&ui),
        )
        .await;
    });
    let failed = held.await.unwrap_err().into_panic();
    let failed = *failed.downcast::<String>().unwrap();
    let named = "the workers of keeper: Supervisor::stop_all didn't end within 90 s; stops that \
                 gave up: unknown, as the web UI ";
    assert!(failed.starts_with(named), "{failed}");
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
    // Its workers serve: on a Windows machine that lacks them, each start would download the
    // real PowerShell 7 and Node.js.
    owner.config.bring_tools = Some(false);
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
    stop_all(&supervisor, &agent, &ui).await;
    shutdown(&agent).await;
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
    assert!(
        supervisor.start_all().await.is_empty(),
        "Offline is intentional"
    );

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
    stop_all(&supervisor, &agent, &ui).await;
    shutdown(&agent).await;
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
    stop_all(&supervisor, &agent, &ui).await;
    shutdown(&agent).await;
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
                    followed: Vec::new(),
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
        .await
        .into_iter()
        .map(|(name, r)| (name, r.is_ok()))
        .collect();
    assert_eq!(started, [("early".to_owned(), true)]);
    ui.until("early", "online", is_online).await;
    stop_all(&supervisor, &agent, &ui).await;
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
    shutdown(&agent).await;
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
    shutdown(&agent).await;
}

/// A worker whose instance lock is still held once it is stopped isn't deleted, and the
/// refusal says so; once it lets go, it is.
#[tokio::test]
async fn a_worker_whose_lock_stays_held_is_not_deleted_and_the_refusal_says_why() {
    let bin = tempfile::tempdir().unwrap();
    let (agent, _, ui) = owner_with_stand_ins("lead", bin.path()).await;
    let stuck = create_and_start(&ui, "stuck").await;
    let lock = stuck.lock_instance().unwrap();
    let (status, kept) = ui.call("DELETE", "/api/workers/stuck", Value::Null).await;
    assert_eq!(status, 409, "{kept}");
    let why = kept["error"].as_str().unwrap();
    assert!(
        why.contains("'stuck' isn't deleted, as its stop didn't finish")
            && why.contains("gave up on its profile's lock"),
        "{kept}"
    );
    assert!(stuck.dir.join("profile.json").is_file());
    assert!(agent.trusted().get_by_name("stuck").is_some());
    drop(lock);
    let (status, deleted) = ui.call("DELETE", "/api/workers/stuck", Value::Null).await;
    assert_eq!(status, 200, "{deleted}");
    assert!(!stuck.dir.exists());
    shutdown(&agent).await;
}

/// Another process may still hold the profile of a worker whose own process ended: its stop
/// says so, and the worker isn't started on that profile until it is let go.
#[tokio::test]
async fn a_worker_whose_stop_gave_up_on_its_lock_starts_again_only_once_the_lock_is_free() {
    let bin = tempfile::tempdir().unwrap();
    let (agent, supervisor, ui) = owner_with_stand_ins("holdout-owner", bin.path()).await;
    let holdout = create_and_start(&ui, "holdout").await;
    let lock = holdout.lock_instance().unwrap();
    let (status, stopped) = ui
        .call("POST", "/api/workers/holdout/stop", Value::Null)
        .await;
    assert_eq!(status, 409, "{stopped}");
    let why = stopped["error"].as_str().unwrap();
    assert!(
        why.contains("the stop of digital worker holdout gave up on its profile's lock"),
        "{why}"
    );
    let start = "/api/workers/holdout/start";
    let (status, refused) = ui.call("POST", start, Value::Null).await;
    assert_ne!(status, 200, "{refused}");
    assert_eq!(
        refused["error"],
        format!("'holdout' can't start again yet: {why}")
    );
    drop(lock);
    let (status, started) = ui.call("POST", start, Value::Null).await;
    assert_eq!(status, 200, "{started}");
    assert!(supervisor.stop("holdout").await.unwrap());
    shutdown(&agent).await;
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
    shutdown(&agent).await;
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
    shutdown(&agent).await;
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
    shutdown(&agent).await;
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
    shutdown(&agent).await;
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
            if at == "/folders" {
                let shares = edited["folder_shares"].as_array().unwrap();
                let names: Vec<&Value> = shares.iter().map(|f| &f["name"]).collect();
                assert_eq!(json!(names), edited["folders"]);
                assert!(shares.iter().all(|f| f["shared_by_owner"] == true));
                expected["folder_shares"] = edited["folder_shares"].clone();
            }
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
    shutdown(&agent).await;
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
    shutdown(&agent).await;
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
    shutdown(&agent).await;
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
    shutdown(&agent).await;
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
    shutdown(&agent).await;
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
    shutdown(&agent).await;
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
    shutdown(&agent).await;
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

    assert!(supervisor.stop("running-helper").await.unwrap());
    let edited = edit(json!({ "role": "Reviews" })).await;
    assert_eq!(edited["applies_on_start"], Value::Null, "{edited}");
    shutdown(&agent).await;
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
    shutdown(&agent).await;
}

/// A new digital worker `name` of `owner`, on its allowlist, with its folders `desk` and `lab`
/// (see [`editing_owner`]).
fn worker_in_folders(owner: &Profile, name: &str) -> Profile {
    let created = workers::create(
        owner,
        EndpointAddr::new(owner.identity().unwrap().public()),
        &owner.trust().unwrap(),
        &WorkerSpec {
            name: name.to_owned(),
            folders: vec!["desk".to_owned(), "lab".to_owned()],
            ..WorkerSpec::default()
        },
    )
    .unwrap();
    owner
        .update_trust(|trust| {
            trust.allow(created.entry);
            Ok(())
        })
        .unwrap();
    created.worker
}

/// Owner `name` with the folders of [`editing_owner`] in `folders`, and its new workers `names`.
fn owner_with_workers<const N: usize>(
    name: &str,
    folders: &Path,
    names: [&str; N],
) -> (Profile, [Profile; N]) {
    editing_owner(name, folders);
    let owner = Profile::open(name).unwrap();
    let made = names.map(|name| worker_in_folders(&owner, name));
    (owner, made)
}

/// `profile`'s shared folder `name`.
fn folder(profile: &Profile, name: &str) -> Option<Share> {
    profile.shares().unwrap().get(name).cloned()
}

fn folder_mut<'a>(shares: &'a mut ShareStore, name: &str) -> &'a mut Share {
    shares.shares.iter_mut().find(|s| s.name == name).unwrap()
}

/// Changes `profile`'s own shared folder `name`, and nothing else.
fn set_folder(profile: &Profile, name: &str, change: impl FnOnce(&mut Share)) {
    profile
        .update_shares(|shares| {
            change(folder_mut(shares, name));
            Ok(())
        })
        .unwrap();
}

/// Has `owner` change its folder `lab`, and says what that came to on its workers.
fn owner_changes_lab(owner: &Profile, change: impl FnOnce(&mut Share)) -> Followed {
    let changed = follow::update_shares(owner, |shares| {
        change(folder_mut(shares, "lab"));
        Ok(())
    });
    changed.unwrap().2
}

fn followed(worker: &Profile, folder: &str, changes: &[&str]) -> Changed {
    Changed {
        worker: worker.name.clone(),
        folder: folder.to_owned(),
        changes: changes.iter().map(|&c| c.to_owned()).collect(),
    }
}

fn server(command: &str, tools: &[&str]) -> McpServer {
    let mut server = McpServer::local(command.to_owned(), Vec::new());
    server.tools = tools.iter().map(|&t| t.to_owned()).collect();
    server
}

#[test]
fn a_folder_its_owner_stops_sharing_goes_from_the_workers_copy_alone() {
    let folders = tempfile::tempdir().unwrap();
    let (owner, [worker]) = owner_with_workers("gone-owner", folders.path(), ["gone-helper"]);
    let data = folder(&worker, "data");
    let desk = folder(&worker, "desk");
    let (_, _, told) =
        follow::update_shares(&owner, |shares| shares.remove("lab").map(drop)).unwrap();
    assert_eq!(
        told.changed,
        [followed(&worker, "lab", &["no longer shared"])]
    );
    assert_eq!(told.failed, []);
    assert_eq!(folder(&worker, "lab"), None);
    assert_eq!(folder(&worker, "desk"), desk);
    assert_eq!(folder(&worker, "data"), data);
    assert_eq!(folder(&owner, "lab"), None);
    // Another folder of that name, shared on the worker later, isn't its owner's to use.
    let trust = worker.trust().unwrap();
    let boss = trust.get_by_name("gone-owner").unwrap();
    assert_eq!(boss.shares, ["data", "desk"]);
    assert_eq!(boss.access, Access::ReadOnly);
}

/// The copy keeps the rest of its settings: here a check of its own and a limit of its own.
#[test]
fn a_folder_its_owner_moves_moves_on_the_worker_and_takes_the_lower_access() {
    let folders = tempfile::tempdir().unwrap();
    let (owner, [worker]) = owner_with_workers("moved-owner", folders.path(), ["moved-helper"]);
    set_folder(&worker, "lab", |lab| {
        lab.task_limit = NonZeroU32::new(3);
        lab.checks = BTreeMap::from([("own".to_owned(), "cargo test".to_owned())]);
    });
    let mut expected = folder(&worker, "lab").unwrap();
    let new = folders.path().join("new-lab");
    std::fs::create_dir(&new).unwrap();
    let (_, shares, told) = follow::update_shares(&owner, |shares| {
        shares
            .add_with("lab", &new, Access::ReadOnly, BTreeMap::new(), false)
            .map(drop)
    })
    .unwrap();
    expected.path = shares.get("lab").unwrap().path.clone();
    expected.max_access = Access::ReadOnly;
    assert_eq!(folder(&worker, "lab"), Some(expected.clone()));
    let moved = format!("moved to {}", expected.path.display());
    let lowered = "most access lowered from workspace-write to read-only";
    assert_eq!(told.changed, [followed(&worker, "lab", &[&moved, lowered])]);
}

#[test]
fn a_worker_gets_the_lower_of_its_own_and_its_owners_access_when_that_is_lowered() {
    let folders = tempfile::tempdir().unwrap();
    let names = ["lowered-wide", "lowered-narrow"];
    let (owner, [wide, narrow]) = owner_with_workers("lowered-owner", folders.path(), names);
    set_folder(&owner, "lab", |lab| lab.max_access = Access::Full);
    set_folder(&wide, "lab", |lab| lab.max_access = Access::Full);
    set_folder(&narrow, "lab", |lab| lab.max_access = Access::ReadOnly);
    let told = owner_changes_lab(&owner, |lab| lab.max_access = Access::WorkspaceWrite);
    let lowered = "most access lowered from full to workspace-write";
    assert_eq!(told.changed, [followed(&wide, "lab", &[lowered])]);
    let access = |worker| folder(worker, "lab").unwrap().max_access;
    assert_eq!(access(&wide), Access::WorkspaceWrite);
    assert_eq!(access(&narrow), Access::ReadOnly);
}

#[test]
fn raising_the_owners_access_raises_no_workers() {
    let folders = tempfile::tempdir().unwrap();
    let (owner, [worker]) = owner_with_workers("raised-owner", folders.path(), ["raised-helper"]);
    let before = saved(&worker);
    let told = owner_changes_lab(&owner, |lab| lab.max_access = Access::Full);
    assert_eq!(told, Followed::default());
    assert_eq!(saved(&worker), before);
}

/// Without worktrees its tasks have no branches, so the copy takes no pull request steps either.
#[test]
fn a_workers_checks_and_worktrees_follow_its_owners() {
    let folders = tempfile::tempdir().unwrap();
    let (owner, [worker]) = owner_with_workers("checks-owner", folders.path(), ["checks-helper"]);
    let checks = BTreeMap::from([
        ("lint".to_owned(), "cargo clippy".to_owned()),
        ("test".to_owned(), "cargo test".to_owned()),
    ]);
    let told = owner_changes_lab(&owner, |lab| {
        lab.checks = checks.clone();
        lab.worktrees = true;
    });
    let changes = ["worktrees on", "checks now lint, test"];
    assert_eq!(told.changed, [followed(&worker, "lab", &changes)]);
    let lab = folder(&worker, "lab").unwrap();
    assert_eq!((lab.checks, lab.worktrees), (checks, true));

    set_folder(&worker, "lab", |lab| lab.pull_requests = true);
    let told = owner_changes_lab(&owner, |lab| {
        lab.checks.clear();
        lab.worktrees = false;
    });
    let changes = ["worktrees off", "no checks"];
    assert_eq!(told.changed, [followed(&worker, "lab", &changes)]);
    let lab = folder(&worker, "lab").unwrap();
    assert_eq!(lab.checks, BTreeMap::new());
    assert!(!lab.worktrees && !lab.pull_requests);
}

#[test]
fn a_workers_task_limit_follows_its_owners() {
    let folders = tempfile::tempdir().unwrap();
    let (owner, [worker]) = owner_with_workers("limit-owner", folders.path(), ["limit-helper"]);
    for (limit, said) in [
        (NonZeroU32::new(2), "at most 2 editing at once"),
        (None, "no limit of its own on tasks editing at once"),
    ] {
        let told = owner_changes_lab(&owner, |lab| lab.task_limit = limit);
        assert_eq!(told.changed, [followed(&worker, "lab", &[said])]);
        assert_eq!(folder(&worker, "lab").unwrap().task_limit, limit);
    }
}

/// A server left with none of its listed tools goes: with no list, it would offer them all.
#[test]
fn an_mcp_server_or_tool_the_owner_stops_offering_goes_from_the_workers_copy() {
    let folders = tempfile::tempdir().unwrap();
    let (owner, [worker]) = owner_with_workers("mcp-owner", folders.path(), ["mcp-helper"]);
    let offered = |tickets: McpServer, wiki: McpServer| {
        BTreeMap::from([
            ("browser".to_owned(), server("browser", &[])),
            ("docs".to_owned(), server("docs", &[])),
            ("tickets".to_owned(), tickets),
            ("wiki".to_owned(), wiki),
        ])
    };
    let both = ["read", "write"];
    set_folder(&owner, "lab", |lab| {
        lab.mcp = offered(server("tickets", &both), server("wiki", &both));
    });
    let mut tickets = server("tickets", &both);
    tickets.description = "The worker's words".to_owned();
    tickets.arg_rules = vec![
        ArgRule::parse_deny("read:all").unwrap(),
        ArgRule::parse_deny("write:force").unwrap(),
    ];
    set_folder(&worker, "lab", |lab| {
        lab.mcp = offered(tickets.clone(), server("wiki", &["write"]));
        lab.mcp.insert("own".to_owned(), server("own", &[]));
    });

    let told = owner_changes_lab(&owner, |lab| {
        lab.mcp.remove("browser");
        for (name, tools) in [("docs", "search"), ("tickets", "read"), ("wiki", "read")] {
            lab.mcp.get_mut(name).unwrap().tools = vec![tools.to_owned()];
        }
    });
    let changes = [
        "MCP server browser removed",
        "MCP server docs offers only search now",
        "MCP server tickets offers only read now",
        "MCP server wiki removed",
    ];
    assert_eq!(told.changed, [followed(&worker, "lab", &changes)]);
    tickets.tools = vec!["read".to_owned()];
    tickets.arg_rules.truncate(1);
    assert_eq!(
        folder(&worker, "lab").unwrap().mcp,
        BTreeMap::from([
            ("docs".to_owned(), server("docs", &["search"])),
            ("own".to_owned(), server("own", &[])),
            ("tickets".to_owned(), tickets),
        ])
    );
}

#[test]
fn an_mcp_server_or_tool_the_owner_adds_is_not_added_to_the_worker() {
    let folders = tempfile::tempdir().unwrap();
    let (owner, [worker]) = owner_with_workers("more-owner", folders.path(), ["more-helper"]);
    for profile in [&owner, &worker] {
        set_folder(profile, "lab", |lab| {
            for name in ["docs", "tickets"] {
                lab.mcp.insert(name.to_owned(), server(name, &["read"]));
            }
        });
    }
    let before = saved(&worker);
    let told = owner_changes_lab(&owner, |lab| {
        lab.mcp.insert("browser".to_owned(), server("browser", &[]));
        let tickets = lab.mcp.get_mut("tickets").unwrap();
        tickets.tools.push("write".to_owned());
        // All it has.
        lab.mcp.get_mut("docs").unwrap().tools.clear();
    });
    assert_eq!(told, Followed::default());
    assert_eq!(saved(&worker), before);
}

#[tokio::test]
async fn an_mcp_server_its_owner_limits_more_is_limited_on_the_worker_and_never_less() {
    let folders = tempfile::tempdir().unwrap();
    let (owner, [worker]) = owner_with_workers("tighter-owner", folders.path(), ["tighter-helper"]);
    let mut docs = server("docs", &["read"]);
    docs.access = Access::ReadOnly;
    docs.peers = vec!["bob".to_owned(), "carol".to_owned()];
    for profile in [&owner, &worker] {
        set_folder(profile, "lab", |lab| {
            lab.mcp.insert("docs".to_owned(), docs.clone());
        });
    }
    let args = [
        "mcp",
        "peers",
        "lab",
        "docs",
        "bob",
        "--profile",
        "tighter-owner",
    ];
    let (out, _) = command(&args).await;
    let who = "MCP server docs takes its owner's tighter limits: who may use it";
    assert!(out.contains(who), "{out}");
    docs.peers.truncate(1);
    assert_eq!(folder(&worker, "lab").unwrap().mcp["docs"], docs);

    docs.access = Access::Full;
    docs.arg_rules = vec![ArgRule::parse_deny("read:all").unwrap()];
    let told = owner_changes_lab(&owner, |lab| {
        lab.mcp.insert("docs".to_owned(), docs.clone());
    });
    let change = "MCP server docs takes its owner's tighter limits: the least access it needs, the \
                  rules on its arguments";
    assert_eq!(told.changed, [followed(&worker, "lab", &[change])]);
    assert_eq!(folder(&worker, "lab").unwrap().mcp["docs"], docs);

    let before = saved(&worker);
    let told = owner_changes_lab(&owner, |lab| {
        let docs = lab.mcp.get_mut("docs").unwrap();
        docs.access = Access::ReadOnly;
        docs.peers.push("carol".to_owned());
        docs.arg_rules.clear();
    });
    assert_eq!(told, Followed::default());
    assert_eq!(saved(&worker), before);
}

/// Paused by itself or with its plugin, with a command or in the web UI. A server of the worker's
/// own under the name of one of its owner's isn't the owner's to pause.
#[tokio::test]
async fn an_mcp_server_the_owner_pauses_is_paused_on_the_worker_until_it_is_resumed() {
    let bin = tempfile::tempdir().unwrap();
    let folders = tempfile::tempdir().unwrap();
    let (owner, [worker]) =
        owner_with_workers("mcp-pause-owner", folders.path(), ["mcp-pause-helper"]);
    let plugin = folders.path().join("web-tools");
    std::fs::create_dir_all(plugin.join(".claude-plugin")).unwrap();
    let about = json!({ "name": "web-tools", "version": "1.0.0", "description": "Browse" });
    std::fs::write(plugin.join(".claude-plugin/plugin.json"), about.to_string()).unwrap();
    let servers = json!({ "mcpServers": { "browser": { "command": "node" } } });
    std::fs::write(plugin.join(".mcp.json"), servers.to_string()).unwrap();
    let to = ["--profile", "mcp-pause-owner"];
    let [profile, name] = to;
    command(&["plugin", "add", plugin.to_str().unwrap(), profile, name]).await;
    let lab = folder(&owner, "lab").unwrap().path;
    let browser = owner
        .plugins()
        .instantiate("web-tools", "browser", &lab, &BTreeMap::new())
        .unwrap();
    for (profile, tickets) in [(&owner, "tickets"), (&worker, "own-tickets")] {
        set_folder(profile, "lab", |lab| {
            lab.mcp.insert("browser".to_owned(), browser.clone());
            lab.mcp.insert("docs".to_owned(), server("docs", &[]));
            lab.mcp.insert("tickets".to_owned(), server(tickets, &[]));
        });
    }
    let offered = || {
        let mcp = folder(&worker, "lab").unwrap().mcp;
        ["browser", "docs", "tickets"].map(|name| mcp[name].offered(Access::Full))
    };
    let (agent, _, ui) = owner_with_stand_ins("mcp-pause-owner", bin.path()).await;
    agent.set_shares(owner.shares().unwrap());

    let (docs, web_tools) = ("/api/mcp/lab/docs", "/api/plugins/web-tools");
    let changes = [
        (
            "mcp pause lab docs",
            docs,
            json!({ "paused": true }),
            "MCP server docs paused",
            [true, false, true],
        ),
        (
            "mcp resume lab docs",
            docs,
            json!({ "paused": false }),
            "MCP server docs offered again",
            [true; 3],
        ),
        (
            "plugin disable web-tools",
            web_tools,
            json!({ "enabled": false }),
            "MCP server browser off with its plugin",
            [false, true, true],
        ),
        (
            "plugin enable web-tools",
            web_tools,
            json!({ "enabled": true }),
            "MCP server browser offered again",
            [true; 3],
        ),
    ];
    for (line, _, _, change, now) in &changes {
        let args: Vec<&str> = line.split(' ').chain(to).collect();
        let (out, _) = command(&args).await;
        let said = format!("Digital worker mcp-pause-helper follows your folder lab: {change}");
        assert!(out.contains(&said), "{line}: {out}");
        assert_eq!(offered(), *now, "{line}");
    }
    for (_, path, body, change, now) in changes {
        let (status, answer) = ui.call("PATCH", path, body).await;
        assert_eq!(status, 200, "{answer}");
        let changed = &answer["workers"]["changed"][0]["changes"];
        assert_eq!(changed, &json!([change]), "{path}");
        assert_eq!(offered(), now, "{path}");
    }
    let args = [
        "mcp",
        "pause",
        "lab",
        "tickets",
        "--profile",
        "mcp-pause-owner",
    ];
    let (out, _) = command(&args).await;
    assert!(!out.contains("mcp-pause-helper"), "{out}");
    assert_eq!(offered(), [true; 3]);
    shutdown(&agent).await;
}

/// An update of a plugin can change how its server starts, and pauses it until its owner has
/// looked at it.
#[test]
fn a_workers_copy_of_a_plugins_server_starts_as_its_owners_does_after_an_update() {
    let folders = tempfile::tempdir().unwrap();
    let (owner, [worker]) =
        owner_with_workers("mcp-update-owner", folders.path(), ["mcp-update-helper"]);
    let mut browser = server("node", &["open"]);
    browser.args = vec!["v1.js".to_owned()];
    browser.from = Some(McpOrigin {
        plugin: "web-tools".to_owned(),
        server: "browser".to_owned(),
        values: BTreeMap::new(),
    });
    for profile in [&owner, &worker] {
        set_folder(profile, "lab", |lab| {
            lab.mcp.insert("browser".to_owned(), browser.clone());
        });
    }
    let copy = || folder(&worker, "lab").unwrap().mcp["browser"].clone();
    let runs = |args: &str, paused: bool| {
        assert_eq!(
            (copy().args, copy().paused),
            (vec![args.to_owned()], paused)
        );
    };
    let changes = |change: fn(&mut McpServer)| {
        let told = owner_changes_lab(&owner, |lab| change(lab.mcp.get_mut("browser").unwrap()));
        assert_eq!(told.failed, []);
        told.changed
    };
    let starts = "MCP server browser starts as its owner's does now";

    let told = changes(|browser| {
        browser.args = vec!["v2.js".to_owned()];
        browser.set_paused(true);
    });
    let said = [starts, "MCP server browser paused"];
    assert_eq!(told, [followed(&worker, "lab", &said)]);
    runs("v2.js", true);

    let told = changes(|browser| browser.args = vec!["v3.js".to_owned()]);
    assert_eq!(told, [followed(&worker, "lab", &[starts])]);
    runs("v3.js", true);

    changes(|browser| browser.set_paused(false));
    runs("v3.js", false);
    assert_eq!(copy().tools, ["open"]);
}

/// A server the worker paused itself, and one of its own under the name of one of its owner's.
#[test]
fn a_workers_own_mcp_pause_and_server_stay_whatever_its_owner_does_with_theirs() {
    let folders = tempfile::tempdir().unwrap();
    let (owner, [worker]) = owner_with_workers("ownmcp-owner", folders.path(), ["ownmcp-helper"]);
    for (profile, tickets) in [(&owner, "tickets"), (&worker, "own-tickets")] {
        set_folder(profile, "lab", |lab| {
            for (name, command) in [("docs", "docs"), ("wiki", "wiki"), ("tickets", tickets)] {
                lab.mcp.insert(name.to_owned(), server(command, &["read"]));
            }
        });
    }
    set_folder(&worker, "lab", |lab| {
        lab.mcp.get_mut("docs").unwrap().set_paused(true);
    });
    let before = folder(&worker, "lab").unwrap().mcp;
    let paused = || {
        let mcp = folder(&worker, "lab").unwrap().mcp;
        ["docs", "wiki", "tickets"].map(|name| mcp[name].paused)
    };
    let stays = "MCP server docs stays paused: it was paused on the worker itself";
    let resumed = vec![stays, "MCP server wiki offered again"];
    for (pause, expected, said) in [
        (true, [true, true, false], vec!["MCP server wiki paused"]),
        (false, [true, false, false], resumed),
    ] {
        let told = owner_changes_lab(&owner, |lab| {
            for server in lab.mcp.values_mut() {
                server.set_paused(pause);
            }
        });
        assert_eq!(paused(), expected);
        assert_eq!(told.changed, [followed(&worker, "lab", &said)]);
    }
    assert_eq!(folder(&worker, "lab").unwrap().mcp, before);

    // Its plugin turned off and on again.
    for (off, said) in [
        (true, "MCP server docs off with its plugin"),
        (false, stays),
    ] {
        let told = owner_changes_lab(&owner, |lab| {
            lab.mcp.get_mut("docs").unwrap().set_plugin_off(off);
        });
        assert_eq!(told.changed, [followed(&worker, "lab", &[said])]);
        let docs = folder(&worker, "lab").unwrap().mcp["docs"].clone();
        assert_eq!((docs.paused, docs.plugin_off), (true, off));
    }
    assert_eq!(folder(&worker, "lab").unwrap().mcp, before);

    let told = owner_changes_lab(&owner, |lab| {
        lab.mcp.remove("tickets");
    });
    assert_eq!(told, Followed::default());
    assert_eq!(folder(&worker, "lab").unwrap().mcp, before);
}

#[test]
fn a_worker_made_while_its_owner_stops_sharing_a_folder_doesnt_get_it() {
    let folders = tempfile::tempdir().unwrap();
    editing_owner("making-owner", folders.path());
    let owner = Profile::open("making-owner").unwrap();
    let (maker, trust) = (owner.clone(), owner.trust().unwrap());
    let mut making = None;
    follow::update_shares(&owner, |shares| {
        making = Some(std::thread::spawn(move || {
            let addr = EndpointAddr::new(maker.identity()?.public());
            let spec = WorkerSpec {
                name: "making-helper".to_owned(),
                folders: vec!["lab".to_owned()],
                ..WorkerSpec::default()
            };
            workers::create(&maker, addr, &trust, &spec).map(drop)
        }));
        // Long enough for it to copy the folder, were it not to wait for this change.
        std::thread::sleep(Duration::from_millis(500));
        shares.remove("lab").map(drop)
    })
    .unwrap();
    let refused = making.unwrap().join().unwrap().unwrap_err();
    assert_eq!(refused.to_string(), "you share no folder 'lab'");
    assert!(!owner.dir.with_file_name("making-helper").exists());
}

#[test]
fn a_same_named_folder_at_another_path_stays_as_the_worker_has_it() {
    let folders = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let (owner, [worker]) = owner_with_workers("other-owner", folders.path(), ["other-helper"]);
    set_folder(&worker, "lab", |lab| lab.path = elsewhere.path().into());
    let before = saved(&worker);
    let told = owner_changes_lab(&owner, |lab| {
        lab.max_access = Access::ReadOnly;
        lab.worktrees = true;
    });
    assert_eq!(told, Followed::default());
    let (_, _, told) =
        follow::update_shares(&owner, |shares| shares.remove("lab").map(drop)).unwrap();
    assert_eq!(told, Followed::default());
    assert_eq!(saved(&worker), before);
}

/// Both owners share the same folders.
#[test]
fn another_owners_worker_does_not_follow() {
    let folders = tempfile::tempdir().unwrap();
    let (owner, [mine]) = owner_with_workers("mine-owner", folders.path(), ["mine-helper"]);
    let (_, [theirs]) = owner_with_workers("theirs-owner", folders.path(), ["theirs-helper"]);
    let before = saved(&theirs);
    let (_, _, told) =
        follow::update_shares(&owner, |shares| shares.remove("lab").map(drop)).unwrap();
    assert_eq!(
        told.changed,
        [followed(&mine, "lab", &["no longer shared"])]
    );
    assert_eq!(saved(&theirs), before);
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
    shutdown(&agent).await;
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

/// A worker its owner's agent starts, and one started by hand while a copy it has is wider than
/// its owner's folder: each is lowered before the worker connects, and the owner's agent says
/// so. A folder its owner doesn't share, or shares at another path, keeps its access.
#[tokio::test]
async fn a_copy_wider_than_its_owners_folder_is_lowered_as_the_worker_starts() {
    let folders = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let (owner, made) =
        owner_with_workers("start-owner", folders.path(), ["start-run", "start-alone"]);
    for worker in &made {
        set_folder(worker, "lab", |lab| lab.max_access = Access::Full);
        set_folder(worker, "desk", |desk| {
            desk.path = elsewhere.path().into();
            desk.max_access = Access::Full;
        });
        let own = json!({ "name": "own", "path": folders.path(), "max_access": Access::Full });
        worker
            .update_shares(|shares| {
                shares.shares.push(serde_json::from_value(own)?);
                Ok(())
            })
            .unwrap();
    }
    let access = |worker: &Profile| {
        ["lab", "desk", "own"].map(|name| folder(worker, name).unwrap().max_access)
    };
    let lowered = [Access::WorkspaceWrite, Access::Full, Access::Full];
    let line = |worker: &Profile| {
        format!(
            "Digital worker {} had more access in folder lab than its owner allows there: most \
             access lowered from full to workspace-write as it started",
            worker.name
        )
    };

    let [run, alone] = &made;
    let (agent, mut events, supervisor) =
        supervising("start-owner", EXE.into(), Waits::default()).await;
    agent.watch_worker_folders(owner.clone(), Duration::from_millis(50));
    let entry = owner.trust().unwrap().get_by_name("start-run").cloned();
    let id = entry.as_ref().unwrap().id;
    agent.allow(entry.unwrap());
    supervisor.start("start-run").await.unwrap();
    until("start-run connects", || {
        agent.peers().iter().any(|peer| peer.id == id)
    })
    .await;
    assert_eq!(access(run), lowered);
    assert_eq!(
        reported(&mut events, "start-run had").await,
        (true, line(run))
    );

    let mut outside = run_by_hand("start-alone", None, Stdio::null());
    assert_eq!(
        reported(&mut events, "start-alone had").await,
        (true, line(alone))
    );
    assert_eq!(access(alone), lowered);
    outside.kill().await.unwrap();
    stop_all(&supervisor, &agent, &mut events).await;
    shutdown(&agent).await;
}

/// Runs `proofkin` with `args` to its end: what it printed, and what it printed as errors.
async fn command(args: &[&str]) -> (String, String) {
    let done = tokio::process::Command::new(EXE)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .await
        .unwrap();
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    let (out, err) = (text(&done.stdout), text(&done.stderr));
    assert!(done.status.success(), "{args:?}: {out}{err}");
    (out, err)
}

/// The commands print what their change came to on the workers, and the owner's agent, a real
/// one started by hand, says it.
#[tokio::test]
async fn workers_follow_a_change_made_with_a_command_and_the_owners_agent_says_so() {
    let folders = tempfile::tempdir().unwrap();
    let (_, [worker]) = owner_with_workers("command-owner", folders.path(), ["command-helper"]);
    let mut agent = tokio::process::Command::new(EXE)
        .args(["--name", "command-owner", "--network", "local"])
        .args(["--listen", "127.0.0.1:0"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut said = BufReader::new(agent.stdout.take().unwrap()).lines();
    let new = folders.path().join("new-lab");
    std::fs::create_dir(&new).unwrap();
    let new = new.to_str().unwrap();
    let to = ["--profile", "command-owner"];
    for (args, change) in [
        (
            vec!["share", "add", "lab", new, "--access", "read-only"],
            "most access lowered from workspace-write to read-only",
        ),
        (
            vec!["share", "tasks", "lab", "2"],
            "at most 2 editing at once",
        ),
        (vec!["share", "remove", "lab"], "no longer shared"),
    ] {
        let args = [args, to.to_vec()].concat();
        let (out, _) = command(&args).await;
        let line = out
            .lines()
            .find(|line| line.starts_with("Digital worker command-helper follows your folder lab"))
            .unwrap_or_else(|| panic!("{args:?}: {out}"));
        assert!(line.contains(change), "{line}");
        tokio::time::timeout(wait(), async {
            while !said
                .next_line()
                .await
                .unwrap()
                .expect("command-owner's agent runs")
                .contains(line)
            {}
        })
        .await
        .unwrap_or_else(|_| panic!("the agent never said: {line}"));
    }
    assert_eq!(folder(&worker, "lab"), None);
    agent.kill().await.unwrap();
}

/// The feed's lines about digital worker `name` and its folders, oldest first.
async fn folders_in_feed(ui: &Ui, name: &str) -> Vec<String> {
    let (_, state) = ui.call("GET", "/api/state", Value::Null).await;
    let about = format!("Digital worker {name} ");
    state["feed"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|line| line["text"].as_str())
        .filter(|text| text.starts_with(&about))
        .map(str::to_owned)
        .collect()
}

#[tokio::test]
async fn workers_follow_a_change_made_in_the_web_ui_and_the_answer_and_feed_say_so() {
    let bin = tempfile::tempdir().unwrap();
    let folders = tempfile::tempdir().unwrap();
    let (owner, [worker]) = owner_with_workers("page-owner", folders.path(), ["page-helper"]);
    for profile in [&owner, &worker] {
        set_folder(profile, "lab", |lab| {
            for name in ["docs", "tickets"] {
                lab.mcp.insert(name.to_owned(), server(name, &[]));
            }
        });
    }
    let (agent, _, ui) = owner_with_stand_ins("page-owner", bin.path()).await;
    agent.set_shares(owner.shares().unwrap());
    let new = folders.path().join("new-lab");
    std::fs::create_dir(&new).unwrap();
    let mut said = Vec::new();
    for (method, path, body, change) in [
        (
            "PUT",
            "/api/shares/lab/tasks",
            json!({ "tasks": "2" }),
            "at most 2 editing at once",
        ),
        (
            "PUT",
            "/api/shares/lab/checks",
            json!({ "checks": { "test": "cargo test" } }),
            "checks now test",
        ),
        (
            "PATCH",
            "/api/mcp/lab/docs",
            json!({ "tools": ["search"] }),
            "MCP server docs offers only search now",
        ),
        (
            "DELETE",
            "/api/mcp/lab/tickets",
            Value::Null,
            "MCP server tickets removed",
        ),
    ] {
        let (status, answer) = ui.call(method, path, body).await;
        assert_eq!(status, 200, "{path}: {answer}");
        assert_eq!(
            answer["workers"],
            json!({
                "changed": [{ "worker": "page-helper", "folder": "lab", "changes": [change] }],
                "failed": [],
            }),
            "{path}"
        );
        said.push(format!(
            "Digital worker page-helper follows your folder lab: {change}"
        ));
        assert_eq!(folders_in_feed(&ui, "page-helper").await, said);
    }
    let lab = folder(&worker, "lab").unwrap();
    assert_eq!(lab.task_limit, NonZeroU32::new(2));
    assert_eq!(lab.checks["test"], "cargo test");
    assert_eq!(
        lab.mcp,
        BTreeMap::from([("docs".to_owned(), server("docs", &["search"]))])
    );

    let body = json!({ "name": "lab", "path": new });
    let (status, answer) = ui.call("POST", "/api/start/folder", body).await;
    assert_eq!(status, 200, "{answer}");
    let moved = folder(&owner, "lab").unwrap().path;
    assert_eq!(folder(&worker, "lab").unwrap().path, moved);
    shutdown(&agent).await;
}

/// One worker's shared folders can't be read, and another's profile: the third follows all the
/// same, and the command, the web UI's answer and the feed name the two.
#[tokio::test]
async fn a_worker_that_cant_be_updated_is_named_and_the_others_follow() {
    let bin = tempfile::tempdir().unwrap();
    let folders = tempfile::tempdir().unwrap();
    let names = ["fails-first", "fails-second", "follows-third"];
    let (owner, [first, second, third]) = owner_with_workers("fails-owner", folders.path(), names);
    std::fs::write(first.shares_path(), "not JSON").unwrap();
    std::fs::write(second.dir.join("profile.json"), "not JSON").unwrap();
    let (agent, _, ui) = owner_with_stand_ins("fails-owner", bin.path()).await;
    agent.set_shares(owner.shares().unwrap());
    agent.watch_worker_folders(owner.clone(), Duration::from_millis(50));

    let body = json!({ "tasks": "2" });
    let (status, answer) = ui.call("PUT", "/api/shares/lab/tasks", body).await;
    assert_eq!(status, 200, "{answer}");
    let named = |list: &str| -> Vec<&str> {
        let list = answer["workers"][list].as_array().unwrap();
        list.iter().map(|w| w["worker"].as_str().unwrap()).collect()
    };
    let mut failed = named("failed");
    failed.sort();
    assert_eq!(failed, ["fails-first", "fails-second"]);
    assert_eq!(named("changed"), ["follows-third"]);
    assert_eq!(
        folder(&third, "lab").unwrap().task_limit,
        NonZeroU32::new(2)
    );

    let args = ["share", "remove", "lab", "--profile", "fails-owner"];
    let (out, err) = command(&args).await;
    assert!(
        out.contains("Digital worker follows-third follows your folder lab: no longer shared"),
        "{out}"
    );
    assert_eq!(folder(&third, "lab"), None);
    assert_eq!(folder(&owner, "lab"), None);
    for name in ["fails-first", "fails-second"] {
        let couldnt = format!("Digital worker {name} couldn't follow the change to your shared");
        assert!(err.contains(&couldnt), "{err}");
        // Once from the web UI's change, once from the command's.
        tokio::time::timeout(wait(), async {
            loop {
                let lines = folders_in_feed(&ui, name).await;
                if lines.iter().filter(|l| l.starts_with(&couldnt)).count() == 2 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the feed didn't name {name} twice"));
    }
    shutdown(&agent).await;
}

/// Shares `path` as `name` on `worker` alone, as `proofkin share add` on its profile does, and
/// lets its owner give it tasks there.
fn share_on_worker(worker: &Profile, name: &str, path: &Path) {
    std::fs::create_dir_all(path).unwrap();
    std::fs::write(path.join("notes.txt"), "keep me").unwrap();
    let share = json!({ "name": name, "path": path, "max_access": Access::WorkspaceWrite });
    worker
        .update_shares(|mine| {
            mine.shares.retain(|s| s.name != name);
            mine.shares.push(serde_json::from_value(share)?);
            Ok(())
        })
        .unwrap();
    worker
        .update_trust(|trust| {
            let boss = trust.peers.iter_mut().find(|p| p.own).unwrap();
            boss.access = Access::WorkspaceWrite;
            if !boss.shares.iter().any(|s| s == name) {
                boss.shares.push(name.into());
            }
            Ok(())
        })
        .unwrap();
}

/// `GET /api/workers` says of each of a worker's folders, by name and path, whether its owner
/// shares it: not one added to the worker alone, nor one named as the owner's but elsewhere.
/// The data folder isn't listed.
#[tokio::test]
async fn the_workers_list_says_which_folders_their_owner_does_not_share() {
    let bin = tempfile::tempdir().unwrap();
    let folders = tempfile::tempdir().unwrap();
    editing_owner("telling-owner", folders.path());
    let (agent, _, ui) = owner_with_stand_ins("telling-owner", bin.path()).await;
    let spec = json!({ "name": "telling-helper", "folders": ["desk", "lab"] });
    let (status, created) = ui.call("POST", "/api/workers", spec).await;
    assert_eq!(status, 200, "{created}");
    let helper = Profile::open("telling-helper").unwrap();
    let (attic, elsewhere) = (folders.path().join("attic"), folders.path().join("other"));
    share_on_worker(&helper, "attic", &attic);
    share_on_worker(&helper, "lab", &elsewhere);
    assert!(helper.shares().unwrap().get("data").is_some());

    let shown = ui
        .until("telling-helper", "its folders", |w| {
            w["folder_shares"].as_array().is_some_and(|f| f.len() == 3)
                && w["folder_shares"].to_string().contains("other")
        })
        .await;
    let told: BTreeMap<&str, (&str, bool)> = shown["folder_shares"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            let text = |field: &str| f[field].as_str().unwrap();
            let shared = f["shared_by_owner"].as_bool().unwrap();
            (text("name"), (text("path"), shared))
        })
        .collect();
    let shares = helper.shares().unwrap();
    let desk = shares.get("desk").unwrap().path.display().to_string();
    let expected = BTreeMap::from([
        ("attic", (attic.to_str().unwrap(), false)),
        ("desk", (desk.as_str(), true)),
        ("lab", (elsewhere.to_str().unwrap(), false)),
    ]);
    assert_eq!(told, expected);
    shutdown(&agent).await;
}

/// A folder only a worker shares, shared by its owner too with the name and path the list gives
/// (Share it as yours…, #4549), is said to be the owner's, and stays the worker's.
#[tokio::test]
async fn a_folder_only_its_worker_shares_is_its_owners_too_once_shared_by_name_and_path() {
    let bin = tempfile::tempdir().unwrap();
    let folders = tempfile::tempdir().unwrap();
    let (owner, [worker]) =
        owner_with_workers("adopting-owner", folders.path(), ["adopting-helper"]);
    share_on_worker(&worker, "attic", &folders.path().join("attic"));
    let (agent, _, ui) = owner_with_stand_ins("adopting-owner", bin.path()).await;
    let attic = |w: &Value| -> Option<Value> {
        let shares = w["folder_shares"].as_array()?;
        shares.iter().find(|f| f["name"] == "attic").cloned()
    };
    let shown = ui
        .until("adopting-helper", "the folder only it shares", |w| {
            attic(w).is_some()
        })
        .await;
    let alone = attic(&shown).unwrap();
    assert_eq!(alone["shared_by_owner"], false, "{alone}");
    assert_eq!(folder(&owner, "attic"), None);

    let body = json!({ "name": alone["name"], "path": alone["path"], "checks": [""] });
    let (status, answer) = ui.call("POST", "/api/start/folder", body).await;
    assert_eq!(status, 200, "{answer}");
    ui.until("adopting-helper", "the folder as its owner's too", |w| {
        attic(w).is_some_and(|f| f["shared_by_owner"] == true)
    })
    .await;
    assert!(folder(&owner, "attic").is_some());
    assert!(folder(&worker, "attic").is_some());
    shutdown(&agent).await;
}

/// The folder a factory evaluation has its worker work in is the owner's own doing: it isn't
/// said to be the worker's alone, and can't be taken off while the evaluation runs.
#[tokio::test]
async fn the_folder_a_workers_evaluation_runs_in_is_neither_warned_of_nor_taken_off() {
    let bin = tempfile::tempdir().unwrap();
    let folders = tempfile::tempdir().unwrap();
    let (owner, [worker]) =
        owner_with_workers("evaluating-owner", folders.path(), ["evaluating-helper"]);
    let evaluation = proofkin::factory::FactoryStore::of(&owner).evaluation_dir();
    share_on_worker(&worker, "eval", &evaluation.join("folder"));
    let (agent, _, ui) = owner_with_stand_ins("evaluating-owner", bin.path()).await;
    let shown = ui
        .until("evaluating-helper", "its folders", |w| {
            w["folder_shares"].as_array().is_some_and(|f| f.len() == 3)
        })
        .await;
    for folder in shown["folder_shares"].as_array().unwrap() {
        assert_eq!(folder["shared_by_owner"], true, "{folder}");
    }
    let before = saved(&worker);
    let path = "/api/workers/evaluating-helper/folders/eval";
    let (status, refused) = ui.call("DELETE", path, Value::Null).await;
    assert_eq!(status, 400, "{refused}");
    let error = refused["error"].as_str().unwrap();
    assert!(error.contains("evaluation runs in"), "{error}");
    assert!(saved(&worker) == before, "changed though refused");
    shutdown(&agent).await;
}

/// `DELETE /api/workers/{name}/folders/{folder}` takes a folder its owner doesn't share off
/// that worker alone, also off what its owner may give it tasks in: its files, the worker's
/// other folders and another worker's share of it stay. The feed and the audit log say so.
#[tokio::test]
async fn a_folder_its_owner_does_not_share_is_taken_off_that_worker_only() {
    let bin = tempfile::tempdir().unwrap();
    let folders = tempfile::tempdir().unwrap();
    editing_owner("taking-owner", folders.path());
    let (agent, _, ui) = owner_with_stand_ins("taking-owner", bin.path()).await;
    let (attic, elsewhere) = (folders.path().join("attic"), folders.path().join("other"));
    for name in ["taking-helper", "taking-other"] {
        let spec = json!({ "name": name, "folders": ["desk", "lab"] });
        let (status, created) = ui.call("POST", "/api/workers", spec).await;
        assert_eq!(status, 200, "{created}");
        let worker = Profile::open(name).unwrap();
        share_on_worker(&worker, "attic", &attic);
        share_on_worker(&worker, "lab", &elsewhere);
    }
    let helper = Profile::open("taking-helper").unwrap();
    let other = Profile::open("taking-other").unwrap();
    let other_was = saved(&other);
    let owner = Profile::open("taking-owner").unwrap();
    let owners_was = std::fs::read(owner.shares_path()).unwrap();

    for (folder, left, access) in [
        ("attic", vec!["desk", "lab"], Access::WorkspaceWrite),
        ("lab", vec!["desk"], Access::ReadOnly),
    ] {
        let path = format!("/api/workers/taking-helper/folders/{folder}");
        let (status, now) = ui.call("DELETE", &path, Value::Null).await;
        assert_eq!(status, 200, "{now}");
        assert_eq!(now["folders"], json!(left));
        let trust = helper.trust().unwrap();
        let boss = trust.get_by_name("taking-owner").unwrap();
        let mut granted = vec!["data"];
        granted.extend(&left);
        assert_eq!(boss.shares, granted);
        assert_eq!(boss.access, access);
    }
    assert_eq!(workers::folders(&helper), ["desk"]);
    assert!(helper.shares().unwrap().get("data").is_some());
    for kept in [&attic, &elsewhere] {
        let notes = std::fs::read_to_string(kept.join("notes.txt")).unwrap();
        assert_eq!(notes, "keep me");
    }
    assert!(saved(&other) == other_was, "the other worker changed");
    assert!(std::fs::read(owner.shares_path()).unwrap() == owners_was);

    let fed = edits_in_feed(&ui, "taking-helper").await;
    let line =
        |folder: &str| format!("Changed digital worker taking-helper: folder {folder} removed");
    assert_eq!(fed, [line("attic"), line("lab")]);
    let audited = edits_in_audit(&ui, "taking-helper", "taking-owner").await;
    assert_eq!(
        audited,
        [
            json!(["folder attic removed"]),
            json!(["folder lab removed"])
        ]
    );
    shutdown(&agent).await;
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
    shutdown(&bob).await;
    shutdown(&worker).await;
    shutdown(&agent).await;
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
    shutdown(&worker).await;
    shutdown(&agent).await;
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
    shutdown(&agent).await;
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
        shutdown(&peer).await;
    }
    shutdown(&worker).await;
    shutdown(&agent).await;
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
    shutdown(&agent).await;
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
    shutdown(&agent).await;
}

/// Taking a folder off is refused, with nothing changed or recorded, for a worker of another
/// profile, a folder the worker doesn't have, its data folder and a folder its owner shares;
/// and without the page's token.
#[tokio::test]
async fn taking_off_a_folder_is_refused_unless_it_is_the_workers_and_unshared() {
    let bin = tempfile::tempdir().unwrap();
    let folders = tempfile::tempdir().unwrap();
    editing_owner("takeoff-owner", folders.path());
    editing_owner("takeoff-stranger", folders.path());
    let (agent, _, ui) = owner_with_stand_ins("takeoff-owner", bin.path()).await;
    let (strange, _, theirs) = owner_with_stand_ins("takeoff-stranger", bin.path()).await;
    for (ui, name) in [(&ui, "takeoff-helper"), (&theirs, "takeoff-foreign")] {
        let spec = json!({ "name": name, "folders": ["desk"] });
        let (status, created) = ui.call("POST", "/api/workers", spec).await;
        assert_eq!(status, 200, "{created}");
        let worker = Profile::open(name).unwrap();
        share_on_worker(&worker, "attic", &folders.path().join("attic"));
    }
    let helper = Profile::open("takeoff-helper").unwrap();
    let foreign = Profile::open("takeoff-foreign").unwrap();
    let before = (saved(&helper), saved(&foreign));

    for (worker, folder, why) in [
        ("takeoff-foreign", "attic", "isn't a digital worker of"),
        ("takeoff-owner", "desk", "isn't a digital worker of"),
        ("takeoff-helper", "cellar", "has no folder 'cellar'"),
        ("takeoff-helper", "data", "own data folder"),
        ("takeoff-helper", "desk", "you share folder 'desk'"),
    ] {
        let path = format!("/api/workers/{worker}/folders/{folder}");
        let (status, refused) = ui.call("DELETE", &path, Value::Null).await;
        assert_eq!(status, 400, "{path}: {refused}");
        let error = refused["error"].as_str().unwrap();
        assert!(error.contains(why), "{path}: {error}");
    }
    let nobody = Ui {
        port: ui.port,
        token: "wrong".into(),
    };
    let attic = "/api/workers/takeoff-helper/folders/attic";
    let (status, refused) = nobody.call("DELETE", attic, Value::Null).await;
    assert_eq!(status, 401, "{refused}");

    assert!(
        (saved(&helper), saved(&foreign)) == before,
        "changed though refused"
    );
    let fed = edits_in_feed(&ui, "takeoff-helper").await;
    assert!(fed.is_empty(), "{fed:?}");
    shutdown(&agent).await;
    shutdown(&strange).await;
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
    shutdown(&agent).await;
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
    stop_all(&supervisor, &agent, &ui).await;
    shutdown(&agent).await;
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
        shutdown(&peer).await;
    }
    shutdown(&worker).await;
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
    shutdown(&agent).await;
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
    shutdown(&agent).await;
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
    shutdown(&agent).await;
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
    let started = supervisor.start_all().await;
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
    stop_all(&supervisor, &agent, &mut events).await;
    shutdown(&agent).await;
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
    let started = supervisor.start_all().await;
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
    stop_all(&supervisor, &agent, &mut events).await;
    shutdown(&agent).await;
}

/// The runtime of a stopped owner's agent ends, though a process its worker started runs on
/// and keeps the worker's output open. On Windows a pipe is read by a blocking call, which a
/// runtime that ends waits for: a test here then hangs after its last line, where no limit of
/// its own is left to say so (issue #4663).
#[test]
fn an_owners_runtime_ends_though_a_process_its_worker_started_keeps_the_workers_output_open() {
    // Only names a hang: what it limits is done at once, or never.
    const HUNG: Duration = Duration::from_secs(60);
    shared_home();
    let bin = tempfile::tempdir().unwrap();
    // The process holds the worker's output from before this file is there until it is gone.
    let holding = bin.path().join("holding");
    std::fs::write(
        bin.path().join("holder.mjs"),
        r#"import { existsSync, writeFileSync } from "node:fs";
const holding = new URL("holding", import.meta.url);
writeFileSync(holding, "");
setInterval(() => existsSync(holding) || process.exit(), 50);
"#,
    )
    .unwrap();
    let exe = script(
        bin.path(),
        "leaving",
        "@start \"\" /b node \"%~dp0holder.mjs\" <nul\r\n@findstr \"^\" >nul\r\n",
        "#!/bin/sh\nnode \"${0%/*}/holder.mjs\" </dev/null &\ncat >/dev/null\n",
    );

    let (reached, steps) = std::sync::mpsc::channel();
    let held = holding.clone();
    let owner = std::thread::spawn(move || {
        // The kind `#[tokio::test]` makes.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (agent, mut events, supervisor) =
                supervising("leaver", exe, Waits::default()).await;
            worker_starting_with(&agent, "leaving");
            supervisor.start("leaving").await.unwrap();
            tokio::time::timeout(HUNG, async {
                while !held.is_file() {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("the worker's process never held its output");
            stop_all(&supervisor, &agent, &mut events).await;
            shutdown(&agent).await;
        });
        reached.send("stopped").unwrap();
        drop(runtime);
        reached.send("ended").unwrap();
    });
    // The worker's start and stop have limits of their own, which this outlasts.
    match steps.recv_timeout(HUNG * 3) {
        Ok(step) => assert_eq!(step, "stopped"),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            std::panic::resume_unwind(owner.join().unwrap_err())
        }
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            panic!("the owner's agent and its worker never stopped")
        }
    }
    let ended = steps.recv_timeout(HUNG);
    std::fs::remove_file(&holding).expect("the process held the output until now");
    if ended.is_err() {
        steps
            .recv_timeout(HUNG)
            .expect("the runtime hangs on something else than the worker's output");
    }
    owner.join().unwrap();
    assert!(
        ended.is_ok(),
        "the owner's runtime hung for {} s after its agent and worker had stopped, until the \
         process the worker had started ended: the read of the worker's output that \
         Supervisor::launch (src/workers.rs) starts waited for that process to close it",
        HUNG.as_secs()
    );
}

/// A process that a worker started, and that keeps the worker's output open, doesn't keep what
/// reads it once the worker has failed: that would add up with each start again, and write to
/// the next run's log. What the worker said last is still in what its owner is told.
#[tokio::test]
async fn a_worker_that_failed_lets_go_of_its_output_though_a_process_it_started_keeps_it_open() {
    let bin = tempfile::tempdir().unwrap();
    // The process writes to the worker's output until nothing reads it, then says so here.
    let released = bin.path().join("released");
    std::fs::write(
        bin.path().join("writer.mjs"),
        r#"import { writeFileSync } from "node:fs";
process.stdout.on("error", () => {
  writeFileSync(new URL("released", import.meta.url), "");
  process.exit();
});
setInterval(() => process.stdout.write("late\n"), 50);
setTimeout(() => process.exit(), 120000);
"#,
    )
    .unwrap();
    let exe = script(
        bin.path(),
        "failing-held",
        "@start \"\" /b node \"%~dp0writer.mjs\" <nul\r\n@echo its last words\r\n@exit /b 3\r\n",
        "#!/bin/sh\nnode \"${0%/*}/writer.mjs\" </dev/null &\necho its last words\nexit 3\n",
    );
    let once = Duration::from_secs(600);
    let waits = Waits {
        restart: Retry {
            initial: once,
            max: once,
            reset_after: once,
        },
        ..Waits::default()
    };
    let (agent, mut events, supervisor) = supervising("holder", exe, waits).await;
    let (failed, _) = worker_starting_with(&agent, "failing-held");
    supervisor.start("failing-held").await.unwrap();
    until("the failed worker's output is let go of", || {
        released.is_file()
    })
    .await;
    let mut said = String::new();
    until("the worker's end is told", || {
        let Process::Exited { log, .. } = supervisor.process(&failed) else {
            return false;
        };
        said = log;
        true
    })
    .await;
    assert!(said.contains("its last words"), "{said}");
    stop_all(&supervisor, &agent, &mut events).await;
    shutdown(&agent).await;
}

/// A worker that upgrades itself starts its replacement and exits: a stop that the replacement
/// doesn't answer ends the replacement, not only the process that its owner's agent started.
#[tokio::test]
async fn a_stop_ends_the_process_that_replaced_a_workers_own() {
    let bin = tempfile::tempdir().unwrap();
    // It doesn't read the worker's input, so a stop's request to quit never reaches it.
    let run = format!("\"{EXE}\" --name upgraded --network local --listen 127.0.0.1:0");
    let exe = script(
        bin.path(),
        "upgrading",
        &format!("@start \"\" /b {run} <nul\r\n@exit /b 0\r\n"),
        &format!("#!/bin/sh\n{run} </dev/null &\nexit 0\n"),
    );
    let waits = Waits {
        quit: Duration::from_millis(500),
        end: Duration::from_secs(30),
        ..Waits::default()
    };
    let (agent, mut events, supervisor) = supervising("upgrader", exe, waits).await;
    let (upgraded, _) = worker_starting_with(&agent, "upgraded");
    supervisor.start("upgraded").await.unwrap();
    until("the replacement runs the worker", || {
        upgraded.is_running() && upgraded.instance_process().is_some()
    })
    .await;
    let stopped = supervisor.stop("upgraded").await;
    assert!(
        matches!(stopped, Ok(true)) && !upgraded.is_running(),
        "the replacement still runs: {stopped:?}"
    );
    assert!(matches!(
        supervisor.process(&upgraded),
        Process::Stopped { .. }
    ));
    stop_all(&supervisor, &agent, &mut events).await;
    shutdown(&agent).await;
}

/// An upgrade's replacement waits for the worker's profile before it records itself, so a stop
/// can't find it: it ends once the worker's input closes, and never runs the worker.
#[tokio::test]
async fn a_replacement_whose_worker_is_stopped_before_it_takes_over_never_runs_it() {
    let (agent, _events, _supervisor) = supervising("relayer", EXE.into(), Waits::default()).await;
    let (worker, _) = worker_starting_with(&agent, "handed-over");
    let old = worker.lock_instance().unwrap();
    let ran = worker.instance_process();
    let mut replacement = tokio::process::Command::new(EXE)
        .args(["--name", "handed-over", "--supervised-by", "relayer"])
        .args(["--network", "local", "--listen", "127.0.0.1:0"])
        .env("PROOFKIN_RESTART_PROFILE", "handed-over")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut input = replacement.stdin.take().unwrap();
    input.write_all(b"/quit\n").await.unwrap();
    drop(input);
    // One that waits on for the profile is ended 30 s after its input closed, and fails.
    let ended = tokio::time::timeout(wait(), replacement.wait()).await;
    let ended = ended.expect("it still waits for the profile").unwrap();
    assert!(ended.success(), "{ended}");
    assert_eq!(worker.instance_process(), ran, "it took the profile");
    drop(old);
    shutdown(&agent).await;
}

/// A process of a run that was stopped may come to the worker's profile only after that, as one
/// still being started then, or an upgrade's replacement: it never runs the worker, though its
/// input is still open.
#[tokio::test]
async fn a_process_of_a_stopped_run_that_comes_late_never_runs_the_worker() {
    let (agent, _events, _supervisor) =
        supervising("latecomer", EXE.into(), Waits::default()).await;
    let (worker, _) = worker_starting_with(&agent, "late");
    for replaces in [false, true] {
        let mut late = tokio::process::Command::new(EXE);
        late.args(["--name", "late", "--supervised-by", "latecomer"])
            .args(["--network", "local", "--listen", "127.0.0.1:0"])
            .env("PROOFKIN_SUPERVISED_RUN", "stopped")
            .env("PROOFKIN_SUPERVISED_RUN_OF", &worker.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        if replaces {
            late.env("PROOFKIN_RESTART_PROFILE", "late");
        }
        let mut late = late.spawn().unwrap();
        let _input = late.stdin.take().unwrap();
        let ended = tokio::time::timeout(wait(), late.wait()).await;
        let ended = ended.expect("it runs the worker").unwrap();
        assert!(ended.success(), "{ended}");
        assert_eq!(worker.instance_process(), None, "it took the profile");
    }
    shutdown(&agent).await;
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
    let (agent, mut events, supervisor) = supervising("foreman", failing, waits).await;
    let (flaky, _) = worker_starting_with(&agent, "flaky");
    let mut changes = supervisor.subscribe();
    supervisor.start("flaky").await.unwrap();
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
        supervisor.stop("flaky").await.unwrap(),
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
    stop_all(&supervisor, &agent, &mut events).await;
    shutdown(&agent).await;
}
