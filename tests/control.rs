mod common;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use common::wait;
use iroh::endpoint::presets;
use proofkin::account_proof::{AccountChecks, AccountLookup, AccountStatus};
use proofkin::audit::{AuditLog, AuditRecord};
use proofkin::llm::Ran;
use proofkin::plan::{self, Plan, SquadStore, StepState, run_plan};
use proofkin::protocol::{
    ALPN, ControlScope, ControlState, ControlStatus, LimitRanges, Message, Origin, PeerPauseReport,
    ResourceLimits, Waiting, write_message,
};
use proofkin::pulls::peer_review::ProfileReviewer;
use proofkin::schedule::{Launch, Outcome, Schedule, ScheduleStore, Scheduler};
use proofkin::shares::ShareStore;
use proofkin::trust::GithubAccount;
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
        own: false,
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
    home: tempfile::TempDir,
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
            home,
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
async fn a_plan_pauses_a_peer_until_an_online_step_brings_it_back() {
    let mesh = Mesh::new().await;
    let plan = Plan::parse(concat!(
        "p pause @worker\n",
        "w after p @worker:data Do it\n",
        "back after p online @worker",
    ))
    .unwrap();
    let mut waiting = Vec::new();
    mesh.model.finish.add_permits(1);
    let states = timeout(
        wait(),
        run_plan(&mesh.boss, &SquadStore::default(), &plan, |id, state| {
            if let StepState::WaitingForPeer { progress } = state {
                assert_eq!(id, "w");
                waiting.push(progress.text.clone());
            }
        }),
    )
    .await
    .unwrap();
    assert_eq!(
        waiting,
        ["waiting for worker to resume: paused at your request"]
    );
    for (id, message) in [
        ("p", "worker is paused"),
        ("back", "worker is online again"),
        ("w", "finished"),
    ] {
        let state = serde_json::to_value(&states[id]).unwrap();
        assert_eq!(state["output"], message, "{state}");
    }
    assert!(!mesh.worker.paused());
    assert_eq!(
        mesh.model.started.available_permits(),
        1,
        "only the model step went to the peer"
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
                origin: None,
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
async fn a_controller_sets_a_peers_limits_which_the_peer_keeps_in_its_own_profile() {
    let mut mesh = Mesh::new().await;
    let change = ResourceLimits {
        disk_floor: Some(20 << 30),
        cpu_ceiling: Some(85),
        ..ResourceLimits::default()
    };
    let applied = mesh
        .boss
        .request_peer_limits("worker", change, false)
        .await
        .unwrap();
    assert_eq!(applied, change);
    let config = mesh.profile.reload().unwrap().config;
    assert_eq!(config.effective_limits(), change);
    assert!(
        config.limits.is_empty(),
        "the owner's own limits stay as they were"
    );
    assert_eq!(config.boss_limits.unwrap().name, "boss");
    timeout(wait(), async {
        loop {
            if let Some(Event::PeerControl { warn, text }) = mesh.boss_events.recv().await
                && text.starts_with("worker's limits: ")
            {
                assert!(!warn);
                assert!(
                    text.contains("disk floor: 20 GiB; processor ceiling: 85%"),
                    "{text}"
                );
                break;
            }
        }
    })
    .await
    .expect("the boss's feed shows the peer's limits");

    // No change asks for the peer's limits; a reset starts again from its owner's.
    let asked = ResourceLimits::default();
    let read = mesh.boss.request_peer_limits("worker", asked, false).await;
    assert_eq!(read.unwrap(), change);
    let budget = ResourceLimits {
        machine_tasks: Some(2),
        ..ResourceLimits::default()
    };
    let reset = mesh.boss.request_peer_limits("worker", budget, true).await;
    assert_eq!(reset.unwrap(), budget);
    assert_eq!(
        mesh.profile.reload().unwrap().config.effective_limits(),
        budget
    );

    // Only a peer that grants control may ask; a bad value isn't sent.
    let error = mesh
        .third
        .request_peer_limits("worker", change, false)
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "worker does not allow control from this agent"
    );
    let bad = ResourceLimits {
        cpu_ceiling: Some(0),
        ..ResourceLimits::default()
    };
    assert!(
        mesh.boss
            .request_peer_limits("worker", bad, false)
            .await
            .is_err()
    );
    assert_eq!(
        mesh.profile.reload().unwrap().config.effective_limits(),
        budget
    );
    mesh.stop().await;
}

/// Issue #1107: a controlling boss sets a limit within the range its owner allows; past it,
/// the peer refuses naming the range; without a range the boss may only lower the load. The
/// boss's change stays apart from the owner's, the audit log names who made it, and the
/// owner's own change replaces it.
#[tokio::test]
async fn a_boss_sets_limits_only_within_the_owners_ranges_and_the_owners_change_replaces_them() {
    let mesh = Mesh::new().await;
    let ranges = LimitRanges {
        tasks_max: Some(4),
        ..LimitRanges::default()
    };
    mesh.profile.update_limit_ranges(&ranges, false).unwrap();
    let ask = |limits: ResourceLimits| mesh.boss.request_peer_limits("worker", limits, false);
    let tasks = |n| ResourceLimits {
        tasks: Some(n),
        ..ResourceLimits::default()
    };
    let load = || mesh.boss.peers().first().and_then(|peer| peer.load);

    assert_eq!(ask(tasks(3)).await.unwrap(), tasks(3));
    until("3 slots on the worker's card", || {
        load().is_some_and(|load| load.slots == 3)
    })
    .await;
    let over = ask(tasks(6)).await.unwrap_err().to_string();
    assert!(
        over.contains("tasks: 6 is over this agent's maximum of 4"),
        "{over}"
    );

    let lower = ResourceLimits {
        queue: Some(5),
        cpu_ceiling: Some(80),
        memory_floor: Some(3 << 30),
        ..ResourceLimits::default()
    };
    let mine = ResourceLimits {
        tasks: Some(3),
        ..lower
    };
    assert_eq!(ask(lower).await.unwrap(), mine);
    for (more, range) in [
        (
            ResourceLimits {
                queue: Some(11),
                ..ResourceLimits::default()
            },
            "queue: 11 is over this agent's maximum of 10",
        ),
        (
            ResourceLimits {
                cpu_ceiling: Some(95),
                ..ResourceLimits::default()
            },
            "processor ceiling: 95% is over this agent's maximum of 90%",
        ),
        (
            ResourceLimits {
                disk_floor: Some(1 << 30),
                ..ResourceLimits::default()
            },
            "disk floor: 1 GiB is under this agent's minimum of 10 GiB",
        ),
    ] {
        let error = ask(more).await.unwrap_err().to_string();
        assert!(error.contains(range), "{error}");
    }
    let config = mesh.profile.reload().unwrap().config;
    assert!(
        config.limits.is_empty(),
        "the owner's own stay as they were"
    );
    let boss = config.boss_limits.expect("the boss's changes, kept apart");
    assert_eq!((boss.name.as_str(), boss.limits), ("boss", mine));
    let audit = AuditLog::read_records(&mesh.profile.audit_path(), 10).unwrap();
    assert!(
        audit
            .iter()
            .any(|entry| matches!(entry, AuditRecord::Limits(record)
        if record.limits_by == "boss" && record.requester == Some(mesh.boss.id())
            && record.limits == tasks(3)))
    );

    // The owner's change replaces the boss's.
    mesh.profile.update_limits(&tasks(1), false).unwrap();
    let config = mesh.profile.reload().unwrap().config;
    let effective = config.effective_limits();
    assert_eq!((config.boss_limits, effective), (None, tasks(1)));
    until("the owner's 1 slot and queue of 10 on the card", || {
        load().is_some_and(|load| load.slots == 1 && load.queue_limit == Some(10))
    })
    .await;
    mesh.stop().await;
}

/// Issue #1614: how long a worker keeps its model session logs and its tasks' branches, and how
/// large it lets a worktree's build caches grow, are its owner's settings. A boss that is another
/// person's peer and may change the worker's limits changes them, reset included, but a request
/// that names the housekeeping limits too leaves those as the owner set them.
#[tokio::test]
async fn a_boss_cannot_change_the_housekeeping_limits_of_another_persons_peer() {
    use proofkin::housekeeping::Limits;
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "worker").unwrap();
    let identity = SecretKey::generate();
    let boss = iroh::EndpointAddr::new(identity.public());
    profile
        .update_trust(|trust| {
            trust.allow(grant("boss", boss.clone(), true));
            Ok(())
        })
        .unwrap();
    let own = proofkin::trust::Own::of(&profile);
    let trust = profile.trust().unwrap();
    assert!(
        trust.other_person(&own, &identity.public()).is_some(),
        "the boss is another person's peer"
    );
    let owners = Limits {
        session_days: Some(3),
        branch_days: Some(30),
        idle_cache_hours: Some(12),
        cache_cap: Some(20 << 30),
    };
    assert_eq!(profile.update_housekeeping(&owners, false).unwrap(), owners);
    let mut config = local("worker", SecretKey::generate());
    config.pause_profile = Some(profile.clone());
    config.trust = trust;
    let (worker, _) = Agent::bind(config).await.unwrap();
    let endpoint = iroh::Endpoint::builder(presets::Minimal)
        .secret_key(identity)
        .bind_addr("127.0.0.1:0".parse::<SocketAddr>().unwrap())
        .unwrap()
        .bind()
        .await
        .unwrap();
    let answer = timeout(wait(), async {
        let conn = endpoint.connect(worker.addr(), ALPN).await.unwrap();
        let (mut send, recv) = conn.open_bi().await.unwrap();
        let hello = serde_json::from_value(serde_json::json!({
            "type": "hello", "name": "boss", "addr": endpoint.addr(),
        }))
        .unwrap();
        write_message(&mut send, &hello).await.unwrap();
        // It resets the limits, and asks to keep session logs a year and to cap no cache.
        let request = serde_json::json!({
            "type": "limits_request",
            "request_id": 7,
            "reset": true,
            "limits": {
                "tasks": 1,
                "session_days": 365,
                "branch_days": 365,
                "idle_cache_hours": 8760,
                "cache_cap": 1,
            },
        });
        let mut line = serde_json::to_vec(&request).unwrap();
        line.push(b'\n');
        send.write_all(&line).await.unwrap();
        let mut lines = BufReader::new(recv).lines();
        loop {
            let line = lines.next_line().await.unwrap().unwrap();
            if let Ok(Message::LimitsStatus {
                request_id: 7,
                limits,
                refused,
            }) = serde_json::from_str(&line)
            {
                break (limits, refused);
            }
        }
    })
    .await
    .unwrap();
    let tasks = ResourceLimits {
        tasks: Some(1),
        ..ResourceLimits::default()
    };
    assert_eq!(answer, (Some(tasks), None), "the boss changes the limits");
    let config = profile.reload().unwrap().config;
    assert_eq!(config.effective_limits(), tasks);
    assert_eq!(
        config.housekeeping, owners,
        "but not how long the worker keeps what its tasks leave"
    );
    worker.shutdown().await;
    endpoint.close().await;
}

