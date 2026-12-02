mod common;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use common::wait;
use iroh::endpoint::presets;
use proofkin::audit::{AuditLog, AuditRecord};
use proofkin::llm::Ran;
use proofkin::plan::{Plan, SquadStore, StepState, run_plan};
use proofkin::protocol::{
    ALPN, ControlState, ControlStatus, Message, Origin, PeerPauseReport, write_message,
};
use proofkin::shares::ShareStore;
use proofkin::{
    Access, Agent, AgentConfig, Event, Executor, LlmTask, Network, Profile, Provider, SecretKey,
    TaskContext, TrustedPeer,
};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::{Semaphore, mpsc};
use tokio::time::{sleep, timeout};

fn local(name: &str, identity: SecretKey) -> AgentConfig {
    let mut config = AgentConfig::new(name, identity);
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config
}

fn grant(name: &str, addr: iroh::EndpointAddr, can_control: bool) -> TrustedPeer {
    TrustedPeer {
        name: name.into(),
        id: addr.id,
        addrs: addr.addrs,
        can_control,
        can_delegate: true,
        can_upgrade: false,
        paused: false,
        tasks_per_hour: 10,
        access: Access::ReadOnly,
        shares: vec!["data".into()],
        m365: None,
        github: None,
        agents: Vec::new(),
    }
}

async fn until(what: &str, mut condition: impl FnMut() -> bool) {
    timeout(wait(), async {
        while !condition() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

struct Gated {
    started: Semaphore,
    finish: Semaphore,
}

#[async_trait::async_trait]
impl Executor for Gated {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, _: &LlmTask, _: &TaskContext) -> anyhow::Result<Ran> {
        self.started.add_permits(1);
        self.finish.acquire().await?.forget();
        Ok(Ran::new("finished", None))
    }
}

struct Mesh {
    _home: tempfile::TempDir,
    profile: Profile,
    identity: SecretKey,
    boss: Agent,
    third: Agent,
    worker: Agent,
    boss_events: mpsc::UnboundedReceiver<Event>,
    model: Arc<Gated>,
}

impl Mesh {
    async fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "worker").unwrap();
        let identity = SecretKey::generate();
        let (boss, boss_events) = Agent::bind(local("boss", SecretKey::generate()))
            .await
            .unwrap();
        let (third, _) = Agent::bind(local("third", SecretKey::generate()))
            .await
            .unwrap();
        profile
            .update_trust(|trust| {
                trust.allow(grant("boss", boss.addr(), true));
                trust.allow(grant("third", third.addr(), false));
                Ok(())
            })
            .unwrap();
        let model = Arc::new(Gated {
            started: Semaphore::new(0),
            finish: Semaphore::new(0),
        });
        let worker = Self::bind(&profile, &identity, &model).await;
        boss.allow(grant("worker", worker.addr(), false));
        third.allow(grant("worker", worker.addr(), false));
        boss.connect(worker.addr()).await.unwrap();
        third.connect(worker.addr()).await.unwrap();
        until("all links", || {
            worker.peers().len() == 2
                && third.peers().len() == 1
                && boss.peers().iter().any(|peer| peer.can_control)
        })
        .await;
        Self {
            _home: home,
            profile,
            identity,
            boss,
            third,
            worker,
            boss_events,
            model,
        }
    }

    async fn bind(profile: &Profile, identity: &SecretKey, model: &Arc<Gated>) -> Agent {
        let mut config = local("worker", identity.clone());
        config.pause_profile = Some(profile.clone());
        config.trust = profile.trust().unwrap();
        let data = profile.data_folder();
        std::fs::create_dir_all(&data).unwrap();
        config.shares = ShareStore::with_data(data);
        config.executor = Some(model.clone());
        Agent::bind(config).await.unwrap().0
    }

    async fn control(&self, state: ControlState) -> ControlStatus {
        self.boss
            .request_peer_control("worker", state, false)
            .await
            .unwrap()
    }

    async fn stop(&self) {
        self.worker.shutdown().await;
        self.boss.shutdown().await;
        self.third.shutdown().await;
    }
}

