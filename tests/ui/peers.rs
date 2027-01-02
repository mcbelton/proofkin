// The tests of peers: their cards, machines, upgrades, availability and limits, squads, and the
// changes the CLI makes to them while the boss runs.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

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
    let state = fresh_state(boss.port, &boss.token, "/api/state").await;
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

/// Issue #4448: the state the page reads gives an offline peer's machine and when it was last
/// connected, the same after the boss restarts on its profile, though the peer didn't connect
/// since. A peer never seen has neither: both are null.
#[tokio::test]
async fn the_state_keeps_an_offline_peers_machine_and_last_connected_time_over_a_restart() {
    async fn boss_page(profile: &Profile, alice: iroh::EndpointId) -> ChatPage {
        let mut config = AgentConfig::new("boss", profile.identity().unwrap());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config.key_profile = Some(profile.clone());
        config.trust.allow(signoff_peer("alice", alice));
        let never = SecretKey::from_bytes(&[7; 32]).public();
        config.trust.allow(signoff_peer("never", never));
        config.trust.save(&profile.trust_path()).unwrap();
        let (agent, events) = Agent::bind(config).await.unwrap();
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
        let bind = "127.0.0.1:0".parse().unwrap();
        let server = ui::start(agent.clone(), events, info, None, bind)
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
    let listed = async |page: &ChatPage, name: &str| {
        let state = fresh_state(page.port, &page.token, "/api/state").await;
        let mut trusted = state["trusted"].as_array().unwrap().iter();
        let entry = trusted.find(|entry| entry["name"] == name).unwrap();
        json!({
            "connected": entry["connected"],
            "machine_id": entry.get("machine_id").expect("always given"),
            "last_connected_ms": entry.get("last_connected_ms").expect("always given"),
        })
    };
    let never = json!({ "connected": false, "machine_id": null, "last_connected_ms": null });

    let home = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let key = SecretKey::generate();
    let boss = boss_page(&profile, key.public()).await;
    let mut config = AgentConfig::new("alice", key.clone());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.machine_home = Some(elsewhere.path().to_path_buf());
    config.trust.allow(signoff_peer("boss", boss.agent.id()));
    let (alice, _events) = Agent::bind(config).await.unwrap();
    let before = Utc::now().timestamp() * 1000;
    boss.agent.connect(alice.addr()).await.unwrap();
    let saved = || -> Value {
        let text = std::fs::read(profile.peer_presence_path()).unwrap_or_default();
        let log: Value = serde_json::from_slice(&text).unwrap_or_default();
        log["peers"][key.public().to_string()].clone()
    };
    wait_until("alice's machine is saved", || {
        saved()["machine"].is_string()
    })
    .await;
    let machine = boss.agent.peers()[0].machine.clone().unwrap().id;
    let online = listed(&boss, "alice").await;
    assert_eq!(online["connected"], true);
    assert_eq!(online["machine_id"], machine);
    assert!(online["last_connected_ms"].as_i64().unwrap() >= before);

    alice.shutdown().await;
    wait_until("the boss saved that alice went away", || {
        saved()["away_since"].is_u64()
    })
    .await;
    let offline = listed(&boss, "alice").await;
    assert_eq!(offline["connected"], false);
    assert_eq!(offline["machine_id"], machine);
    assert!(offline["last_connected_ms"].as_i64() >= online["last_connected_ms"].as_i64());
    assert_eq!(listed(&boss, "never").await, never);

    boss.agent.shutdown().await;
    let boss = boss_page(&profile, key.public()).await;
    assert_eq!(listed(&boss, "alice").await, offline);
    assert_eq!(listed(&boss, "never").await, never);
}

const OLD_RELEASE: &str = "0.34.0";
const OLD_CI_WARNING: &str =
    "belton-devbox runs v0.34.0: its pull request step won't fix CI (v0.35.0 does)";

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
    let state = fresh_state(boss.port, &boss.token, "/api/state").await;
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
    let state = fresh_state(boss.port, &boss.token, "/api/state").await;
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
async fn pinned_step_and_peer_cards_agree_through_an_upgrade_and_a_move() {
    use proofkin::protocol::UpgradeStatus;

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (boss, server) = signoff_page_with_config(profile, None, None, |config| {
        config.version = "0.40.0".into();
    })
    .await;
    let mut worker = ReleasePeer::connect_with_upgrade(
        &boss,
        "worker",
        Some("0.39.0"),
        SecretKey::generate(),
        true,
    )
    .await;
    boss.agent.set_upgrade_drain(Some(Duration::ZERO));
    boss.agent.request_peer_upgrade("worker").unwrap();
    let (request_id, _) = tokio::time::timeout(wait(), worker.upgrade_request())
        .await
        .unwrap();
    let load = |running| {
        serde_json::from_value(json!({
            "type": "load", "running": running, "slots": 3, "queued": 0
        }))
        .unwrap()
    };
    let report = |status| proofkin::Message::UpgradeStatus { request_id, status };
    worker.send(load(2)).await;
    worker
        .send(report(UpgradeStatus::Waiting {
            instead_of: None,
            now: false,
        }))
        .await;
    wait_until("worker drains", || {
        boss.agent.upgrade_drains().contains_key("worker")
    })
    .await;
    let started = boss
        .call(
            "POST",
            "/api/plans",
            Some(json!({"text": "retro: off\nbuild @worker:app Build\ndocs @worker:app Write"})),
        )
        .await;
    assert_eq!(started.status, 200, "{}", started.body);
    let plan = started.json()["plan"].as_u64().unwrap();
    let build = json!({"kind": "step", "plan": plan, "step": "build"});
    let docs = json!({"kind": "step", "plan": plan, "step": "docs"});
    wait_until("both steps wait", || {
        boss.agent.steps_waiting_for_upgrade("worker").len() == 2
    })
    .await;
    let state = fresh_state(boss.port, &boss.token, "/api/state").await;
    assert_eq!(state["peers"][0]["upgrade_wait"]["steps_left"], 2);
    assert_eq!(
        state["peers"][0]["waiting_for_upgrade"],
        json!([build, docs])
    );
    for step in ["build", "docs"] {
        let card = step_of(state["tasks"].as_array().unwrap(), step);
        assert_eq!(card["status"], "waiting");
        assert_eq!(card["progress"]["waiting"], "upgrade");
        assert_eq!(
            card["progress"]["text"],
            "waits for worker to upgrade to v0.40.0 (2 steps still run there)"
        );
    }
    worker.send(load(1)).await;
    until_step(&boss, "docs", "the count falls", |card| {
        card["progress"]["text"]
            == "waits for worker to upgrade to v0.40.0 (1 step still runs there)"
    })
    .await;

    let mut other = ReleasePeer::connect(&boss, "other", Some("0.40.0")).await;
    let moved = boss
        .call(
            "POST",
            &format!("/api/plans/{plan}/steps/build/move"),
            Some(json!({"to": "@other"})),
        )
        .await;
    assert_eq!(moved.status, 200, "{}", moved.body);
    let (task, _) = other.task().await;
    other.result(task, None).await;
    wait_until("only docs waits", || {
        boss.agent.steps_waiting_for_upgrade("worker").len() == 1
    })
    .await;
    worker.send(load(0)).await;
    for (status, phase) in [
        (UpgradeStatus::Installing, "installing"),
        (UpgradeStatus::Restarting, "restarting"),
    ] {
        worker.send(report(status)).await;
        let state = answer_until(boss.port, &boss.token, "/api/state", phase, |s| {
            s["peers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["name"] == "worker" && p["upgrade_status"] == phase)
        })
        .await;
        for peer in state["peers"].as_array().unwrap() {
            if peer["name"] == "worker" {
                assert_eq!(peer["waiting_for_upgrade"], json!([docs]));
            } else {
                assert!(peer.get("waiting_for_upgrade").is_none(), "{peer}");
            }
        }
    }
    let path = format!("/api/tasks/{}", started.json()["steps"]["docs"]);
    let cancelled = boss.call("DELETE", &path, None).await;
    assert_eq!(cancelled.status, 200, "{}", cancelled.body);
    wait_until("no step waits after cancellation", || {
        boss.agent.steps_waiting_for_upgrade("worker").is_empty()
    })
    .await;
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
        if page.id() == worker.id() {
            // The worker's dial, before the boss allows it, must be refused before the boss's
            // own: else both could connect, and the simultaneous dial's tie-break would close
            // one while the test checks that the worker stays connected.
            let refused = worker.id();
            tokio::time::timeout(wait(), async {
                loop {
                    let state = boss.call("GET", "/api/state", None).await.json();
                    if state["feed"]
                        .as_array()
                        .is_some_and(|feed| feed.iter().any(|item| item["peer"] == refused))
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("the boss refused the worker's dial before allowing it");
        }
    }
    connect_chat(&boss, &worker).await;

    let path = format!("/api/trust/{}", boss.id());
    let worker_id = worker.id();
    let assert_grants = async |upgrade, control| {
        let saved = worker_profile.trust().unwrap();
        let peer = saved.get(&boss.agent.id()).unwrap();
        assert_eq!((peer.can_upgrade, peer.can_control), (upgrade, control));
        let state = fresh_state(worker.port, &worker.token, "/api/state").await;
        let entry = &state["trusted"][0];
        assert_eq!(entry["can_upgrade"], upgrade, "{entry}");
        assert_eq!(entry["can_control"], control, "{entry}");
        assert_eq!(entry["connected"], true, "{entry}");
    };
    assert_grants(false, false).await;
    let state = fresh_state(boss.port, &boss.token, "/api/state").await;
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

/// The state says which machine this agent runs on, the id its peers on the same machine report
/// too, so the page marks every agent on that machine alike, this one included (#1816).
#[tokio::test]
async fn the_state_says_this_agents_machine_as_its_peers_on_it_report_theirs() {
    let home = tempfile::tempdir().unwrap();
    let [boss, alice] = chat_pages(home.path(), ["boss", "alice"], None).await;
    connect_chat(&boss, &alice).await;
    wait_until("the peer announces its machine", || {
        boss.agent.peers().iter().any(|p| p.machine.is_some())
    })
    .await;
    let state = fresh_state(boss.port, &boss.token, "/api/state").await;
    let machine = &state["me"]["machine"];
    assert!(
        machine.as_str().is_some_and(|id| id.len() == 36),
        "{machine}"
    );
    assert_eq!(machine, &state["peers"][0]["machine"]["id"]);
    boss.agent.shutdown().await;
    alice.agent.shutdown().await;
}

/// The Peers pane says when each connected peer is usually away, learned from when it
/// connected and went away (#1943), with on how many days and when the next one is in its
/// tooltip; each allowlist entry says it too, online or not. A peer with none learned, or an
/// older boss's state without them, says nothing of it. The cases
/// (tests/peer_absences.test.cjs) run in node.
#[test]
fn the_peers_pane_and_the_allowlist_say_when_each_peer_is_usually_away() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/peer_absences.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the peer absence tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Connected peers distinguishes busy and off-slot work, colors waits on GitHub or its
/// team apart from waits for its owner, and shows your task progress. A peer with free slots
/// says what holds its queue (#4247).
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

/// #1614: a connected peer's details show, under its machine line, what its work keeps on disk
/// (its footprint: its worktrees, their build caches, its task branches and the model's session
/// logs, with their sizes) and its last cleanup, when and what it removed, with what it left for
/// later and, in amber, how many it couldn't remove; one that hasn't cleaned up yet says so, and
/// a peer that reports no footprint (an older one, or one that withholds its machine's
/// readings) shows none. Its machine line's tooltip says what the model's session logs take
/// (tests/peer-housekeeping.test.cjs, run in node on ui/index.html's peers card).
#[test]
fn a_peer_card_shows_its_footprint_and_last_cleanup_in_its_details() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("peer-housekeeping.test.cjs"))
        .output()
        .expect("node must be installed to run the peer footprint tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// #2311, #886: a member's card says whether its machine is company-managed and how it knows it
/// (found on the machine, or set by its owner), and its Microsoft Dev Box if it has one, as its
/// hello last told the boss (`device` and `devbox` in GET /api/state). A personal machine, and
/// one not known to be managed (a hello that tells nothing, as an older peer's), say that work
/// repositories and Microsoft 365 content stay off them, the latter how to say it is managed.
/// The page state of a boss with three such members is drawn on ui/index.html's peers card in
/// node (tests/peer-device.test.cjs).
#[tokio::test]
async fn ui_member_card_shows_device_and_devbox() {
    use proofkin::device::{DevBox, DevBoxFact, DeviceFact, Facts, Management, Source};

    let home = tempfile::tempdir().unwrap();
    let boss_key = SecretKey::generate();
    let allow = |name: &str, id: iroh::EndpointId| TrustedPeer {
        name: name.into(),
        id,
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
    };
    let machine = |management, source| Some(DeviceFact { management, source });
    let devbox = DevBoxFact {
        devbox: DevBox::new("contoso-dc", "proofkin", "w1-box-1").unwrap(),
        source: Source::Set,
    };
    let hellos = [
        (
            "w1",
            Facts {
                device: machine(Management::Managed, Source::Found),
                devbox: Some(devbox),
            },
        ),
        (
            "w2",
            Facts {
                device: machine(Management::Personal, Source::Set),
                devbox: None,
            },
        ),
        // An older peer's hello tells nothing of its machine.
        ("w3", Facts::default()),
    ];
    let mut config = AgentConfig::new("boss", boss_key.clone());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let mut members = Vec::new();
    for (name, facts) in hellos {
        let key = SecretKey::generate();
        let mut member = AgentConfig::new(name, key.clone());
        member.network = Network::Local;
        member.bind = Some("127.0.0.1:0".parse().unwrap());
        member.trust.allow(allow("boss", boss_key.public()));
        member.device = facts;
        config.trust.allow(allow(name, key.public()));
        members.push(Agent::bind(member).await.unwrap());
    }
    let (boss, events) = Agent::bind(config).await.unwrap();
    for (member, _) in &members {
        boss.connect(member.addr()).await.unwrap();
    }
    wait_until(
        "the boss knows what its members told of their machines",
        || boss.peers().len() == 3 && boss.trusted().devices.len() == 2,
    )
    .await;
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
    let page = ChatPage {
        agent: boss,
        port,
        host: format!("127.0.0.1:{port}"),
        token: token.to_owned(),
    };

    let response = page.call("GET", "/api/state", None).await;
    assert_eq!(response.status, 200, "{}", response.body);
    let state = response.json();
    let told = |name: &str| {
        let peer = state["peers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|peer| peer["name"] == name)
            .unwrap_or_else(|| panic!("{state}"));
        (peer["device"].clone(), peer["devbox"].clone())
    };
    assert_eq!(
        told("w1"),
        (
            json!({ "management": "managed", "source": "found" }),
            json!({
                "dev_center": "contoso-dc", "project": "proofkin", "name": "w1-box-1",
                "source": "set",
            }),
        )
    );
    assert_eq!(
        told("w2"),
        (
            json!({ "management": "personal", "source": "set" }),
            Value::Null
        )
    );
    assert_eq!(told("w3"), (Value::Null, Value::Null));

    // Their cards, drawn from that state.
    let shown = home.path().join("page-state.json");
    let page_state = json!({
        "me": state["me"], "peers": state["peers"], "trusted": state["trusted"],
    });
    std::fs::write(&shown, page_state.to_string()).unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("peer-device.test.cjs"))
        .arg(&shown)
        .output()
        .expect("node must be installed to run the member card tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
    page.agent.shutdown().await;
    for (member, _) in members {
        member.shutdown().await;
    }
}

/// #2311: a task sent by hand to a squad with an attachment that holds Microsoft 365 content,
/// here a knowledge topic marked with its label, skips the member whose machine is personal, as
/// a plan step's placement does, and goes to the member on a managed machine, its card saying
/// why, though the other comes first by name and both are granted the label. An attachment
/// without such content still goes to the personal member. A squad of none but such members
/// refuses it before anything is sent, naming each.
#[tokio::test]
async fn squad_task_with_m365_attachment_skips_personal_member() {
    use proofkin::device::{DeviceFact, Facts, Management, Source};

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let kb = profile.knowledge();
    let marked = proofkin::knowledge::with_mark("The launch is in May.", &["General".to_owned()]);
    kb.write("launch", &marked, "").unwrap();
    kb.write("style", "Write short sentences.", "").unwrap();
    let boss_key = SecretKey::generate();
    // The boss counts each member as its own and grants it the label.
    let entry = |name: &str, id: iroh::EndpointId, boss: bool| TrustedPeer {
        name: name.into(),
        id,
        addrs: Default::default(),
        can_delegate: boss,
        can_upgrade: false,
        can_control: false,
        paused: false,
        tasks_per_hour: 100,
        access: Access::ReadOnly,
        shares: vec!["data".into()],
        m365: (!boss).then(|| proofkin::M365Grant {
            labels: vec!["General".into()],
            tools: false,
        }),
        own: !boss,
        github: None,
        agents: Vec::new(),
    };
    let mut config = AgentConfig::new("boss", boss_key.clone());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let mut members = Vec::new();
    for (name, management) in [
        ("belton-devbox-ai", Management::Personal),
        ("devbox2", Management::Managed),
    ] {
        let key = SecretKey::generate();
        let mut member = AgentConfig::new(name, key.clone());
        member.network = Network::Local;
        member.bind = Some("127.0.0.1:0".parse().unwrap());
        member.trust.allow(entry("boss", boss_key.public(), true));
        member.executor = Some(Arc::new(Echo));
        member.shares = ShareStore::with_data(home.path().join(name));
        member.device = Facts {
            device: Some(DeviceFact {
                management,
                source: Source::Found,
            }),
            devbox: None,
        };
        config.trust.allow(entry(name, key.public(), false));
        members.push(Agent::bind(member).await.unwrap());
    }
    let (boss, events) = Agent::bind(config).await.unwrap();
    for (member, _) in &members {
        boss.connect(member.addr()).await.unwrap();
    }
    wait_until(
        "the boss knows what its members told of their machines",
        || {
            let trust = boss.trusted();
            boss.peers().len() == 2
                && trust.management_of("belton-devbox-ai") == Management::Personal
                && trust.management_of("devbox2") == Management::Managed
        },
    )
    .await;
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
    for (squad, members) in [
        ("devs", json!(["belton-devbox-ai", "devbox2"])),
        ("home", json!(["belton-devbox-ai"])),
    ] {
        let body = json!({ "name": squad, "members": members });
        let made = page.call("POST", "/api/squads", Some(body)).await;
        assert_eq!(made.status, 200, "{}", made.body);
    }
    let send = |squad: &str, topic: &str| {
        json!({
            "provider": "copilot", "target": format!("#{squad}"),
            "prompt": "Write the launch notes", "attachments": { "topics": [topic] },
        })
    };
    // Waits until the task `started` is done: where it ran.
    let ran = async |started: &Value| {
        tokio::time::timeout(wait(), async {
            loop {
                let state = page.call("GET", "/api/state", None).await.json();
                let done = state["tasks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|task| task["id"] == started["id"] && task["status"] == "done")
                    .map(|task| task["target"].clone());
                if let Some(target) = done {
                    return target;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the task ran")
    };

    let started = page
        .call("POST", "/api/tasks", Some(send("devs", "launch")))
        .await;
    assert_eq!(started.status, 200, "{}", started.body);
    let started = started.json();
    assert_eq!(started["target"], "devbox2", "{started}");
    assert_eq!(
        started["progress"]["text"],
        "on devbox2: belton-devbox-ai skipped: a personal machine; Microsoft 365 content stays \
         on managed machines",
        "{started}"
    );
    assert_eq!(ran(&started).await, "devbox2");

    // Without Microsoft 365 content, the personal member takes it, first by name.
    let plain = page
        .call("POST", "/api/tasks", Some(send("devs", "style")))
        .await;
    assert_eq!(plain.status, 200, "{}", plain.body);
    let plain = plain.json();
    assert_eq!(plain["target"], "belton-devbox-ai", "{plain}");
    assert_eq!(ran(&plain).await, "belton-devbox-ai");

    let refused = page
        .call("POST", "/api/tasks", Some(send("home", "launch")))
        .await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert_eq!(
        refused.json()["error"],
        "waiting for a member of #home on a managed machine: belton-devbox-ai skipped: a \
         personal machine; Microsoft 365 content stays on managed machines"
    );
    page.agent.shutdown().await;
    for (member, _) in members {
        member.shutdown().await;
    }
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

/// Each machine under Peers shows the boss's capacity proposals for its peers (#1114): what
/// each suggests and to which agents, one for each change (#2408), the evidence it saw, the
/// limits it changes, when, and whether it was applied within the owner's ranges, sent to the
/// owner or not sent, as text only; which agents enforce the machine's task budget and which
/// run without one; and Dismiss, which says Dismissing… while the boss answers, takes the
/// proposal off every card, leaves focus on the machine's next proposal or its heading, and
/// shows a refusal under itself. Apply… (#4450) names each agent it changes, with its budget now
/// and after, in a dialog that sends nothing until it is confirmed; the card then says which took
/// it, which didn't and why, and gives the command for an agent the boss may not control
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

/// What a check of a worker's tools finds in its sandbox.
struct FoundTools(Vec<proofkin::protocol::ToolReport>);

impl proofkin::tool_check::ToolCheck for FoundTools {
    fn check(&self) -> futures_util::future::BoxFuture<'_, Vec<proofkin::protocol::ToolReport>> {
        Box::pin(async { self.0.clone() })
    }
}

/// #4895: the report a worker sends of its tools is in GET /api/state (`tools`), and the page
/// draws it: why the worker takes no Copilot steps with a shell on its row, and a line a tool in its
/// Details. A worker that sends none, as an older one, has neither
/// (tests/peer-toolchain.test.cjs, run in node on that state).
#[tokio::test]
async fn a_workers_tools_reach_its_row_on_the_peers_page() {
    use proofkin::protocol::ToolReport;

    let home = tempfile::tempdir().unwrap();
    let boss_key = SecretKey::generate();
    let allow = |name: &str, id: iroh::EndpointId| TrustedPeer {
        name: name.into(),
        id,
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
    };
    let ok = |name: &str, version: &str| ToolReport {
        name: name.into(),
        ok: true,
        version: Some(version.into()),
        ..ToolReport::default()
    };
    let blocked = ToolReport {
        name: "PowerShell 7".into(),
        why: Some("not found".into()),
        failed: Some("no network".into()),
        help: Some("install it".into()),
        ..ToolReport::default()
    };
    let brought = ToolReport {
        brought: true,
        size: Some(256 << 20),
        ..ok("PowerShell 7", "7.7.1")
    };
    let mut config = AgentConfig::new("boss", boss_key.clone());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let mut members = Vec::new();
    for (name, tools) in [
        ("w1", Some(vec![blocked, ok("Git", "2.56.1")])),
        ("w2", Some(vec![brought])),
        ("w3", None),
    ] {
        let key = SecretKey::generate();
        let mut member = AgentConfig::new(name, key.clone());
        member.network = Network::Local;
        member.bind = Some("127.0.0.1:0".parse().unwrap());
        member.trust.allow(allow("boss", boss_key.public()));
        member.tool_check = tools.map(|tools| Arc::new(FoundTools(tools)) as Arc<_>);
        config.trust.allow(allow(name, key.public()));
        members.push(Agent::bind(member).await.unwrap());
    }
    let (boss, events) = Agent::bind(config).await.unwrap();
    for (member, _) in &members {
        boss.connect(member.addr()).await.unwrap();
    }
    wait_until("the boss was told its members' tools", || {
        boss.peers().len() == 3 && boss.peer_tools().len() == 2
    })
    .await;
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
    let address = "127.0.0.1:0".parse().unwrap();
    let server = ui::start(boss.clone(), events, info, None, address)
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
    let response = page.call("GET", "/api/state", None).await;
    assert_eq!(response.status, 200, "{}", response.body);
    let state = response.json();
    let peers = state["peers"].as_array().unwrap();
    let peer = |name: &str| peers.iter().find(|peer| peer["name"] == name).unwrap();
    assert_eq!(
        peer("w1")["tools"],
        json!([
            {
                "name": "PowerShell 7", "ok": false, "failed": "no network", "why": "not found",
                "help": "install it",
            },
            { "name": "Git", "ok": true, "version": "2.56.1" },
        ])
    );
    assert_eq!(peer("w1")["load"]["no_powershell"], "other");
    assert_eq!(peer("w2")["load"]["no_powershell"], Value::Null);
    assert_eq!(peer("w3")["tools"], Value::Null);

    let shown = home.path().join("page-state.json");
    std::fs::write(&shown, state.to_string()).unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("peer-toolchain.test.cjs"))
        .arg(root.join("ui").join("app.js"))
        .arg(&shown)
        .output()
        .expect("node must be installed to run the peer toolchain tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    let drawn: Value = serde_json::from_str(stdout.lines().last().unwrap()).unwrap();
    assert_eq!(
        drawn,
        json!({
            "w1": [
                "Takes no Copilot steps with a shell: PowerShell 7 is missing there (Proofkin \
                 couldn't bring it: no network)",
                "MISS PowerShell 7 · not found · Proofkin couldn't bring it: no network · On its \
                 machine: install it",
                "OK Git 2.56.1",
            ],
            "w2": [null, "OK PowerShell 7 7.7.1 · brought by Proofkin, 256 MiB"],
            "w3": [null],
        })
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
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

/// #1963: a peer whose provider refused a model shows a warning on its card (the model, since
/// when, the provider's own words and to check its sign-in and plan) until the boss no longer
/// reports it, and a plan step's card says why squad placement skipped such a peer, or why a
/// step pinned to it waits, unless its progress says so already. #4476: a provider's failed
/// sign-in shows on the card too, beside a refused model, with the time and the command that signs
/// in again, as text, until the boss no longer reports it
/// (tests/model-refusals.test.cjs, run in node).
#[test]
fn a_peers_model_refusal_shows_on_its_card_until_the_boss_no_longer_reports_it() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("model-refusals.test.cjs"))
        .output()
        .expect("node must be installed to run the model refusal tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// #1600: a peer's GitHub check that failed for a moment (a TLS handshake timeout, no answer)
/// says on its warning chip when its agent checks again by itself, and asks for no proofkin
/// doctor, which a sign-in or permission refusal beside it still asks for, for that folder only;
/// a time gone by says it checks again now (tests/peer-github-again.test.cjs, run in node).
#[test]
fn a_peers_github_check_that_failed_for_a_moment_says_when_its_agent_checks_again() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("peer-github-again.test.cjs"))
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

/// Settings › Peers and allowlist with 11 peers on 3 machines (#4448): its height on a page
/// 958 px wide, by the stylesheet's rules, and how many elements its allowlist and squads
/// hold, printed (`--nocapture` shows them). The section stays under 1,600 px and the two
/// lists together at 440 elements or fewer.
#[test]
fn the_size_of_settings_peers_and_allowlist_is_measured_with_11_peers() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/peers_section_size.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the peers section size test");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
    println!("{stdout}");
}

/// Settings' squads as compact rows (#4448, tests/squads_rows.test.cjs, run in node on the whole
/// page): one row each with its members' avatars and counts, its members built only once opened,
/// `#any` counted and not listed, typical check times in a member's tooltip (by pointer and
/// keyboard) and once per peer in its details, and one line for no open invites.
#[test]
fn a_squad_is_one_row_that_opens_to_its_members_and_check_times_show_once_per_peer() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/squads_rows.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the squads rows test");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The connected peer cards render while the page has no state for this agent (state.me unset):
/// the upgrade hint names the setting and the command without the boss's name.
#[test]
fn peer_cards_render_without_this_agents_state() {
    early_events_case("cards-without-me");
}

/// The web UI lists the built-in `#any` where it lists squads: first in the Squads card, as
/// every peer on your allowlist with how many are online, not listed again, and no Edit… or
/// Remove (a squad of your own named any, saved before `#any` was built in, says it hides it and
/// can't be edited, only removed); in Run task's Run on; and in the plan builder's peer choices,
/// in its data folder and in each other folder a worker shares. An open squad's members each say
/// how long their checks typically take, once an evidence run says. The cases
/// (tests/squads.test.cjs) run in node, which loads ui/models.js and the Squads card's code from
/// ui/app.js as the page does.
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
        timed_out_to_ci: false,
        toolchain: None,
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
        pull: None,
        built_on: None,
        repo: None,
        handed_on_by: Vec::new(),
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

/// What a [`LiveBoss`]'s members were asked: each one's name and the prompt.
type Heard = Arc<Mutex<Vec<(String, String)>>>;

/// Keeps each prompt it is asked, and answers: one with [`HELD`] in it once `go` lets it.
struct Listens {
    name: &'static str,
    heard: Heard,
    go: Arc<Semaphore>,
}

const HELD: &str = "Wait for the go";

#[async_trait]
impl Executor for Listens {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, task: &LlmTask, _ctx: &TaskContext) -> anyhow::Result<Ran> {
        let asked = (self.name.to_owned(), task.prompt.clone());
        self.heard.lock().unwrap().push(asked);
        if task.prompt.contains(HELD) {
            self.go.acquire().await.unwrap().forget();
        }
        Ok(Ran::new("done".to_owned(), None))
    }
}

/// Agent "boss" with its web UI on its saved profile, as `proofkin --ui` runs it: it holds the
/// profile's lock and, with `answers`, takes the command line's requests. m1 and m2, on its
/// allowlist but not marked as its own, are connected, on company-managed machines, and run its
/// tasks.
struct LiveBoss {
    home: tempfile::TempDir,
    profile: Profile,
    page: ChatPage,
    m1: Agent,
    m2: Agent,
    heard: Heard,
    go: Arc<Semaphore>,
    lock: proofkin::profile::InstanceLock,
}

impl LiveBoss {
    async fn start(answers: bool, configure: impl FnOnce(&mut AgentConfig)) -> Self {
        use proofkin::device::{DeviceFact, Facts, Management, Source};

        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(&home.path().join("profiles"), "boss").unwrap();
        profile.save().unwrap();
        let lock = profile.lock_instance().unwrap();
        let grant = |name: &str, id: iroh::EndpointId| TrustedPeer {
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
        };
        let boss_key = SecretKey::generate();
        let mut config = AgentConfig::new("boss", boss_key.clone());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config.squads_path = Some(profile.squads_path());
        config.pause_profile = Some(profile.clone());
        config.shares = ShareStore::with_data(home.path().join("boss"));
        let (heard, go) = (Heard::default(), Arc::new(Semaphore::new(0)));
        let mut members = Vec::new();
        for name in ["m1", "m2"] {
            let key = SecretKey::generate();
            let mut member = AgentConfig::new(name, key.clone());
            member.network = Network::Local;
            member.bind = Some("127.0.0.1:0".parse().unwrap());
            member.trust.allow(grant("boss", boss_key.public()));
            member.device = Facts {
                device: Some(DeviceFact {
                    management: Management::Managed,
                    source: Source::Set,
                }),
                devbox: None,
            };
            let (heard, go) = (heard.clone(), go.clone());
            member.executor = Some(Arc::new(Listens { name, heard, go }));
            member.shares = ShareStore::with_data(home.path().join(name));
            config.trust.allow(grant(name, key.public()));
            members.push(Agent::bind(member).await.unwrap().0);
        }
        configure(&mut config);
        config.trust.save(&profile.trust_path()).unwrap();
        let (boss, events) = Agent::bind(config).await.unwrap();
        for member in &members {
            boss.connect(member.addr()).await.unwrap();
        }
        wait_until("the boss is connected to both members", || {
            let trust = boss.trusted();
            let managed = |name| trust.management_of(name) == Management::Managed;
            boss.peers().len() == 2 && ["m1", "m2"].into_iter().all(managed)
        })
        .await;
        if answers {
            boss.watch_peer_control_commands(profile.clone(), None);
        }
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
        let bind = "127.0.0.1:0".parse().unwrap();
        let server = ui::start(boss.clone(), events, info, None, bind)
            .await
            .unwrap();
        let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
        let (port, token) = rest.split_once("/#t=").unwrap();
        let page = ChatPage {
            agent: boss,
            port: port.parse().unwrap(),
            host: format!("127.0.0.1:{port}"),
            token: token.to_owned(),
        };
        let m2 = members.pop().unwrap();
        let m1 = members.pop().unwrap();
        Self {
            home,
            profile,
            page,
            m1,
            m2,
            heard,
            go,
            lock,
        }
    }

    /// Runs `proofkin ARGS --profile boss`: whether it succeeded, and what it said.
    async fn cli(&self, args: &str) -> (bool, String) {
        cli_on_boss(self.home.path(), args).await
    }

    /// Runs `proofkin ARGS`, whose change the running boss takes.
    async fn applied(&self, args: &str) {
        let (ok, said) = self.cli(args).await;
        assert!(
            ok && said.contains("The running agent uses it now"),
            "{said}"
        );
    }

    /// GET /api/state once `ready` holds for it.
    async fn state(&self, what: &str, ready: impl Fn(&Value) -> bool) -> Value {
        tokio::time::timeout(wait(), async {
            loop {
                let state = self.page.call("GET", "/api/state", None).await.json();
                if ready(&state) {
                    return state;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the state never had {what}"))
    }

    /// What the plan check says of `plan`, a line each.
    async fn check(&self, plan: &str) -> String {
        let body = Some(json!({ "text": plan }));
        let checked = self.page.call("POST", "/api/plans/check", body).await;
        assert_eq!(checked.status, 200, "{}", checked.body);
        let checked = checked.json();
        let problems = checked["problems"].as_array().unwrap();
        let said = problems.iter().map(|p| p["message"].as_str().unwrap());
        said.collect::<Vec<_>>().join("\n")
    }

    /// Runs `plan`: the member that got its first step, and the step's prompt.
    async fn run(&self, plan: &str) -> (String, String) {
        self.heard.lock().unwrap().clear();
        let body = Some(json!({ "text": plan }));
        let started = self.page.call("POST", "/api/plans", body).await;
        assert_eq!(started.status, 200, "{}", started.body);
        wait_until("a member got the plan's step", || {
            !self.heard.lock().unwrap().is_empty()
        })
        .await;
        self.heard.lock().unwrap()[0].clone()
    }

    async fn save(&self, method: &str, path: &str, body: Value) {
        let saved = self.page.call(method, path, Some(body)).await;
        assert_eq!(saved.status, 200, "{method} {path}: {}", saved.body);
    }

    async fn save_squad(&self, name: &str, member: &str) {
        let squad = json!({ "name": name, "members": [member] });
        self.save("POST", "/api/squads", squad).await;
    }

    /// Changes m2's hourly quota in the web UI, which saves the whole allowlist.
    async fn save_m2_quota(&self, per_hour: u32) {
        let path = format!("/api/trust/{}", self.m2.id());
        let body = json!({ "delegate": true, "tasks_per_hour": per_hour, "shares": ["data"] });
        self.save("PUT", &path, body).await;
    }

    /// Whether m1 is marked as the owner's own, and m2's hourly quota: as saved, which the
    /// running boss has too.
    fn marks(&self) -> (bool, u32) {
        let of = |trust: proofkin::trust::TrustStore| {
            let own = trust.get(&self.m1.id()).unwrap().own;
            (own, trust.get(&self.m2.id()).unwrap().tasks_per_hour)
        };
        let saved = of(self.profile.trust().unwrap());
        assert_eq!(of(self.page.agent.trusted()), saved, "live, and as saved");
        saved
    }

    async fn stop(self) {
        for agent in [&self.page.agent, &self.m1, &self.m2] {
            agent.shutdown().await;
        }
    }
}

/// The names of `profile`'s saved squads.
fn saved_squads(profile: &Profile) -> Vec<String> {
    let saved = std::fs::read_to_string(profile.squads_path()).unwrap();
    squad_names(&serde_json::from_str(&saved).unwrap())
}

/// The names of `state`'s squads, but for the built-in one.
fn squad_names(state: &Value) -> Vec<String> {
    let squads = state["squads"].as_array().unwrap().iter();
    let made = squads.filter(|squad| squad["built_in"] != true);
    made.map(|squad| squad["name"].as_str().unwrap().to_owned())
        .collect()
}

/// Whether `state` shows peer `name` as the owner's own; None when it isn't there.
fn shown_own(state: &Value, name: &str) -> Option<bool> {
    let trusted = state["trusted"].as_array().unwrap();
    let entry = trusted.iter().find(|peer| peer["name"] == name)?;
    assert_eq!(entry["own"], entry["own_peer"], "{entry}");
    entry["own"].as_bool()
}

async fn cli_on_boss(home: &std::path::Path, args: &str) -> (bool, String) {
    cli_in(home, &format!("{args} --profile boss")).await
}

/// Runs `proofkin ARGS` with its profiles in `home`: whether it succeeded, and what it said.
async fn cli_in(home: &std::path::Path, args: &str) -> (bool, String) {
    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
        .args(args.split_whitespace())
        .env("PROOFKIN_HOME", home)
        .env("PROOFKIN_SECRET_STORE", "file")
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .unwrap();
    let said = [out.stdout, out.stderr].concat();
    let said = String::from_utf8_lossy(&said).into_owned();
    (out.status.success(), said)
}

/// `proofkin peers own m1 on` beside a running boss (#4420): the command says the boss uses it,
/// and it does, in its state, its plan check, placement and the topics a step takes: a `pin=own`
/// step runs on m1 and gets an own-scoped topic. The boss's next save of its allowlist keeps the
/// mark, and `off` takes it back without undoing that save: a run already going doesn't send m1
/// its `pin=own` step.
#[tokio::test]
async fn peers_own_reaches_the_running_boss_and_its_next_save_keeps_it() {
    let boss = LiveBoss::start(true, |_| {}).await;
    let topic = "The API talks to Postgres.";
    boss.profile.knowledge().write("notes", topic, "").unwrap();
    let plan = "retro: off\nwork @m1:data pin=own context=notes Write it up";
    let outside = "is outside its sharing scope for m1";
    let refused = "m1 isn't your own peer, and pin=own keeps the step on one of yours";
    assert_eq!(boss.marks(), (false, 100));
    let said = boss.check(plan).await;
    assert!(said.contains(outside) && said.contains(refused), "{said}");

    boss.applied("peers own m1 on").await;
    boss.state("m1 as the owner's own", |s| {
        shown_own(s, "m1") == Some(true) && shown_own(s, "m2") == Some(false)
    })
    .await;
    let said = boss.check(plan).await;
    assert!(!said.contains(outside) && !said.contains(refused), "{said}");
    let (member, prompt) = boss.run(plan).await;
    assert_eq!(member, "m1");
    assert!(prompt.contains(topic), "{prompt}");

    boss.save_m2_quota(7).await;
    assert_eq!(boss.marks(), (true, 7), "the boss's save keeps the mark");

    let going =
        format!("retro: off\nhold @m2:data {HELD}\nlast after hold @m1:data pin=own Sum it up");
    assert_eq!(boss.run(&going).await.0, "m2");
    boss.applied("peers own m1 off").await;
    boss.go.add_permits(1);
    boss.state("the step kept off m1", |s| {
        s["tasks"].to_string().contains(refused)
    })
    .await;
    assert_eq!(boss.heard.lock().unwrap().len(), 1, "m1 got the step");
    boss.state("m1 as another's again", |s| {
        shown_own(s, "m1") == Some(false)
    })
    .await;
    let said = boss.check(plan).await;
    assert!(said.contains(outside) && said.contains(refused), "{said}");
    assert_eq!(
        boss.marks(),
        (false, 7),
        "the command keeps the boss's save"
    );
    boss.save_m2_quota(8).await;
    assert_eq!(boss.marks(), (false, 8));
    boss.stop().await;
}

/// `proofkin squad create` and `squad remove` beside a running boss (#4420): the command says
/// the boss uses the change, and it does, in its state, its plan check, placement and the topics
/// a step takes: a step on the new squad runs on its member, which gets a topic shared with the
/// squad. Squads saved in the web UI after each leave it as it is.
#[tokio::test]
async fn squads_of_the_cli_reach_the_running_boss_and_its_next_save_keeps_them() {
    use proofkin::knowledge::scope::Scope;

    let boss = LiveBoss::start(true, |_| {}).await;
    let (kb, topic) = (boss.profile.knowledge(), "The API talks to Postgres.");
    kb.write("notes", topic, "").unwrap();
    let crew = Scope::parse("peers", &[], &["crew".into()]).unwrap();
    kb.set_sharing("notes", Some(crew), None).unwrap();
    let plan = "retro: off\nwork #crew:data Count the files";
    let unknown = "there is no squad #crew";
    let shares = "retro: off\nwork @m2:data context=notes Write it up";
    let outside = "is outside its sharing scope for m2";
    let said = boss.check(plan).await;
    assert!(said.contains(unknown), "{said}");
    let said = boss.check(shares).await;
    assert!(said.contains(outside), "{said}");

    boss.applied("squad create crew --member m2").await;
    boss.state("squad crew", |s| squad_names(s) == ["crew"])
        .await;
    let said = boss.check(plan).await;
    assert!(!said.contains(unknown), "{said}");
    assert_eq!(boss.run(plan).await.0, "m2");
    let said = boss.check(shares).await;
    assert!(!said.contains(outside), "{said}");
    let (member, prompt) = boss.run(shares).await;
    assert_eq!(member, "m2");
    assert!(prompt.contains(topic), "{prompt}");

    boss.save_squad("devs", "m1").await;
    assert_eq!(saved_squads(&boss.profile), ["crew", "devs"]);

    boss.applied("squad remove crew").await;
    boss.state("only squad devs", |s| squad_names(s) == ["devs"])
        .await;
    let said = boss.check(plan).await;
    assert!(said.contains(unknown), "{said}");
    let said = boss.check(shares).await;
    assert!(said.contains(outside), "{said}");
    boss.save_squad("ops", "m1").await;
    assert_eq!(
        saved_squads(&boss.profile),
        ["devs", "ops"],
        "crew isn't back"
    );

    let (ok, said) = boss.cli("squad remove crew").await;
    assert!(!ok && said.contains("has no squad crew"), "{said}");
    boss.stop().await;
}

/// While the web UI saves squads and the allowlist over and over, the command line changes both
/// (#4420): the running boss and its files end with every change of either.
#[tokio::test]
async fn changes_by_the_cli_and_the_web_ui_at_the_same_time_are_all_kept() {
    let boss = LiveBoss::start(true, |_| {}).await;
    let finished = std::sync::atomic::AtomicBool::new(false);
    let web_ui = async {
        let mut saves = 0;
        while !finished.load(Ordering::SeqCst) {
            saves += 1;
            boss.save_squad(&format!("ui{}", saves % 4), "m1").await;
            boss.save_m2_quota(saves).await;
        }
        saves
    };
    let command_line = async {
        for round in 0..3 {
            let create = format!("squad create cli{round} --member m2");
            boss.applied(&create).await;
            let own = if round % 2 == 0 { "on" } else { "off" };
            boss.applied(&format!("peers own m1 {own}")).await;
        }
        boss.applied("squad remove cli1").await;
        finished.store(true, Ordering::SeqCst);
    };
    let (saves, ()) = tokio::join!(web_ui, command_line);
    assert_eq!(boss.marks(), (true, saves));
    let mut squads: Vec<String> = (1..=saves.min(4)).map(|n| format!("ui{}", n % 4)).collect();
    squads.extend(["cli0".to_owned(), "cli2".to_owned()]);
    squads.sort();
    assert_eq!(saved_squads(&boss.profile), squads);
    boss.state("every squad", |s| squad_names(s) == squads)
        .await;
    boss.stop().await;
}

/// Files a running boss can't use leave its peers and squads as they are (#4420): half-written
/// ones fail the command and the web UI's save and stay as they are, and a squad the command
/// line creates without a file is saved with those the boss has.
#[tokio::test]
async fn missing_and_invalid_files_never_clear_the_running_boss() {
    let boss = LiveBoss::start(true, |_| {}).await;
    boss.save_squad("devs", "m1").await;
    boss.applied("peers own m1 on").await;
    let plan = "retro: off\nwork #devs:data Count the files\nthen after work @m1:data Sum up";
    let kept = async |what: &str, squads: &[&str]| {
        let state = fresh_state(boss.page.port, &boss.page.token, "/api/state").await;
        assert_eq!(squad_names(&state), squads, "{what}");
        assert_eq!(shown_own(&state, "m1"), Some(true), "{what}");
        assert_eq!(shown_own(&state, "m2"), Some(false), "{what}");
        let said = boss.check(plan).await;
        assert!(!said.contains("no squad"), "{what}: {said}");
        assert!(!said.contains("allowlist"), "{what}: {said}");
    };
    let refused = async || {
        let squads = Agent::request_running_squads(&boss.profile, None).await;
        let peer = Agent::request_running_allowlist(&boss.profile, boss.m1.id()).await;
        assert!(squads.is_err() && peer.is_err(), "{squads:?} {peer:?}");
    };
    let (squads_path, trust_path) = (boss.profile.squads_path(), boss.profile.trust_path());
    let allowlist = std::fs::read(&trust_path).unwrap();

    let half = r#"{"squads":[{"name":"de"#;
    std::fs::write(&squads_path, half).unwrap();
    std::fs::write(&trust_path, r#"{"peers":[{"name":"m1""#).unwrap();
    refused().await;
    for args in ["squad create crew --member m2", "peers own m1 off"] {
        let (ok, said) = boss.cli(args).await;
        assert!(!ok && !said.contains("uses it now"), "{said}");
    }
    let ops = json!({ "name": "ops", "members": ["m1"] });
    let save = boss.page.call("POST", "/api/squads", Some(ops)).await;
    assert_eq!(save.status, 500, "{}", save.body);
    assert_eq!(std::fs::read_to_string(&squads_path).unwrap(), half);
    kept("half-written files", &["devs"]).await;

    std::fs::remove_file(&squads_path).unwrap();
    std::fs::remove_file(&trust_path).unwrap();
    refused().await;
    kept("no files", &["devs"]).await;

    std::fs::write(&trust_path, allowlist).unwrap();
    boss.applied("squad create crew --member m2").await;
    kept("a new squads file", &["crew", "devs"]).await;
    assert_eq!(saved_squads(&boss.profile), ["crew", "devs"]);
    boss.stop().await;
}

/// What the commands say is true when no running agent takes the change (#4420): without its
/// answer, that a restart applies it; with no agent, that it applies at the next start. Either
/// way the change is saved.
#[tokio::test]
async fn the_cli_says_when_no_running_agent_took_its_change() {
    let boss = LiveBoss::start(false, |_| {}).await;
    let own = |boss: &LiveBoss| {
        let saved = boss.profile.trust().unwrap();
        saved.get(&boss.m1.id()).unwrap().own
    };
    for args in ["peers own m1 on", "squad create crew --member m2"] {
        let (ok, said) = boss.cli(args).await;
        assert!(ok, "{said}");
        let unsure = "The running agent didn't confirm that it uses the change";
        assert!(said.contains(unsure), "{said}");
        assert!(said.contains("restart it to apply it"), "{said}");
        assert!(!said.contains("uses it now"), "{said}");
    }
    assert!(own(&boss));
    assert_eq!(saved_squads(&boss.profile), ["crew"]);

    for agent in [&boss.page.agent, &boss.m1, &boss.m2] {
        agent.shutdown().await;
    }
    let LiveBoss {
        home,
        profile,
        m1,
        lock,
        ..
    } = boss;
    drop(lock);
    for args in ["peers own m1 off", "squad remove crew"] {
        let (ok, said) = cli_on_boss(home.path(), args).await;
        assert!(ok, "{said}");
        let next = "No agent is running for profile 'boss': the change applies when it next starts";
        assert!(said.contains(next), "{said}");
        assert!(!said.contains("uses it now"), "{said}");
    }
    assert!(!profile.trust().unwrap().get(&m1.id()).unwrap().own);
    assert!(saved_squads(&profile).is_empty());
}

/// `proofkin peers remove`, `ignore` and `revoke` beside a running boss (#4420): it closes the
/// peer's connections and its plan check refuses the peer once the command says so, and its next
/// save of its allowlist doesn't bring the peer back. The owner can allow it again.
#[tokio::test]
async fn a_peer_the_cli_takes_away_is_gone_from_the_running_boss_and_stays_gone() {
    for command in ["remove", "ignore", "revoke"] {
        let boss = LiveBoss::start(true, |_| {}).await;
        let (agent, id) = (&boss.page.agent, boss.m1.id());
        let plan = "retro: off\nwork @m1:data Write it up";
        let said = boss.check(plan).await;
        assert!(!said.contains("not connected"), "{said}");

        if command == "revoke" {
            let (ok, said) = boss.cli("peers revoke m1").await;
            assert!(ok && said.contains("Told m1 that you dropped it"), "{said}");
        } else {
            boss.applied(&format!("peers {command} {id}")).await;
        }
        let gone = |trust: proofkin::trust::TrustStore, what: &str| {
            assert!(trust.get(&id).is_none(), "{command}: {what}");
            let ignored = trust.ignored.contains(&id);
            assert_eq!(ignored, command != "remove", "{command}: {what}");
            assert!(trust.get_by_name("m2").is_some(), "{command}: {what}");
        };
        gone(agent.trusted(), "live");
        wait_until("the boss closed m1's connections", || {
            agent.peers().iter().all(|peer| peer.id != id)
        })
        .await;
        let said = boss.check(plan).await;
        assert!(said.contains("m1 is not connected"), "{command}: {said}");

        boss.save_m2_quota(7).await;
        gone(boss.profile.trust().unwrap(), "after the boss's save");
        gone(agent.trusted(), "live, after the boss's save");

        let allow = format!("peers allow {id} --name m1 --delegate");
        let (ok, said) = boss.cli(&allow).await;
        assert!(ok, "{said}");
        assert!(agent.trusted().get(&id).is_some(), "{command}: {said}");
        boss.stop().await;
    }
}

/// `proofkin peers machine-readings` and `peers github` beside a running boss (#4420): it uses
/// each change once the command says so, and its next save of its allowlist keeps it.
#[tokio::test]
async fn readings_and_logins_set_by_the_cli_reach_the_running_boss_and_its_next_save_keeps_them() {
    let boss = LiveBoss::start(true, |config| {
        let m1 = config.trust.get_by_name("m1").unwrap().id;
        config.trust.set_other_person(m1, true);
    })
    .await;
    let set = || {
        let of = |trust: proofkin::trust::TrustStore| {
            let login = trust.get(&boss.m1.id()).unwrap().github.clone();
            (trust.shares_machine_readings(&boss.m1.id()), login)
        };
        let saved = of(boss.profile.trust().unwrap());
        assert_eq!(of(boss.page.agent.trusted()), saved, "live, and as saved");
        saved
    };
    assert_eq!(set(), (false, None));
    let octo = Some("octo-m1".to_owned());

    boss.applied("peers machine-readings m1 on").await;
    assert_eq!(set(), (true, None));
    boss.applied("peers github m1 octo-m1").await;
    assert_eq!(set(), (true, octo.clone()));
    boss.save_m2_quota(7).await;
    assert_eq!(set(), (true, octo.clone()));

    boss.applied("peers machine-readings m1 off").await;
    assert_eq!(set(), (false, octo));
    boss.applied("peers github m1 --off").await;
    assert_eq!(set(), (false, None));
    boss.save_m2_quota(8).await;
    assert_eq!(set(), (false, None));
    assert_eq!(boss.marks(), (false, 8));
    boss.stop().await;
}

/// A page open beside the commands (#4420) is sent the running boss's allowlist as each leaves
/// it, also with no peer connected, whose events would send it anyway.
#[tokio::test]
async fn an_open_page_is_sent_the_peers_the_cli_changes_with_none_connected() {
    let boss = LiveBoss::start(true, |_| {}).await;
    let mut events = boss.page.events("/api/events").await;
    for member in [&boss.m1, &boss.m2] {
        member.shutdown().await;
        let left = format!("{} disconnected", member.name());
        event_where(&mut events, |event| event.to_string().contains(&left)).await;
    }
    let mut shown = async |what: &str, wanted: &dyn Fn(&[Value]) -> bool| {
        let sent = event_where(&mut events, |event| {
            event["type"] == "peers" && wanted(event["trusted"].as_array().unwrap())
        });
        let sent = tokio::time::timeout(wait(), sent).await;
        assert!(sent.is_ok(), "the open page never got {what}");
    };

    boss.applied("peers github m1 octo-m1").await;
    shown("m1's login", &|trusted| {
        trusted.iter().any(|peer| peer["github"] == "octo-m1")
    })
    .await;
    boss.applied("peers remove m1").await;
    shown("the list without m1", &|trusted| {
        trusted.iter().all(|peer| peer["name"] != "m1")
    })
    .await;
    let (ok, said) = cli_in(boss.home.path(), "worker create helper --owner boss").await;
    assert!(
        ok && said.contains("The running agent uses it now"),
        "{said}"
    );
    shown("the new worker", &|trusted| {
        trusted.iter().any(|peer| peer["name"] == "helper")
    })
    .await;
    boss.stop().await;
}

/// `proofkin worker create`, `worker remove` and `profile delete` of a worker beside its running
/// boss (#4420): the boss lets the worker in, then has it in neither its allowlist nor its
/// squads, once the command says so, and what it saves next keeps that. Without a squads file,
/// deleting a worker takes it out of the squads the boss uses and leaves the boss the others.
#[tokio::test]
async fn workers_the_cli_creates_and_deletes_join_and_leave_the_running_boss() {
    let boss = LiveBoss::start(true, |_| {}).await;
    let home = boss.home.path();
    let on_both = |name: &str| {
        let live = boss.page.agent.trusted().get_by_name(name).is_some();
        let saved = boss.profile.trust().unwrap().get_by_name(name).is_some();
        assert_eq!(live, saved, "{name}: live, and as saved");
        live
    };
    let ran = async |args: &str| {
        let (ok, said) = cli_in(home, args).await;
        let used = "The running agent uses it now";
        assert!(ok && said.contains(used), "{args}: {said}");
    };
    boss.save_squad("devs", "m1").await;
    for (n, name, remove) in [
        (1, "helper", "worker remove helper"),
        (2, "spare", "profile delete --profile spare"),
    ] {
        ran(&format!("worker create {name} --owner boss")).await;
        assert!(on_both(name));
        boss.save_m2_quota(n * 10).await;
        assert!(on_both(name), "the boss's save keeps {name}");
        let create = format!("squad create crew{n} --member m2 --member {name}");
        boss.applied(&create).await;

        ran(remove).await;
        assert!(!on_both(name));
        let out = |squads: &Value| !squads["squads"].to_string().contains(name);
        boss.state("no squad with the worker", out).await;
        boss.save_m2_quota(n * 10 + 1).await;
        assert!(!on_both(name), "the boss's save doesn't bring {name} back");
        boss.save_squad(&format!("ops{n}"), "m1").await;
        let saved = std::fs::read_to_string(boss.profile.squads_path()).unwrap();
        assert!(!saved.contains(name), "{saved}");
    }

    ran("worker create late --owner boss").await;
    boss.applied("squad create night --member m2 --member late")
        .await;
    std::fs::remove_file(boss.profile.squads_path()).unwrap();
    ran("worker remove late").await;
    assert!(!on_both("late"));
    assert!(!boss.profile.squads_path().exists());
    boss.applied("squad create qa --member m1").await;
    let squads = ["crew1", "crew2", "devs", "night", "ops1", "ops2", "qa"];
    assert_eq!(saved_squads(&boss.profile), squads);
    let saved = std::fs::read_to_string(boss.profile.squads_path()).unwrap();
    assert!(!saved.contains("late"), "{saved}");
    boss.stop().await;
}

/// The commands beside a running agent that refuses what they ask, as one from before #4420
/// does for a peer that is gone: each saves its change and says that a restart applies it, not
/// that the agent uses it.
#[tokio::test]
async fn the_cli_says_to_restart_an_agent_that_refuses_its_change() {
    let boss = LiveBoss::start(false, |config| {
        let m1 = config.trust.get_by_name("m1").unwrap().id;
        config.trust.set_other_person(m1, true);
    })
    .await;
    let inbox = boss.profile.dir.join("peer-control-requests");
    let refusing = tokio::spawn(async move {
        loop {
            for entry in std::fs::read_dir(&inbox).into_iter().flatten().flatten() {
                let asked = entry.path();
                let kind = asked.extension().and_then(|kind| kind.to_str());
                if matches!(kind, Some("allowlist" | "squads" | "revoke"))
                    && std::fs::remove_file(&asked).is_ok()
                {
                    let answer = asked.with_extension("answer");
                    std::fs::write(&answer, r#"{"Err":"no such peer"}"#).unwrap();
                    std::fs::rename(&answer, asked.with_extension("reply")).unwrap();
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
    let id = boss.m2.id();
    for args in [
        "peers machine-readings m1 on --profile boss",
        "peers github m1 octo-m1 --profile boss",
        "peers revoke m1 --profile boss",
        "peers remove m2 --profile boss",
        &format!("peers ignore {id} --profile boss"),
        "worker create helper --owner boss",
        "worker remove helper",
    ] {
        let (ok, said) = cli_in(boss.home.path(), args).await;
        assert!(ok, "{args}: {said}");
        let unsure =
            "The running agent didn't confirm that it uses the change (no such peer): restart it";
        assert!(said.contains(unsure), "{args}: {said}");
        assert!(!said.contains("uses it now"), "{args}: {said}");
    }
    let saved = boss.profile.trust().unwrap();
    assert!(saved.peers.is_empty(), "{:?}", saved.peers);
    assert!(saved.ignored.contains(&boss.m1.id()) && saved.ignored.contains(&id));
    refusing.abort();
    boss.stop().await;
}

/// Only the owner's own files say who is their own and which squads there are (#4420). A peer
/// with every grant sets neither, by a task, a control request or files it may write in a
/// shared folder; nor does a request in the boss's own inbox that carries them.
#[tokio::test]
async fn no_peers_request_sets_own_or_a_squad_on_the_running_boss() {
    let shared = tempfile::tempdir().unwrap();
    let boss = LiveBoss::start(true, |config| {
        config.executor = Some(Arc::new(Echo));
        let (folder, access) = (shared.path(), Access::WorkspaceWrite);
        config.shares.add("proj", folder, access).unwrap();
        let mut m1 = config.trust.get_by_name("m1").unwrap().clone();
        m1.can_control = true;
        m1.can_upgrade = true;
        m1.access = access;
        m1.shares = vec!["proj".into()];
        config.trust.allow(m1);
    })
    .await;
    let id = boss.m1.id().to_string();
    let squads = json!([{ "name": "crew", "members": ["m1"] }]);
    let expires = Utc::now().timestamp() + 600;
    let peer = json!({ "peer": id, "own": true, "expires": expires }).to_string();
    let squad = json!({ "gone": "m2", "squads": squads, "expires": expires }).to_string();
    let forge = |folder: &std::path::Path| {
        let inbox = folder.join("peer-control-requests");
        std::fs::create_dir_all(&inbox).unwrap();
        std::fs::write(inbox.join("forged-own.allowlist"), &peer).unwrap();
        std::fs::write(inbox.join("forged-squad.squads"), &squad).unwrap();
        inbox
    };

    forge(shared.path());
    let own = json!({ "peers": [{ "name": "m1", "id": id, "own": true }] }).to_string();
    std::fs::write(shared.path().join("peers.json"), own).unwrap();
    let file = json!({ "squads": squads }).to_string();
    std::fs::write(shared.path().join("squads.json"), file).unwrap();
    let asked = "proofkin peers own m1 on; proofkin squad create crew --member m1";
    let task = LlmTask::new(Provider::Copilot, asked).in_share("proj");
    let done = boss.m1.delegate(boss.page.agent.id(), task).await.unwrap();
    assert_eq!(done, format!("echo: {asked}"));
    boss.m1
        .request_peer_control("boss", proofkin::protocol::ControlState::Online, false)
        .await
        .unwrap();

    let inbox = forge(&boss.profile.dir);
    wait_until("the boss answered both forged requests", || {
        ["forged-own.reply", "forged-squad.reply"]
            .iter()
            .all(|reply| inbox.join(reply).is_file())
    })
    .await;

    assert_eq!(boss.marks(), (false, 100));
    let state = fresh_state(boss.page.port, &boss.page.token, "/api/state").await;
    assert_eq!(shown_own(&state, "m1"), Some(false));
    assert!(squad_names(&state).is_empty(), "{}", state["squads"]);
    let said = boss.check("retro: off\nwork #crew:data Count").await;
    assert!(said.contains("there is no squad #crew"), "{said}");
    boss.stop().await;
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
    let state = fresh_state(boss.port, &boss.token, "/api/state").await;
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