/// Issue #1114: the boss's capacity proposal is applied by the boss only with automatic limits
/// on and within the owner's ranges; out of range, or with automatic limits off, nothing is
/// applied and the proposal, with its evidence, goes to the peer for its owner to apply.
#[tokio::test]
async fn a_capacity_proposal_is_applied_within_range_with_automatic_limits_and_offered_otherwise() {
    use proofkin::capacity::{self, LimitProposal};
    let mesh = Mesh::new().await;
    let ranges = LimitRanges {
        tasks_max: Some(4),
        ..LimitRanges::default()
    };
    mesh.profile.update_limit_ranges(&ranges, false).unwrap();
    // The boss checks a proposal against the ranges the peer last reported with its machine.
    until("the owner's range at the boss", || {
        let peers = mesh.boss.peers();
        let machine = peers.first().and_then(|peer| peer.machine.as_ref());
        machine.is_none_or(|machine| {
            machine
                .owner
                .as_ref()
                .is_some_and(|owner| owner.bounds.tasks_max == 4)
        })
    })
    .await;
    let tasks = |n| ResourceLimits {
        tasks: Some(n),
        ..ResourceLimits::default()
    };
    let proposal = |n| LimitProposal {
        peer: "worker".into(),
        limits: tasks(n),
        text: format!("suggest worker run {n} tasks at once"),
        evidence: vec!["worker's tasks waited in 8 of 10 looks".into()],
    };
    let effective = || mesh.profile.reload().unwrap().config.effective_limits();
    let received = || {
        let proposals = mesh.worker.limit_proposals();
        proposals
            .first()
            .map(|r| (r.from.clone(), r.proposal.clone()))
    };

    // Off (the default): nothing is applied; the owner gets it.
    let off = capacity::act(&mesh.boss, &proposal(3), false).await;
    let why = "automatic limits are off".to_owned();
    assert_eq!(off, capacity::Outcome::Offered { why });
    until("the proposal at the worker", || received().is_some()).await;
    assert_eq!(received(), Some(("boss".to_owned(), proposal(3))));
    assert_eq!(effective(), ResourceLimits::default(), "nothing applied");

    // On and within the owner's range: the boss applies it.
    let on = capacity::act(&mesh.boss, &proposal(3), true).await;
    assert_eq!(on, capacity::Outcome::Applied);
    assert_eq!(effective(), tasks(3));

    // On but over the owner's maximum: not applied; it goes to the owner with why.
    let over = capacity::act(&mesh.boss, &proposal(6), true).await;
    let capacity::Outcome::Offered { why } = over else {
        panic!("offered to the owner: {over:?}");
    };
    assert!(why.contains("maximum of 4"), "{why}");
    until("the newer proposal at the worker", || {
        received().is_some_and(|(_, p)| p.limits == tasks(6))
    })
    .await;
    assert_eq!(
        effective(),
        tasks(3),
        "the boss's change within range stays"
    );
    mesh.stop().await;
}