async fn step_wait(agent: &Agent, text: &str) -> String {
    let plan = Plan::parse(text).unwrap();
    let squads = SquadStore::default();
    let (updates, mut seen) = mpsc::unbounded_channel();
    let run = run_plan(agent, &squads, &plan, |_, state| {
        if let StepState::WaitingForPeer { progress } = state {
            let _ = updates.send(progress.text.clone());
        }
    });
    timeout(wait(), async {
        tokio::select! {
            text = seen.recv() => text.unwrap(),
            states = run => panic!("the step did not wait: {states:?}"),
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn a_controlled_peer_on_standby_refuses_tasks_and_named_and_squad_steps_wait() {
    let mesh = Mesh::new().await;
    assert_eq!(
        mesh.control(ControlState::Offline).await,
        ControlStatus::Applied
    );
    let send = || {
        mesh.boss
            .send_task(
                mesh.worker.id(),
                LlmTask::new(Provider::Copilot, "build it"),
                None,
            )
            .err()
            .expect("standby must refuse the task before sending it")
            .to_string()
    };
    assert_eq!(send(), "worker is offline at your request.");
    let named = "build @worker Build it";
    assert_eq!(
        step_wait(&mesh.boss, named).await,
        "waiting for worker to come back online: it's offline at your request"
    );

    // The owner confirms the same state locally, without ever bringing the peer online.
    mesh.worker.set_paused(&mesh.profile, true).unwrap();
    until("standby without an active request from the boss", || {
        mesh.boss.peers().first().is_some_and(|peer| {
            peer.availability.standby && peer.availability.pause == Some(PeerPauseReport::Paused)
        })
    })
    .await;
    assert_eq!(send(), "worker is offline (standby).");
    assert_eq!(
        step_wait(&mesh.boss, named).await,
        "waiting for worker to come back online: it's offline (standby)"
    );
    assert_eq!(
        step_wait(&mesh.boss, "build #any Build it").await,
        "waiting for a member of #any to come back online: worker is offline (standby)"
    );
    assert_eq!(mesh.boss.pending_to(mesh.worker.id()), 0);
    mesh.stop().await;
}

#[tokio::test]
async fn a_controlled_peers_pause_is_attributed_only_while_the_request_is_in_effect() {
    let mesh = Mesh::new().await;
    assert_eq!(
        mesh.control(ControlState::Paused).await,
        ControlStatus::Applied
    );
    let plan = "build @worker Build it";
    assert_eq!(
        step_wait(&mesh.boss, plan).await,
        "waiting for worker to resume: paused at your request"
    );
    mesh.worker.set_paused(&mesh.profile, true).unwrap();
    until("the owner's pause report", || {
        mesh.boss
            .peers()
            .first()
            .is_some_and(|peer| peer.availability.pause == Some(PeerPauseReport::Paused))
    })
    .await;
    // An Applied reply to a no-op Pause doesn't transfer the owner's choice to the boss.
    assert_eq!(
        mesh.control(ControlState::Paused).await,
        ControlStatus::Applied
    );
    assert_eq!(
        step_wait(&mesh.boss, plan).await,
        "waiting for worker to resume: paused by its owner"
    );
    mesh.stop().await;
}

#[tokio::test]
async fn a_controlled_peer_paused_by_its_owner_still_names_its_owner() {
    let mesh = Mesh::new().await;
    mesh.worker.set_paused(&mesh.profile, true).unwrap();
    until("the owner's pause report", || {
        mesh.boss
            .peers()
            .first()
            .is_some_and(|peer| peer.availability.pause == Some(PeerPauseReport::Paused))
    })
    .await;
    assert_eq!(
        step_wait(&mesh.boss, "build @worker Build it").await,
        "waiting for worker to resume: paused by its owner"
    );
    mesh.stop().await;
}

#[tokio::test]
async fn a_request_without_control_permission_is_refused_on_the_wire() {
    let identity = SecretKey::generate();
    let mut config = local("worker", SecretKey::generate());
    config.trust.allow(grant(
        "boss",
        iroh::EndpointAddr::new(identity.public()),
        false,
    ));
    let (worker, _) = Agent::bind(config).await.unwrap();
    let endpoint = iroh::Endpoint::builder(presets::Minimal)
        .secret_key(identity)
        .bind_addr("127.0.0.1:0".parse::<SocketAddr>().unwrap())
        .unwrap()
        .bind()
        .await
        .unwrap();
    timeout(wait(), async {
        let conn = endpoint.connect(worker.addr(), ALPN).await.unwrap();
        let (mut send, recv) = conn.open_bi().await.unwrap();
        let hello = serde_json::from_value(serde_json::json!({
            "type": "hello", "name": "boss", "addr": endpoint.addr(), "can_control": true,
        }))
        .unwrap();
        write_message(&mut send, &hello).await.unwrap();
        write_message(
            &mut send,
            &Message::ControlRequest {
                request_id: 79,
                state: ControlState::Offline,
                now: true,
            },
        )
        .await
        .unwrap();
        let mut lines = BufReader::new(recv).lines();
        let hello: serde_json::Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert!(hello.get("can_control").is_none());
        loop {
            let line = lines.next_line().await.unwrap().unwrap();
            if let Message::ControlStatus { request_id, status } =
                serde_json::from_str(&line).unwrap()
            {
                assert_eq!(request_id, 79);
                assert_eq!(
                    status,
                    ControlStatus::Refused {
                        reason: "this agent does not allow control from boss".into(),
                    }
                );
                break;
            }
        }
    })
    .await
    .unwrap();
    assert!(!worker.paused() && !worker.standby());
    worker.shutdown().await;
    endpoint.close().await;
}

#[tokio::test]
async fn offline_when_idle_finishes_the_step_and_disconnects_only_noncontrollers() {
    let mesh = Mesh::new().await;
    let task = || LlmTask::new(Provider::Copilot, "build it");
    let step = mesh
        .third
        .send_task(
            mesh.worker.id(),
            task(),
            Some(Origin {
                run: Some("third-run".into()),
                step: Some("build".into()),
                task: None,
            }),
        )
        .unwrap();
    timeout(wait(), mesh.model.started.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    assert_eq!(
        mesh.control(ControlState::Offline).await,
        ControlStatus::Waiting { steps_left: 1 }
    );
    assert!(mesh.worker.paused());
    assert!(!mesh.worker.standby());
    assert_eq!(mesh.worker.peers().len(), 2);
    until("the drain and step name on the controller", || {
        mesh.boss.peers().first().is_some_and(|p| {
            p.availability.waiting_for_idle == Some(1)
                && p.availability.steps == ["step build of run third-run"]
        })
    })
    .await;
    mesh.model.finish.add_permits(1);
    assert!(
        timeout(wait(), step.finish(|_| {}))
            .await
            .unwrap()
            .unwrap()
            .ok
    );
    until("standby with just the controller connected", || {
        mesh.worker.standby()
            && mesh.worker.peers().len() == 1
            && mesh.third.peers().is_empty()
            && mesh.boss.peers().iter().any(|p| p.availability.standby)
    })
    .await;
    assert!(mesh.worker.connect(mesh.third.addr()).await.is_err());
    let refused = timeout(
        wait(),
        mesh.boss
            .rejoin_task(mesh.worker.id(), mesh.boss.new_task_id(), task(), None)
            .finish(|_| {}),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(refused.refused && refused.output.contains("standby"));
    assert_eq!(mesh.worker.broadcast("should not send"), 0);
    assert_eq!(
        mesh.control(ControlState::Online).await,
        ControlStatus::Applied
    );
    until("the third peer can connect again", || {
        mesh.third.peers().len() == 1
    })
    .await;
    assert!(!mesh.worker.paused() && !mesh.worker.standby());
    mesh.model.finish.add_permits(1);
    assert_eq!(
        mesh.boss.delegate(mesh.worker.id(), task()).await.unwrap(),
        "finished"
    );
    let audit = AuditLog::read_records(&mesh.profile.audit_path(), 10).unwrap();
    assert!(audit.iter().any(|item| matches!(item,
        AuditRecord::Control(record) if record.requester == Some(mesh.boss.id())
            && record.requested_by == "boss" && record.state == ControlState::Offline
            && record.status == ControlStatus::Applied
    )));
    mesh.stop().await;
}

#[tokio::test]
async fn standby_survives_restart_until_the_owner_brings_it_online() {
    let mut mesh = Mesh::new().await;
    assert_eq!(
        mesh.control(ControlState::Offline).await,
        ControlStatus::Applied
    );
    let controls: Vec<_> = std::iter::from_fn(|| mesh.boss_events.try_recv().ok())
        .filter_map(|event| match event {
            Event::PeerControl { warn: false, text } => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(
        controls,
        ["worker is going offline when idle", "worker went offline"]
    );
    assert!(mesh.profile.reload().unwrap().config.standby);
    mesh.worker.shutdown().await;
    until("the old process disconnected", || {
        mesh.boss.peers().is_empty() && mesh.third.peers().is_empty()
    })
    .await;
    mesh.worker = Mesh::bind(&mesh.profile, &mesh.identity, &mesh.model).await;
    assert!(mesh.worker.standby() && mesh.worker.paused());
    mesh.boss.connect(mesh.worker.addr()).await.unwrap();
    until("the controller sees standby after restart", || {
        mesh.boss.peers().iter().any(|p| p.availability.standby)
    })
    .await;
    assert_eq!(
        mesh.boss.peers()[0].pause().unwrap().to_string(),
        "worker is offline at your request."
    );
    assert!(mesh.worker.connect(mesh.third.addr()).await.is_err());
    // The local setting written by `proofkin online` is watched without restarting.
    mesh.profile.set_paused(false).unwrap();
    until("the owner brought the peer online", || {
        !mesh.worker.standby() && mesh.third.peers().len() == 1
    })
    .await;
    assert!(!mesh.profile.reload().unwrap().config.standby);
    mesh.stop().await;
}

#[tokio::test]
async fn the_owners_pause_cancels_a_drain_and_cannot_be_undone_by_a_controller() {
    let mut mesh = Mesh::new().await;
    let busy = mesh.worker.try_work_in_progress().unwrap();
    assert_eq!(
        mesh.control(ControlState::Offline).await,
        ControlStatus::Waiting { steps_left: 1 }
    );
    mesh.worker.set_paused(&mesh.profile, true).unwrap();
    drop(busy);
    until("the controller sees the owner ended the drain", || {
        let mut refused = false;
        while let Ok(event) = mesh.boss_events.try_recv() {
            if let Event::PeerControl { warn: true, text } = event {
                refused |= text.contains("owner chose");
            }
        }
        refused
    })
    .await;
    let error = mesh
        .boss
        .request_peer_control("worker", ControlState::Online, false)
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("owner chose to stay paused"),
        "{error}"
    );
    assert!(mesh.worker.paused() && !mesh.worker.standby());
    mesh.stop().await;
}

#[tokio::test]
async fn offline_now_reports_a_machine_stop_before_saying_goodbye() {
    let mesh = Mesh::new().await;
    let task = LlmTask::new(Provider::Copilot, "build it");
    let step = mesh.third.send_task(mesh.worker.id(), task, None).unwrap();
    timeout(wait(), mesh.model.started.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    assert_eq!(
        mesh.boss
            .request_peer_control("worker", ControlState::Offline, true)
            .await
            .unwrap(),
        ControlStatus::Applied
    );
    let result = timeout(wait(), step.finish(|_| {})).await.unwrap().unwrap();
    assert!(!result.ok && !result.refused);
    assert!(
        result
            .stopped
            .is_some_and(|why| why.contains("went offline"))
    );
    until("the third peer disconnected", || {
        mesh.third.peers().is_empty()
    })
    .await;
    mesh.stop().await;
}