/// Issue #1107: a grant for availability only lets the boss set the peer's availability and
/// refuses its limit changes; one for limits only does the opposite. The boss learns what
/// the grant covers.
#[tokio::test]
async fn a_grant_for_availability_only_refuses_limit_changes() {
    let mesh = Mesh::new().await;
    let boss = mesh.boss.id();
    let scope = |availability, limits| ControlScope {
        availability,
        limits,
    };
    let grant_only = |covers: ControlScope| {
        mesh.profile
            .update_trust(|trust| {
                trust.set_control_scope(&boss, covers);
                Ok(())
            })
            .unwrap();
    };
    let change = ResourceLimits {
        tasks: Some(1),
        ..ResourceLimits::default()
    };

    grant_only(scope(true, false));
    until("the boss learns the grant covers availability only", || {
        mesh.boss
            .peers()
            .first()
            .is_some_and(|peer| peer.control_scope == scope(true, false))
    })
    .await;
    let error = mesh
        .boss
        .request_peer_limits("worker", change, false)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error
            .contains("this agent does not allow boss to change its limits, only its availability"),
        "{error}"
    );
    assert!(mesh.profile.reload().unwrap().config.boss_limits.is_none());
    assert_eq!(
        mesh.control(ControlState::Paused).await,
        ControlStatus::Applied
    );

    grant_only(scope(false, true));
    until("the boss learns the grant covers limits only", || {
        mesh.boss
            .peers()
            .first()
            .is_some_and(|peer| peer.control_scope == scope(false, true))
    })
    .await;
    let refused = mesh
        .boss
        .request_peer_control("worker", ControlState::Online, false)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("this agent does not allow boss to set its availability, only its limits"),
        "{refused}"
    );
    let applied = mesh.boss.request_peer_limits("worker", change, false).await;
    assert_eq!(applied.unwrap(), change);
    mesh.stop().await;
}

/// Issue #1107: a worker runs as many peers' tasks at once as its owner's `--tasks` says,
/// queues `--queue` more, and refuses a task past its full queue with the reason; the boss's
/// card shows the limits, and a larger `--tasks` starts the queued task.
#[tokio::test]
async fn a_worker_runs_its_owners_tasks_at_once_and_refuses_a_task_past_its_full_queue() {
    let mesh = Mesh::new().await;
    let limits = ResourceLimits {
        tasks: Some(1),
        queue: Some(1),
        ..ResourceLimits::default()
    };
    mesh.profile.update_limits(&limits, false).unwrap();
    let load = || mesh.boss.peers().first().and_then(|peer| peer.load);
    until("1 slot and a queue of 1 on the worker's card", || {
        load().is_some_and(|load| load.slots == 1 && load.queue_limit == Some(1))
    })
    .await;
    let send = || {
        let task = LlmTask::new(Provider::Copilot, "build it");
        mesh.boss.send_task(mesh.worker.id(), task, None).unwrap()
    };
    let first = send();
    timeout(wait(), mesh.model.started.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    let second = send();
    until("one task running and one queued", || {
        load().is_some_and(|load| load.running == 1 && load.queued == 1)
    })
    .await;
    assert!(load().unwrap().queue_full());
    let third = timeout(wait(), send().finish(|_| {}))
        .await
        .unwrap()
        .unwrap();
    assert!(third.refused && !third.ok);
    assert_eq!(third.output, "worker's queue is full: 1 of 1");
    assert_eq!(
        mesh.model.started.available_permits(),
        0,
        "the queued task waits for the slot"
    );

    let two = ResourceLimits {
        tasks: Some(2),
        ..ResourceLimits::default()
    };
    mesh.profile.update_limits(&two, false).unwrap();
    timeout(wait(), mesh.model.started.acquire())
        .await
        .expect("two at once: the queued task starts")
        .unwrap()
        .forget();
    mesh.model.finish.add_permits(2);
    for task in [first, second] {
        let done = timeout(wait(), task.finish(|_| {})).await.unwrap().unwrap();
        assert!(done.ok, "{}", done.output);
    }
    mesh.stop().await;
}

/// Issue #1107: a step pinned to a peer whose queue is full waits at the boss, saying so,
/// instead of failing, and goes when the queue has room.
#[tokio::test]
async fn a_step_pinned_to_a_peer_with_a_full_queue_waits_at_the_boss_and_starts_when_there_is_room()
{
    let mesh = Mesh::new().await;
    let limits = ResourceLimits {
        tasks: Some(1),
        queue: Some(0),
        ..ResourceLimits::default()
    };
    mesh.profile.update_limits(&limits, false).unwrap();
    let load = || mesh.boss.peers().first().and_then(|peer| peer.load);
    until("1 slot and no queue on the worker's card", || {
        load().is_some_and(|load| load.slots == 1 && load.queue_limit == Some(0))
    })
    .await;
    let task = LlmTask::new(Provider::Copilot, "build it");
    let busy = mesh.third.send_task(mesh.worker.id(), task, None).unwrap();
    timeout(wait(), mesh.model.started.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    until("the boss sees the full queue", || {
        load().is_some_and(|load| load.queue_full())
    })
    .await;

    let (updates, mut seen) = mpsc::unbounded_channel();
    let boss = mesh.boss.clone();
    let run = tokio::spawn(async move {
        let plan = Plan::parse("build @worker:data Build it").unwrap();
        run_plan(&boss, &SquadStore::default(), &plan, |_, state| {
            if let StepState::WaitingForPeer { progress } = state {
                let _ = updates.send(progress.text.clone());
            }
        })
        .await
    });
    let waiting = timeout(wait(), seen.recv()).await.unwrap().unwrap();
    assert_eq!(waiting, "waiting: worker's queue is full, 0 of 0");
    assert_eq!(
        mesh.model.started.available_permits(),
        0,
        "the step waits at the boss"
    );

    mesh.model.finish.add_permits(2);
    let done = timeout(wait(), busy.finish(|_| {})).await.unwrap().unwrap();
    assert!(done.ok, "{}", done.output);
    let states = timeout(wait(), run).await.unwrap().unwrap();
    let state = serde_json::to_value(&states["build"]).unwrap();
    assert_eq!(state["output"], "finished", "{state}");
    mesh.stop().await;
}

#[tokio::test]
async fn a_limits_request_without_control_permission_is_refused_on_the_wire() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "worker").unwrap();
    let identity = SecretKey::generate();
    let mut config = local("worker", SecretKey::generate());
    config.trust.allow(grant(
        "boss",
        iroh::EndpointAddr::new(identity.public()),
        false,
    ));
    config.pause_profile = Some(profile.clone());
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
        let limits = ResourceLimits {
            machine_tasks: Some(1),
            ..ResourceLimits::default()
        };
        let request = Message::LimitsRequest {
            request_id: 81,
            limits,
            reset: false,
        };
        write_message(&mut send, &request).await.unwrap();
        let mut lines = BufReader::new(recv).lines();
        loop {
            let line = lines.next_line().await.unwrap().unwrap();
            if let Message::LimitsStatus {
                request_id,
                limits,
                refused,
            } = serde_json::from_str(&line).unwrap()
            {
                assert_eq!((request_id, limits), (81, None));
                assert_eq!(
                    refused.as_deref(),
                    Some("this agent does not allow control from boss")
                );
                break;
            }
        }
    })
    .await
    .unwrap();
    assert!(profile.reload().unwrap().config.limits.is_empty());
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
                plan: None,
                step: Some("build".into()),
                task: None,
                repair: None,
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
async fn a_plan_waits_for_standby_and_the_peer_audits_the_run_and_step() {
    let mesh = Mesh::new().await;
    let boss = Profile::open_in(mesh.home.path(), "boss").unwrap();
    let task = mesh
        .third
        .send_task(
            mesh.worker.id(),
            LlmTask::new(Provider::Copilot, "Build it"),
            None,
        )
        .unwrap();
    timeout(wait(), mesh.model.started.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    let ready = plan::start(&mesh.boss, &boss, "track: off\nnight offline @worker").unwrap();
    let (progress_tx, mut progress_rx) = mpsc::unbounded_channel();
    let run = ready.run(&mesh.boss, |_, state| {
        if let StepState::Running {
            peer: _,
            progress: Some(progress),
        } = state
        {
            let _ = progress_tx.send((progress.text.clone(), progress.waiting));
        }
        if state.finished() {
            assert!(mesh.worker.standby());
        }
    });
    tokio::pin!(run);
    timeout(wait(), async {
        tokio::select! {
            biased;
            finished = &mut run => panic!("the plan finished while the peer was busy: {:?}", finished.steps),
            // The step waits for the peer's work: no model or check runs for it.
            progress = progress_rx.recv() => assert_eq!(
                progress,
                Some((
                    "waiting for worker to finish 1 step before it goes offline".to_owned(),
                    Some(Waiting::Peer),
                ))
            ),
        }
    }).await.unwrap();
    assert!(mesh.worker.paused() && !mesh.worker.standby());
    mesh.model.finish.add_permits(1);
    let (result, run) = timeout(wait(), async { tokio::join!(task.finish(|_| {}), run) })
        .await
        .unwrap();
    assert!(
        result.unwrap().ok,
        "the already-running task was allowed to finish"
    );
    let night = serde_json::to_value(&run.steps[0].state).unwrap();
    assert_eq!(night["output"], "worker went offline", "{night}");
    let checks = run.verify(None);
    assert_eq!(checks.len(), 1);
    assert!(checks[0].1.is_ok(), "{checks:?}");
    assert_eq!(
        step_wait(&mesh.boss, "work @worker:data Do it").await,
        "waiting for worker to come back online: it's offline at your request"
    );

    let audit = AuditLog::read_records(&mesh.profile.audit_path(), 10).unwrap();
    for status in [
        ControlStatus::Waiting { steps_left: 1 },
        ControlStatus::Applied,
    ] {
        assert!(audit.iter().any(|entry| matches!(entry, AuditRecord::Control(record)
            if record.requester == Some(mesh.boss.id())
                && record.state == ControlState::Offline && record.status == status
                && record.origin.as_ref().is_some_and(|origin| {
                    origin.run == run.id && origin.step == "night"
                        && origin.to_string() == format!("asked by plan run {} step night", run.id)
                })
        )), "{audit:?}");
    }
    mesh.stop().await;
}

#[tokio::test]
async fn the_plan_check_requires_control_permission_and_warns_when_disconnected() {
    let mut mesh = Mesh::new().await;
    mesh.boss.allow(grant("third", mesh.third.addr(), false));
    mesh.third.allow(grant("boss", mesh.boss.addr(), false));
    mesh.boss.connect(mesh.third.addr()).await.unwrap();
    until("the boss sees a peer without a control grant", || {
        mesh.boss
            .peers()
            .iter()
            .any(|p| p.name == "third" && !p.can_control)
    })
    .await;
    let profile = Profile::open_in(mesh.home.path(), "boss").unwrap();
    let server = proofkin::ui::start(
        mesh.boss.clone(),
        std::mem::replace(&mut mesh.boss_events, mpsc::unbounded_channel().1),
        proofkin::ui::UiInfo {
            network: Network::Local,
            serving: false,
            access: Access::ReadOnly,
            workspace: profile.data_folder(),
            profile,
            providers: Vec::new(),
            accounts: Vec::new(),
            workers: None,
        },
        None,
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(rustls::RootCertStore::empty())
    .with_no_client_auth();
    let client = reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .no_proxy()
        .timeout(wait())
        .build()
        .unwrap();
    let (base, auth) = server.url.split_once("#t=").unwrap();
    let check = |peer| {
        let request = client
            .post(format!("{base}api/plans/check"))
            .bearer_auth(auth)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(
                serde_json::json!({"text": format!("track: off\nnight offline @{peer}")})
                    .to_string(),
            );
        async move {
            let reply = request
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .text()
                .await
                .unwrap();
            serde_json::from_str::<serde_json::Value>(&reply).unwrap()
        }
    };
    let denied = check("third").await;
    assert_eq!(denied["ok"], false, "{denied}");
    assert!(denied["problems"].as_array().unwrap().iter().any(|p| p["error"] == true
        && p["step"] == "night" && p["message"] == "third doesn't let boss take it online, paused or offline: run `proofkin peers control boss on` on its machine"));
    let allowed = check("worker").await;
    assert_eq!(allowed["ok"], true, "{allowed}");
    let missing = check("away").await;
    assert_eq!(missing["ok"], true, "{missing}");
    assert!(
        missing["problems"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["error"] == false
                && p["step"] == "night"
                && p["message"] == "away is not connected")
    );
    mesh.stop().await;
    server.stopped().await.unwrap();
}

#[tokio::test]
async fn a_due_schedule_runs_an_offline_plan() {
    let mesh = Mesh::new().await;
    let boss = Profile::open_in(mesh.home.path(), "boss").unwrap();
    let path = boss.schedules_path();
    let schedule = Schedule::new(
        "night",
        "every 5m",
        "track: off\nnight offline @worker",
        "plan",
    )
    .unwrap();
    let due = schedule.next_run().unwrap();
    ScheduleStore::update(&path, |store| {
        store.add(schedule);
        Ok(())
    })
    .unwrap();
    let agent = mesh.boss.clone();
    let runs = boss.runs_dir();
    let launch: Launch = Arc::new(move |schedule| {
        let ready = plan::ReadyRun::for_schedule(&agent, &boss, &schedule)?;
        let agent = agent.clone();
        Ok(Box::pin(async move {
            let run = ready.run(&agent, |_, _| {}).await;
            Outcome::from_run(&run)
        }))
    });
    let scheduler = Scheduler::new(path.clone(), launch);
    assert!(
        scheduler
            .run_due(&(due - chrono::Duration::seconds(1)))
            .is_empty()
    );
    assert!(!mesh.worker.standby());
    assert_eq!(scheduler.run_due(&due), ["night"]);
    until("the schedule's saved run", || {
        ScheduleStore::load(&path)
            .unwrap()
            .get("night")
            .unwrap()
            .last_run_id
            .is_some()
    })
    .await;
    let saved = ScheduleStore::load(&path).unwrap();
    let night = saved.get("night").unwrap();
    assert_eq!(night.last_status(), Some("unverified"));
    let run =
        proofkin::runs::RunRecord::load(&runs, night.last_run_id.as_deref().unwrap()).unwrap();
    assert_eq!(run.schedule.as_deref(), Some("night"));
    assert_eq!(run.via.as_deref(), Some("Schedule"));
    assert_eq!(night.recent_runs[0].id, run.id);
    assert!(mesh.worker.standby());
    mesh.stop().await;
}

fn test_scheduler(
    home: &std::path::Path,
    when: &str,
    created: chrono::DateTime<chrono::Local>,
) -> Scheduler {
    let profile = Profile::open_in(&home.join("profiles"), "boss").unwrap();
    let mut schedule = Schedule::new("smoke", when, "check @worker Check", "").unwrap();
    schedule.created_unix = created.timestamp();
    let mut store = ScheduleStore::default();
    store.add(schedule);
    store.save(&profile.schedules_path()).unwrap();
    Scheduler::new(
        profile.schedules_path(),
        Arc::new(|_| {
            Ok(Box::pin(async {
                Outcome {
                    verdict: "PASS: checked".into(),
                    run_id: Some("run-1".into()),
                    all_steps_done: None,
                }
            }))
        }),
    )
}

async fn finished_schedule(scheduler: &Scheduler) -> Schedule {
    until("the run to finish", || !scheduler.is_running("smoke")).await;
    ScheduleStore::load(scheduler.path())
        .unwrap()
        .schedules
        .remove(0)
}

#[tokio::test]
async fn a_ninety_minute_run_skips_the_hour_even_if_no_tick_saw_it_due() {
    let home = tempfile::tempdir().unwrap();
    let end = chrono::Local::now();
    let start = end - chrono::Duration::minutes(90);
    let slot = start - chrono::Duration::seconds(20);
    let hour = chrono::Duration::hours(1);
    let scheduler = test_scheduler(home.path(), "every 1h", slot - hour);
    assert_eq!(scheduler.run_due(&start), ["smoke"]);
    // The next tick isn't until after the run has ended.
    let saved = finished_schedule(&scheduler).await;
    assert_eq!(saved.last_skip.unwrap().due_unix, (slot + hour).timestamp());
    assert_eq!(saved.last_run_id.as_deref(), Some("run-1"));
    assert!(scheduler.run_due(&end).is_empty());
    let next = slot + hour * 2;
    assert!(
        scheduler
            .run_due(&(next - chrono::Duration::seconds(1)))
            .is_empty()
    );
    assert_eq!(scheduler.run_due(&next), ["smoke"]);
    assert!(finished_schedule(&scheduler).await.last_skip.is_none());
}

#[tokio::test]
async fn a_daily_run_past_the_next_noon_waits_until_the_following_day() {
    let home = tempfile::tempdir().unwrap();
    let noon = chrono::Local::now()
        .date_naive()
        .and_hms_opt(12, 0, 0)
        .unwrap()
        .and_local_timezone(chrono::Local)
        .unwrap();
    let day = chrono::Days::new(1);
    let scheduler = test_scheduler(
        home.path(),
        "daily 12:00",
        noon - chrono::Duration::hours(1),
    );
    assert_eq!(scheduler.run_due(&noon), ["smoke"]);
    // Before yielding to the run, tick a few minutes after tomorrow's slot.
    let due = noon + day;
    let late = due + chrono::Duration::minutes(5);
    assert!(scheduler.run_due(&late).is_empty());
    let held = ScheduleStore::load(scheduler.path()).unwrap();
    let held = held.get("smoke").unwrap();
    assert_eq!(held.next_run(), Some(due + day));
    assert_eq!(held.last_status(), Some("running"));
    let saved = finished_schedule(&scheduler).await;
    assert_eq!(saved.last_skip.unwrap().due_unix, due.timestamp());
    assert!(scheduler.run_due(&late).is_empty());
    assert_eq!(scheduler.run_due(&(due + day)), ["smoke"]);
    finished_schedule(&scheduler).await;
}

#[tokio::test]
async fn slots_missed_while_off_run_once_at_start_without_shifting_the_next_slot() {
    let home = tempfile::tempdir().unwrap();
    let now = chrono::Local::now();
    let created = now - chrono::Duration::minutes(210);
    let scheduler = test_scheduler(home.path(), "every 1h", created);
    assert_eq!(scheduler.run_due(&now), ["smoke"]);
    let saved = finished_schedule(&scheduler).await;
    assert!(saved.last_skip.is_none());
    assert!(!saved.due(&now));
    assert!(
        scheduler
            .run_due(&(now + chrono::Duration::seconds(30)))
            .is_empty()
    );
    assert_eq!(
        scheduler.run_due(&(now + chrono::Duration::minutes(30))),
        ["smoke"]
    );
    finished_schedule(&scheduler).await;
}

#[test]
fn schedule_add_help_distinguishes_an_overlap_from_agent_downtime() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
        .args(["schedule", "add", "--help"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let help = String::from_utf8(out.stdout).unwrap();
    let help = help.split_whitespace().collect::<Vec<_>>().join(" ");
    for rule in [
        "agent's local time",
        "checked before saving",
        "first valid minute after the gap",
        "only at its first occurrence",
        "Slots due while the previous run is still going are skipped",
        "first scheduled slot after it ends",
        "once at startup",
    ] {
        assert!(help.contains(rule), "missing {rule}: {help}");
    }
}

/// Windows before 10 1903 has no ICU DLL: a program that imports it doesn't start there.
#[cfg(windows)]
#[test]
fn the_program_starts_on_windows_without_icu() {
    let program = std::fs::read(env!("CARGO_BIN_EXE_proofkin")).unwrap();
    let imports = |dll: &str| {
        program
            .split(|b| *b == 0)
            .any(|name| name.eq_ignore_ascii_case(dll.as_bytes()))
    };
    assert!(imports("kernel32.dll"), "import names are found");
    assert!(!imports("icu.dll"));
}

#[test]
fn schedule_list_reports_step_results_for_plans_without_claims() {
    use proofkin::schedule::ScheduleLink;

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(&home.path().join("profiles"), "boss").unwrap();
    let mut store = ScheduleStore::default();
    for (name, result) in [
        ("morning", "NO CLAIMS: 1/1 steps done"),
        ("active", "running"),
        ("stopped", "CANCELLED: 0/0 claims proven, 0/1 steps done"),
    ] {
        let mut schedule = Schedule::new(name, "every 1h", "check @worker Check", "").unwrap();
        schedule.last_result = Some(result.into());
        store.add(schedule);
    }
    let path = profile.schedules_path();
    store.add(Schedule::new("night", "every 1h", "check @worker Check", "").unwrap());
    store.save(&path).unwrap();
    for (id, done) in [("first", false), ("second", true), ("third", false)] {
        let link = ScheduleStore::update(&path, |store| {
            let s = store.get_mut("night").unwrap();
            s.last_run_unix = Some(s.created_unix);
            s.last_result = Some("running".into());
            Ok(ScheduleLink::of(s))
        })
        .unwrap();
        let outcome = Outcome {
            run_id: Some(id.into()),
            verdict: format!("NO CLAIMS: {}/1 steps done", u8::from(done)),
            all_steps_done: Some(done),
        };
        link.record(&path, &outcome).unwrap();
    }
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
        .args(["schedule", "list", "--profile", "boss"])
        .env("PROOFKIN_HOME", home.path())
        .env("PROOFKIN_SECRET_STORE", "file")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let list = String::from_utf8(out.stdout).unwrap();
    assert!(list.contains("last: failed - NO CLAIMS: 0/1"), "{list}");
    assert!(list.contains("last: unverified - NO CLAIMS: 1/1"), "{list}");
    assert!(list.contains("last: running"), "{list}");
    assert!(list.contains("last: CANCELLED: 0/0"), "{list}");
    assert!(
        list.lines()
            .any(|line| line.ends_with("earlier (newest first): unverified, failed")),
        "{list}"
    );
}

#[tokio::test]
async fn schedule_list_shows_the_latest_skipped_slot_and_why() {
    let home = tempfile::tempdir().unwrap();
    let start = chrono::Local::now();
    let hour = chrono::Duration::hours(1);
    let scheduler = test_scheduler(home.path(), "every 1h", start - hour);
    assert_eq!(scheduler.run_due(&start), ["smoke"]);
    let due = start + hour * 2;
    assert!(
        scheduler
            .run_due(&(due + chrono::Duration::minutes(7)))
            .is_empty()
    );
    finished_schedule(&scheduler).await;
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
        .args(["schedule", "list", "--profile", "boss"])
        .env("PROOFKIN_HOME", home.path())
        .env("PROOFKIN_SECRET_STORE", "file")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let list = String::from_utf8(out.stdout).unwrap();
    let zone = proofkin::schedule::local_zone_name().unwrap_or_else(|| "local".into());
    // No web UI told the agent's zone: the shell's isn't shown as the agent's.
    assert!(
        list.contains(&format!(
            "Agent time: unknown (no web UI told it); times are in this shell's zone, {zone} \
             (now UTC"
        )),
        "{list}"
    );
    assert!(
        list.contains(&format!(
            "next: {}",
            (due + hour).format("%a %Y-%m-%d %H:%M UTC%:z")
        )),
        "{list}"
    );
    let expected = format!(
        "Skipped {}: the run before was still going",
        due.format("%a %Y-%m-%d %H:%M UTC%:z")
    );
    assert!(list.contains(&expected), "{list}");
    assert!(list.contains("run: PASS: checked"), "{list}");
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

/// What `proofkin share reviews acme/app <state> --for boss` prints for the profile `worker`
/// kept under `home`.
async fn share_reviews(home: &std::path::Path, state: &str) -> String {
    share_reviews_for(home, state, "boss").await
}

/// [`share_reviews`] for the peers `names`.
async fn share_reviews_for(home: &std::path::Path, state: &str, names: &str) -> String {
    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
        .args(["share", "reviews", "acme/app", state])
        .args(["--for", names, "--profile", "worker"])
        .env("PROOFKIN_HOME", home)
        .env("PROOFKIN_SECRET_STORE", "file")
        .output()
        .await
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

#[tokio::test]
async fn sharing_reviews_reaches_a_connected_boss_from_the_running_agent() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(&home.path().join("profiles"), "worker").unwrap();
    profile.set_github("ada", "github.com").unwrap();
    let (boss, mut boss_events) = Agent::bind(local("boss", SecretKey::generate()))
        .await
        .unwrap();
    profile
        .update_trust(|trust| {
            trust.allow(grant("boss", boss.addr(), false));
            Ok(())
        })
        .unwrap();
    let mut config = local("worker", SecretKey::generate());
    config.trust = profile.trust().unwrap();
    config.shares = profile.shares().unwrap();
    config.reviewer = Some(Arc::new(ProfileReviewer::new(profile.clone(), None)));
    let (worker, _worker_events) = Agent::bind(config).await.unwrap();
    let _running = profile.lock_instance().unwrap();
    // Without `watch_shares`, only the command's request can tell the agent.
    worker.watch_peer_control_commands(profile.clone(), None);
    boss.allow(grant("worker", worker.addr(), false));
    boss.connect(worker.addr()).await.unwrap();
    until("the link", || {
        worker.peers().len() == 1 && boss.peers().len() == 1
    })
    .await;
    assert!(boss.review_offers().is_empty());
    while boss_events.try_recv().is_ok() {}

    let on = share_reviews(home.path(), "on").await;
    until("the boss to hear of the reviews", || {
        boss.review_offers().iter().any(|(id, _, infos)| {
            *id == worker.id()
                && infos
                    .iter()
                    .any(|i| i.repo == "acme/app" && i.login == "ada")
        })
    })
    .await;
    let off = share_reviews(home.path(), "off").await;
    until("the boss to hear that they stopped", || {
        boss.review_offers().is_empty()
    })
    .await;

    // On the connection they had: nobody reconnected to learn it.
    while let Ok(event) = boss_events.try_recv() {
        assert!(
            !matches!(
                event,
                Event::PeerConnected { .. } | Event::PeerDisconnected { .. }
            ),
            "{event:?}"
        );
    }
    for said in [&on, &off] {
        assert!(said.contains("The running agent took the change"), "{said}");
    }
    assert!(on.contains("  boss can use these reviews."), "{on}");
    assert!(!off.contains("these reviews"), "{off}");
    worker.shutdown().await;
    boss.shutdown().await;
}

/// GitHub, for a boss that checks its peers' accounts: none of them proves one here.
struct NoProof;

#[async_trait::async_trait]
impl AccountLookup for NoProof {
    async fn status(&self, _: &GithubAccount) -> Result<AccountStatus, String> {
        Err("not asked here".into())
    }

    async fn signing_keys(&self, _: &GithubAccount) -> Result<Vec<String>, String> {
        Err("not asked here".into())
    }
}

/// `share reviews` says of each peer it names what became of the offer: carol's agent checks
/// accounts and has no proof of the worker's, away isn't connected, old runs a release that
/// doesn't answer, and nobody isn't on the allowlist.
#[tokio::test]
async fn sharing_reviews_says_for_each_peer_what_is_missing_or_why_it_didnt_say() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(&home.path().join("profiles"), "worker").unwrap();
    profile.set_github("ada", "github.com").unwrap();
    let mut carol = local("carol", SecretKey::generate());
    carol.accounts = Some(AccountChecks {
        lookup: Some(Arc::new(NoProof)),
        ..AccountChecks::default()
    });
    let (carol, _carol_events) = Agent::bind(carol).await.unwrap();
    let old = SecretKey::generate();
    let away = iroh::EndpointAddr::new(SecretKey::generate().public());
    profile
        .update_trust(|trust| {
            trust.allow(grant("carol", carol.addr(), false));
            trust.allow(grant("away", away, false));
            trust.allow(grant("old", iroh::EndpointAddr::new(old.public()), false));
            Ok(())
        })
        .unwrap();
    let mut config = local("worker", SecretKey::generate());
    config.trust = profile.trust().unwrap();
    config.shares = profile.shares().unwrap();
    config.reviewer = Some(Arc::new(ProfileReviewer::new(profile.clone(), None)));
    let (worker, _worker_events) = Agent::bind(config).await.unwrap();
    let _running = profile.lock_instance().unwrap();
    worker.watch_peer_control_commands(profile.clone(), None);
    carol.allow(grant("worker", worker.addr(), false));
    carol.connect(worker.addr()).await.unwrap();
    // It says hello, reads what it is sent and answers nothing.
    let endpoint = iroh::Endpoint::builder(presets::Minimal)
        .secret_key(old)
        .bind_addr("127.0.0.1:0".parse::<SocketAddr>().unwrap())
        .unwrap()
        .bind()
        .await
        .unwrap();
    let conn = endpoint.connect(worker.addr(), ALPN).await.unwrap();
    let (mut send, recv) = conn.open_bi().await.unwrap();
    let hello = serde_json::from_value(serde_json::json!({
        "type": "hello", "name": "old", "version": "0.56.40", "addr": endpoint.addr(),
    }))
    .unwrap();
    write_message(&mut send, &hello).await.unwrap();
    let reading = tokio::spawn(async move {
        let mut lines = BufReader::new(recv).lines();
        while let Ok(Some(_)) = lines.next_line().await {}
    });
    until("the links", || worker.peers().len() == 2).await;

    let said = share_reviews_for(home.path(), "on", "carol,away,old,nobody").await;
    for line in [
        "The running agent took the change and told its connected peers.",
        "  carol can't use these reviews yet. It says: you haven't proven that you sign in to \
         GitHub as github.com/ada; run for your profile: proofkin github signing-key --add; then \
         ask this agent's owner to run proofkin peers verify for you",
        "  away isn't connected, so it hasn't said whether it can use these reviews. Run this \
         again once it is.",
        "  old is connected, but didn't say whether it can use these reviews: an earlier release \
         doesn't (it runs Proofkin 0.56.40).",
        "  nobody isn't on this profile's allowlist.",
    ] {
        assert!(said.lines().any(|l| l == line), "{line}\n--\n{said}");
    }
    worker.shutdown().await;
    carol.shutdown().await;
    endpoint.close().await;
    reading.abort();
}

#[tokio::test]
async fn sharing_reviews_says_when_no_running_agent_took_it() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(&home.path().join("profiles"), "worker").unwrap();
    let on = share_reviews(home.path(), "on").await;
    assert!(
        on.contains("No agent runs with this profile: the change applies at its next start."),
        "{on}"
    );
    assert_eq!(profile.shares().unwrap().reviews.len(), 1);

    // One of an earlier release runs: it doesn't know the request.
    let _running = profile.lock_instance().unwrap();
    let off = share_reviews(home.path(), "off").await;
    assert!(
        off.contains("The running agent didn't confirm that it took the change"),
        "{off}"
    );
    assert!(profile.shares().unwrap().reviews.is_empty());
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

#[tokio::test]
async fn an_offline_now_plan_stops_work_instead_of_waiting_for_it() {
    let mesh = Mesh::new().await;
    let task = LlmTask::new(Provider::Copilot, "Build it");
    let work = mesh.boss.send_task(mesh.worker.id(), task, None).unwrap();
    timeout(wait(), mesh.model.started.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();

    let plan = Plan::parse("night offline @worker now").unwrap();
    let states = timeout(
        wait(),
        run_plan(&mesh.boss, &SquadStore::default(), &plan, |_, _| {}),
    )
    .await
    .unwrap();
    let state = serde_json::to_value(&states["night"]).unwrap();
    assert_eq!(state["output"], "worker went offline", "{state}");
    assert!(mesh.worker.standby());
    let result = timeout(wait(), work.finish(|_| {})).await.unwrap().unwrap();
    assert!(!result.ok && !result.refused);
    assert!(
        result
            .stopped
            .is_some_and(|why| why.contains("went offline"))
    );
    mesh.stop().await;
}
