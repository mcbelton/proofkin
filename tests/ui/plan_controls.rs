// The tests of controlling a running plan: pausing and resuming it, moving and restarting its
// steps, and the plans and overlaps it waits for.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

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
    assert_eq!(
        file["sent"]["mid"]["task"]["prompt"],
        format!("mid{}", proofkin::plan::NOT_DONE_NOTE)
    );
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
    for step in ["mid", "late"] {
        let task = tasks.iter().find(|t| t["step"] == step).unwrap();
        let detail = task_detail(port, &token, &task["id"]).await;
        assert_eq!(
            detail["output"].as_str().unwrap().lines().next(),
            Some(format!("echo: {step}").as_str())
        );
    }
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

/// Issue #1800: a restart its owner asked for (`proofkin --upgrade`'s request to the agent's
/// sign-in service) goes ahead at once while a plan run only waits for its step on a peer. The
/// run goes on after the restart as the same run: its step is waited for again, not sent
/// again, and the run is saved once, when it ends.
#[tokio::test]
async fn a_requested_restart_goes_ahead_while_a_plan_waits_on_a_peer_and_the_run_goes_on() {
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
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let worked = Arc::new(Gated {
        gates: [("build".to_owned(), gate.clone())].into(),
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
    profile.save().unwrap();
    let in_progress = profile.runs_in_progress_dir();
    // Its sign-in service runs the boss.
    let service = json!({ "args": [], "working_dir": home.path() });
    std::fs::write(profile.dir.join("service.json"), service.to_string()).unwrap();
    // The boss, and the same boss again after it restarted (its key and profile).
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
            config.task_grace = Duration::from_secs(3600);
            config.upgrade_profile = Some(profile.clone());
            config.service = true;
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
    let text = json!({ "text": "build @worker build" }).to_string();
    let started = request(port, "POST", "/api/plans", &host, Some(&token), Some(&text)).await;
    assert_eq!(started.status, 200, "{}", started.body);
    // The step runs on the worker, which holds it, and the run is kept for a restart.
    let run_id = tokio::time::timeout(wait(), async {
        loop {
            let sent = kept()
                .pop()
                .filter(|file| file["sent"]["build"].is_object());
            if let Some(file) = sent
                && worked.started.lock().unwrap().contains(&"build".to_owned())
            {
                return file["run_id"].as_str().unwrap().to_owned();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the step started on the worker");

    // `proofkin --upgrade` asks the boss to restart: it does at once, while its plan waits. The
    // request is written whole, as `--upgrade` writes it: a half-written one is dropped (#2087).
    proofkin::store::write_atomic(&profile.dir.join("service-restart"), b"999.0.0").unwrap();
    tokio::time::timeout(Duration::from_secs(10), boss.wait_restarting())
        .await
        .expect("the boss restarts while its plan waits for the worker");
    assert!(
        !profile.dir.join("service-restart").exists(),
        "the request was taken"
    );
    // It stops, as its process does to restart, and its service starts it again.
    boss.shutdown().await;
    let (boss, port, token) = start_boss().await;
    let host = format!("127.0.0.1:{port}");
    let feed = state(port, token.clone()).await["feed"].to_string();
    assert!(
        feed.contains(&format!(
            "Plan run {run_id} goes on after the restart: 0 of 1 steps had ended"
        )),
        "{feed}"
    );
    // The worker ends the step it kept running: the run ends, as the same run.
    gate.add_permits(1);
    let (p, t) = (port, token.clone());
    let done = tokio::time::timeout(wait(), async {
        loop {
            let now = state(p, t.clone()).await;
            let tasks = now["tasks"].as_array().unwrap().clone();
            if tasks
                .iter()
                .all(|t| t["status"] == "done" && t["run"].is_string())
            {
                return tasks;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the run ended");
    assert_eq!(done.len(), 1);
    assert_eq!(done[0]["run"], run_id.as_str());
    let detail = task_detail(port, &token, &done[0]["id"]).await;
    assert_eq!(
        detail["output"].as_str().unwrap().lines().next(),
        Some("echo: build")
    );
    assert_eq!(*worked.started.lock().unwrap(), ["build"], "sent once");
    let runs = request(port, "GET", "/api/runs", &host, Some(&token), None)
        .await
        .json();
    assert_eq!(runs["runs"].as_array().unwrap().len(), 1, "saved once");
    assert_eq!(runs["runs"][0]["id"], run_id.as_str());
    assert!(kept().is_empty(), "nothing kept once it ended");
    boss.shutdown().await;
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
        steps.len() == 2 && steps.iter().all(|t| t["paused"]["plan"]["by"] == "a token")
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
    assert_eq!(step_of(&steps, "held")["paused"]["step"]["by"], "a token");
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
/// record.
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

/// Holds each model run until its gate lets one through, noting each run as it starts and
/// each one stopped before it ended: a step's attempts, one at a time (#1600).
struct HeldRuns {
    gate: Semaphore,
    started: Mutex<Vec<String>>,
    stopped: Mutex<Vec<String>>,
}

#[async_trait]
impl Executor for HeldRuns {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, task: &LlmTask, _ctx: &TaskContext) -> anyhow::Result<Ran> {
        let task = &told::as_written(task);
        self.started.lock().unwrap().push(task.prompt.clone());
        let mut stop = NoteStop(&self.stopped, Some(task.prompt.clone()));
        self.gate.acquire().await.unwrap().forget();
        stop.1 = None;
        Ok(Ran::new(format!("echo: {}", task.prompt), None))
    }
}

/// A worker named `name` serving `profile`'s boss with folder `app`, whose check `gate` runs
/// `command`, and `executor` its model.
async fn gate_worker(
    profile: &Profile,
    name: &str,
    executor: Arc<dyn Executor>,
    command: &str,
) -> (Agent, tokio::sync::mpsc::UnboundedReceiver<proofkin::Event>) {
    let mut config = AgentConfig::new(name, SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.trust.allow(signoff_peer_with(
        "boss",
        profile.identity().unwrap().public(),
        Access::Full,
    ));
    config.executor = Some(executor);
    let folder = profile.dir.join(format!("app-{name}"));
    std::fs::create_dir_all(&folder).unwrap();
    config
        .shares
        .add_with(
            "app",
            &folder,
            Access::Full,
            [("gate".into(), command.into())].into(),
            false,
        )
        .unwrap();
    Agent::bind(config).await.unwrap()
}

/// Issue #1600: Move to… on a running step once its attempt ends (`"when": "attempt_end"`)
/// leaves it on its peer while that attempt runs, its card saying where it goes then. Once the
/// attempt has ended (its check failed, and its next attempt began), its peer stops it and it
/// runs on the peer picked, its card saying who moved it, from where and why. Move to… gets
/// how far it got (`GET`), and the move asked for.
#[tokio::test]
async fn a_step_moved_once_its_attempt_ends_runs_on_until_then_and_moves_after() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let held = Arc::new(HeldRuns {
        gate: Semaphore::new(0),
        started: Mutex::default(),
        stopped: Mutex::default(),
    });
    let (worker, _worker_events) = gate_worker(&profile, "worker", held.clone(), "exit 1").await;
    let second = Arc::new(Gated {
        gates: Default::default(),
        started: Default::default(),
        ended: Default::default(),
        stopped: Default::default(),
    });
    let (worker2, _second_events) =
        gate_worker(&profile, "worker2", second.clone(), "exit 0").await;
    let (page, server) = signoff_page(profile.clone(), None).await;
    connect_resume_worker(&page, "worker", &worker).await;
    connect_resume_worker(&page, "worker2", &worker2).await;
    let text = "retro: off\nbuild @worker:app verify=gate attempts=2 build it";
    let started = page
        .call("POST", "/api/plans", Some(json!({ "text": text })))
        .await;
    assert_eq!(started.status, 200, "{}", started.body);
    let plan = started.json()["plan"].as_u64().unwrap();
    until_step(
        &page,
        "build",
        "its first attempt runs on worker",
        |build| build["progress"]["phase"] == "running" && build["progress"]["attempt"] == 1,
    )
    .await;
    let path = format!("/api/plans/{plan}/steps/build/move");
    let so_far = page.call("GET", &path, None).await;
    assert_eq!(so_far.status, 200, "{}", so_far.body);
    let so_far = so_far.json();
    assert_eq!(
        (&so_far["peer"], &so_far["progress"], &so_far["when"]),
        (
            &json!("worker"),
            &json!("attempt 1 of 2"),
            &json!(["now", "attempt_end"])
        )
    );

    let why = "worker is overloaded";
    let ask = json!({ "to": "@worker2", "why": why, "when": "attempt_end" });
    let moved = page.call("POST", &path, Some(ask)).await;
    assert_eq!(moved.status, 200, "{}", moved.body);
    assert_eq!(
        moved.json()["message"],
        format!(
            "Moving step build of plan {plan} from worker to @worker2 once attempt 1 of 2 ends: \
             worker goes on with it until then, and it doesn't move if that finishes the step."
        )
    );
    // It goes on on worker while that attempt runs, its card saying where it goes then.
    let note = "moves to @worker2 once attempt 1 of 2 ends (moved by you)";
    let build = until_step(&page, "build", "its card says where it goes", |build| {
        build["progress"]["text"]
            .as_str()
            .is_some_and(|text| text.ends_with(note))
    })
    .await;
    assert_eq!(
        (&build["status"], &build["target"]),
        (&json!("running"), &json!("worker:app"))
    );
    let so_far = page.call("GET", &path, None).await.json();
    assert_eq!(so_far["moving_to"], "@worker2");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        held.stopped.lock().unwrap().is_empty(),
        "its attempt goes on"
    );
    assert!(
        second.started.lock().unwrap().is_empty(),
        "not on worker2 yet"
    );

    // Its attempt ends, its check failing: worker stops the step as its next attempt begins,
    // and it runs on worker2.
    held.gate.add_permits(1);
    let build = until_step(&page, "build", "it is done on worker2", |build| {
        build["status"] == "done"
    })
    .await;
    assert!(
        build["target"].as_str().unwrap().starts_with("worker2"),
        "{build:#}"
    );
    let said = format!("moved by you from worker: {why}");
    assert!(
        build["note"].as_str().unwrap_or_default().contains(&said),
        "{build:#}"
    );
    wait_until("worker stopped its second attempt", || {
        held.stopped.lock().unwrap().len() == 1
    })
    .await;
    assert_eq!(
        held.started.lock().unwrap().len(),
        2,
        "two attempts on worker"
    );
    assert_eq!(last_lines(&second.ended), ["build it"]);
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
    worker2.shutdown().await;
}

/// Holds each model run until its gate lets one through, as [`HeldRuns`] does, noting in one
/// list what each does in turn. One stopped takes a while to: a step started again before its
/// old attempt stopped would be noted first (#4360).
struct SlowToStop {
    gate: Semaphore,
    did: Mutex<Vec<String>>,
}

/// Notes that the model run of its prompt stopped, a while after it is dropped.
struct StopsSlowly<'a>(&'a SlowToStop, Option<String>);

impl Drop for StopsSlowly<'_> {
    fn drop(&mut self) {
        if let Some(prompt) = self.1.take() {
            std::thread::sleep(Duration::from_millis(500));
            self.0.did.lock().unwrap().push(format!("{prompt} stopped"));
        }
    }
}

#[async_trait]
impl Executor for SlowToStop {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, task: &LlmTask, _ctx: &TaskContext) -> anyhow::Result<Ran> {
        let task = told::as_written(task);
        let prompt = task.prompt.lines().last().unwrap_or_default().to_owned();
        self.did.lock().unwrap().push(format!("{prompt} started"));
        let mut stops = StopsSlowly(self, Some(prompt.clone()));
        self.gate.acquire().await.unwrap().forget();
        stops.1 = None;
        self.did.lock().unwrap().push(format!("{prompt} ended"));
        Ok(Ran::new(format!("echo: {prompt}"), None))
    }
}

/// Issue #4360: a running step moved now to the peer it runs on starts again there. Its silent
/// model stops first, in a folder both attempts share, and only then does the new attempt
/// start, which ends the step. Its card says who moved it, from where and why, as for any
/// move. Moved there once its attempt ends, or with its plan's other steps, it runs on, and a
/// step that isn't running is refused, saying why.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_running_step_starts_again_on_its_own_peer_once_its_silent_attempt_stopped() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let model = Arc::new(SlowToStop {
        gate: Semaphore::new(0),
        did: Mutex::default(),
    });
    let did = || model.did.lock().unwrap().clone();
    let (worker, _worker_events) = gate_worker(&profile, "worker", model.clone(), "exit 0").await;
    // Not with connect_resume_worker: with several threads, the dial of its `allow`, which has
    // no address, can come before its `connect`, which is then skipped.
    let (page, server) = signoff_page(profile.clone(), Some(&worker)).await;
    let text = "retro: off\nbuild @worker:app verify=gate attempts=2 build it\n\
                later after build @worker:app later";
    let started = page
        .call("POST", "/api/plans", Some(json!({ "text": text })))
        .await;
    assert_eq!(started.status, 200, "{}", started.body);
    let plan = started.json()["plan"].as_u64().unwrap();
    until_step(&page, "build", "its model runs on worker", |build| {
        build["progress"]["phase"] == "running"
    })
    .await;
    wait_until("its model started", || did() == ["build it started"]).await;

    // Refused, each saying why: the step runs on.
    let step_path = |step: &str| format!("/api/plans/{plan}/steps/{step}/move");
    let to_worker = json!({ "to": "@worker" });
    let refused = page
        .call("POST", &step_path("later"), Some(to_worker.clone()))
        .await;
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert_eq!(
        refused.json()["error"],
        "step later already goes to @worker"
    );
    let ask = json!({ "to": "@worker", "when": "attempt_end" });
    let refused = page.call("POST", &step_path("build"), Some(ask)).await;
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert_eq!(
        refused.json()["error"],
        "step build already runs on worker: it can start again there only now, not once its \
         attempt ends"
    );
    let path = format!("/api/plans/{plan}/move");
    let all = page.call("POST", &path, Some(to_worker.clone())).await;
    assert!(
        all.body.contains("step build already runs on worker"),
        "{}",
        all.body
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(did(), ["build it started"], "its attempt goes on");

    let why = "it says nothing";
    let ask = json!({ "to": "@worker", "why": why });
    let again = page.call("POST", &step_path("build"), Some(ask)).await;
    assert_eq!(again.status, 200, "{}", again.body);
    assert_eq!(
        again.json()["message"],
        format!(
            "Starting step build of plan {plan} again on worker: worker stops the attempt \
             running there now (its model and checks), and then it starts over there."
        )
    );
    wait_until("a new attempt started on worker", || did().len() == 3).await;
    assert_eq!(
        did(),
        ["build it started", "build it stopped", "build it started"]
    );

    // The new attempt ends the step, and the plan goes on.
    model.gate.add_permits(2);
    let ended = |step: &Value| step["status"] == "done";
    let build = until_step(&page, "build", "the new attempt ended it", ended).await;
    assert_eq!(build["target"], "worker:app");
    let said = format!("moved by you from worker: {why}");
    assert!(
        build["note"].as_str().unwrap_or_default().contains(&said),
        "{build:#}"
    );
    until_step(&page, "later", "the next step ran", ended).await;
    assert_eq!(
        did()[3..],
        ["build it ended", "later started", "later ended"]
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

/// Issue #4360: a step started again on its peer isn't sent there before that peer says its
/// old attempt stopped, and what the old attempt answers changes nothing: neither a result
/// that crossed the stop, nor one that comes while the new attempt runs. The step ends with
/// the new attempt's.
#[tokio::test]
async fn a_late_result_of_the_attempt_a_restart_stopped_changes_nothing() {
    use proofkin::Message;
    use proofkin::protocol::{Phase, Progress};

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (boss, _server) = signoff_page(profile, None).await;
    let mut worker = ReleasePeer::connect(&boss, "worker", Some(env!("CARGO_PKG_VERSION"))).await;
    let answer = |task_id: u64, output: &str| Message::TaskResult {
        task_id,
        ok: true,
        output: output.into(),
        evidence: None,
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
    };
    let says = |task_id: u64, text: &str| Message::TaskProgress {
        task_id,
        progress: Progress::new(Phase::Running, text),
    };
    let text = "retro: off\nbuild @worker:app Build it";
    let started = boss
        .call("POST", "/api/plans", Some(json!({ "text": text })))
        .await;
    assert_eq!(started.status, 200, "{}", started.body);
    let plan = started.json()["plan"].as_u64().unwrap();
    let (old, _) = worker.task().await;
    worker.send(says(old, "the old attempt works")).await;
    let says_text = |step: &Value, said: &str| {
        step["progress"]["text"]
            .as_str()
            .is_some_and(|text| text.contains(said))
    };
    until_step(&boss, "build", "its first attempt runs", |build| {
        says_text(build, "the old attempt works")
    })
    .await;

    let path = format!("/api/plans/{plan}/steps/build/move");
    let again = boss
        .call("POST", &path, Some(json!({ "to": "@worker" })))
        .await;
    assert_eq!(again.status, 200, "{}", again.body);
    // Its peer is told to stop it, and isn't sent the step again while it hasn't answered,
    // also if the step is paused meanwhile and goes on.
    let mut stopped = false;
    for asked in [None, Some("pause"), Some("resume")] {
        if let Some(asked) = asked {
            let path = format!("/api/plans/{plan}/steps/build/{asked}");
            let answered = boss.call("POST", &path, None).await;
            assert_eq!(answered.status, 200, "{}", answered.body);
        }
        let _ = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let line = worker.reader.next_line().await.unwrap().expect("boss left");
                match serde_json::from_str(&line) {
                    Ok(Message::TaskCancel { task_id }) => stopped |= task_id == old,
                    Ok(Message::TaskRequest { .. }) => panic!("sent again before it stopped"),
                    _ => {}
                }
            }
        })
        .await;
        assert!(stopped, "the boss told its peer to stop it");
    }

    // The old attempt had finished as the stop reached it: the step starts again all the same.
    worker.send(answer(old, "the old attempt's result")).await;
    let (new, _) = worker.task().await;
    assert_ne!(new, old);
    // It answers once more while the new attempt runs, whose word after it shows it was heard.
    worker.send(answer(old, "the old attempt's result")).await;
    worker.send(says(new, "the new attempt works")).await;
    let build = until_step(&boss, "build", "its new attempt runs", |build| {
        says_text(build, "the new attempt works")
    })
    .await;
    assert_eq!(build["status"], "running", "{build:#}");
    worker.send(answer(new, "the new attempt's result")).await;
    let build = until_step(&boss, "build", "it is done", |build| {
        build["status"] == "done"
    })
    .await;
    let detail = task_detail(boss.port, &boss.token, &build["id"]).await;
    let output = detail["output"].as_str().unwrap();
    assert!(output.starts_with("the new attempt's result"), "{output}");
    assert!(!output.contains("old attempt"), "{output}");
    boss.agent.shutdown().await;
}

/// Issue #4360: a step doesn't start again on a peer whose release answers a stop while the old
/// attempt may still work in the folder: that is refused, saying why, and the step runs on.
#[tokio::test]
async fn a_step_isnt_started_again_on_a_peer_that_doesnt_say_when_it_stopped() {
    use proofkin::Message;
    use proofkin::protocol::{Phase, Progress};

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (boss, _server) = signoff_page(profile, None).await;
    let mut older = ReleasePeer::connect(&boss, "older", Some("0.56.41")).await;
    let text = "retro: off\nbuild @older:app Build it";
    let started = boss
        .call("POST", "/api/plans", Some(json!({ "text": text })))
        .await;
    assert_eq!(started.status, 200, "{}", started.body);
    let plan = started.json()["plan"].as_u64().unwrap();
    let (task_id, _) = older.task().await;
    older
        .send(Message::TaskProgress {
            task_id,
            progress: Progress::new(Phase::Running, "it works"),
        })
        .await;
    until_step(&boss, "build", "it runs on older", |build| {
        build["progress"]["phase"] == "running"
    })
    .await;

    let path = format!("/api/plans/{plan}/steps/build/move");
    let refused = boss
        .call("POST", &path, Some(json!({ "to": "@older" })))
        .await;
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert_eq!(
        refused.json()["error"],
        "step build can't start again on older: its Proofkin release doesn't say when the old \
         attempt has stopped; upgrade older, or move the step to another peer"
    );
    let stopped = tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            let line = older.reader.next_line().await.unwrap().expect("boss left");
            if let Ok(Message::TaskCancel { .. }) = serde_json::from_str(&line) {
                return;
            }
        }
    })
    .await;
    assert!(stopped.is_err(), "its attempt goes on");
    boss.agent.shutdown().await;
}

/// Issue #4360: a step to start again on a peer that never says it stopped still moves to
/// another peer at once when its owner says so.
#[tokio::test]
async fn a_step_starting_again_on_a_peer_that_never_answers_still_moves_to_another() {
    use proofkin::Message;
    use proofkin::protocol::{Phase, Progress};

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (boss, _server) = signoff_page(profile, None).await;
    let release = Some(env!("CARGO_PKG_VERSION"));
    let mut silent = ReleasePeer::connect(&boss, "silent", release).await;
    let mut other = ReleasePeer::connect(&boss, "other", release).await;
    let text = "retro: off\nbuild @silent:app Build it";
    let started = boss
        .call("POST", "/api/plans", Some(json!({ "text": text })))
        .await;
    assert_eq!(started.status, 200, "{}", started.body);
    let plan = started.json()["plan"].as_u64().unwrap();
    let (old, _) = silent.task().await;
    silent
        .send(Message::TaskProgress {
            task_id: old,
            progress: Progress::new(Phase::Running, "it works"),
        })
        .await;
    until_step(&boss, "build", "it runs on silent", |build| {
        build["progress"]["phase"] == "running"
    })
    .await;

    let path = format!("/api/plans/{plan}/steps/build/move");
    let again = boss
        .call("POST", &path, Some(json!({ "to": "@silent" })))
        .await;
    assert_eq!(again.status, 200, "{}", again.body);
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let line = silent.reader.next_line().await.unwrap().expect("boss left");
            if let Ok(Message::TaskCancel { task_id }) = serde_json::from_str(&line)
                && task_id == old
            {
                return;
            }
        }
    })
    .await
    .expect("the boss told its peer to stop it");

    let moved = boss
        .call("POST", &path, Some(json!({ "to": "@other" })))
        .await;
    assert_eq!(moved.status, 200, "{}", moved.body);
    let (new, _) = tokio::time::timeout(Duration::from_secs(30), other.task())
        .await
        .expect("it runs on the other peer");
    assert_ne!(new, old);
    boss.agent.shutdown().await;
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
    assert_eq!(file["paused"]["plan"]["by"], "a token", "{file}");
    assert_eq!(file["paused"]["steps"]["third"]["by"], "a token", "{file}");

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
                && steps.iter().all(|t| t["paused"]["plan"]["by"] == "a token")
        })
        .await;
    assert_eq!(step_of(&steps, "third")["paused"]["step"]["by"], "a token");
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
        message.starts_with(&format!("Shares 1 file with plan {first} (")),
        "{message}"
    );
    assert_eq!(overlaps[0]["details"], json!(["ui/app.js"]));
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

    // A plan that waits: its card says so, naming the files that make it wait (#2034).
    let waiting = boss.plan(&waiting_text).await;
    boss.until("the waiting plan's card says what it waits for", |steps| {
        paused_of(steps, "fix").is_some_and(|p| {
            p["waits"][0]["wait"] == format!("plan {first}")
                && p["waits"][0]["text"].as_str().is_some_and(|text| {
                    text.starts_with(&format!("Waiting for plan {first} ("))
                        && text.ends_with(
                            "to finish and merge its pull requests: both change ui/app.js",
                        )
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

/// The plan pauses and resumes the boss of `rig` audited, as the log says them, checked against
/// the activity: one line there for each, in the same words and order (#4359).
async fn pauses_recorded(
    rig: &PauseRig,
    boss: &PauseBoss,
) -> Vec<proofkin::audit::PlanPauseRecord> {
    let profile = Profile::open_in(rig.home.path(), "boss").unwrap();
    let audited: Vec<_> = AuditLog::read_records(&profile.audit_path(), usize::MAX)
        .unwrap()
        .into_iter()
        .filter_map(|record| match record {
            proofkin::audit::AuditRecord::PlanPause(record) => Some(record),
            _ => None,
        })
        .collect();
    let feed = boss.call("GET", "/api/state").await.json()["feed"].clone();
    let mut said: Vec<(u64, String)> = feed
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| Some((item["id"].as_u64()?, item["text"].as_str()?.to_owned())))
        .filter(|(_, text)| text.starts_with("Paused ") || text.starts_with("Resumed "))
        .collect();
    said.sort();
    let said: Vec<String> = said.into_iter().map(|(_, text)| text).collect();
    let texts: Vec<String> = audited.iter().map(|record| record.text()).collect();
    assert_eq!(said, texts, "the activity says each once");
    audited
}

/// Issue #4359: each pause and resume of a plan or a step that takes effect writes one audit
/// line and one activity line, saying where it came from: the web UI, with its page when it
/// names one it has, the CLI, or the API. A page makes no other client's request look like the
/// web UI's, and no header makes a tab's look like the CLI's. A tab on this computer is the
/// owner; the agent's link, which the CLI uses too, is a token. A refused one (already so, no
/// such plan, a client that may not) writes neither. The card, and the pause kept with the run,
/// say where it came from too.
#[tokio::test]
async fn each_pause_and_resume_of_a_plan_or_step_is_recorded_once_with_where_it_came_from() {
    let rig = PauseRig::new(&["first"]).await;
    let boss = rig.boss().await;
    let profile = Profile::open_in(rig.home.path(), "boss").unwrap();
    let session = new_ui_session(boss.port, &boss.token).await;
    let connected = boss.call("POST", "/api/connect").await;
    assert_eq!(connected.status, 200, "{}", connected.body);
    let client = connected.json()["token"].as_str().unwrap().to_owned();
    let plan = boss
        .plan("first @worker first\nsecond after first @worker second")
        .await;
    rig.until_started("first", 1).await;

    let whole = format!("/api/plans/{plan}");
    let step = format!("/api/plans/{plan}/steps/second");
    let (tab, link) = (session.as_str(), boss.token.as_str());
    let (tasks, lead) = (Some(r#"{"page":"tasks"}"#), Some(r#"{"page":"lead"}"#));
    let web = Some("web_ui");
    let cli = Some("cli");
    let post = async |path: String, token: &str, from: Option<&str>, body: Option<&str>| {
        let headers: Vec<_> = from
            .map(|from| ("X-Proofkin-From", from))
            .into_iter()
            .collect();
        request_with(
            boss.port,
            "POST",
            &path,
            &boss.host,
            Some(token),
            body,
            &headers,
        )
        .await
    };
    // Each request, and where its line says it came from; none for a refused one.
    let mut expected: Vec<String> = Vec::new();
    let mut who: Vec<&str> = Vec::new();
    for (of, action, token, from, body, status, source) in [
        (
            &whole,
            "pause",
            tab,
            None,
            tasks,
            200,
            "the web UI, Tasks page",
        ),
        (&whole, "pause", tab, None, tasks, 409, ""),
        (&whole, "resume", client.as_str(), None, tasks, 401, ""),
        (&whole, "resume", tab, None, None, 200, "the web UI"),
        (&whole, "resume", tab, None, None, 409, ""),
        (&step, "pause", tab, web, lead, 200, "the web UI, Lead page"),
        (&step, "pause", link, cli, None, 409, ""),
        (&step, "resume", link, cli, tasks, 200, "the CLI"),
        (&step, "resume", link, cli, None, 409, ""),
        (&step, "pause", link, None, lead, 200, "the API"),
        (
            &step,
            "resume",
            tab,
            None,
            Some(r#"{"page":"mail"}"#),
            200,
            "the web UI",
        ),
        (
            &whole,
            "pause",
            tab,
            None,
            Some("not JSON"),
            200,
            "the web UI",
        ),
        (&whole, "resume", link, Some("mail"), tasks, 200, "the API"),
        // Only a signed-in tab is the web UI, whatever another client says.
        (&step, "pause", link, web, lead, 200, "the API"),
        (&step, "resume", link, web, None, 200, "the API"),
        // And a tab is always the web UI, whatever it says.
        (&step, "pause", tab, cli, lead, 200, "the web UI, Lead page"),
        (&step, "resume", tab, cli, None, 200, "the web UI"),
    ] {
        let res = post(format!("{of}/{action}"), token, from, body).await;
        assert_eq!(res.status, status, "{of}/{action}: {}", res.body);
        if status == 200 {
            let (did, held) = match (action, of == &whole) {
                ("pause", true) => ("Paused plan", "no step starts until you resume it"),
                ("pause", false) => (
                    "Paused step second of plan",
                    "it doesn't run until you resume it",
                ),
                (_, true) => ("Resumed plan", "its steps can start again"),
                (_, false) => ("Resumed step second of plan", "it can run again"),
            };
            expected.push(format!("{did} {plan} (from {source}): {held}."));
            who.push(if token == tab { "you" } else { "a token" });
        }
    }
    let gone = post("/api/plans/999999/pause".to_owned(), tab, None, tasks).await;
    assert_eq!(gone.status, 404, "{}", gone.body);

    // As `proofkin plan pause|resume` does.
    for (step, resume) in [
        (None, false),
        (None, true),
        (Some("second"), false),
        (Some("second"), true),
    ] {
        let said = ui::pause_plan_in_running_ui(&profile, plan, step, resume).await;
        assert!(said.unwrap().is_some(), "the web UI runs");
        let again = ui::pause_plan_in_running_ui(&profile, plan, step, resume).await;
        assert!(again.is_err(), "it is already so");
    }
    expected.extend([
        format!("Paused plan {plan} (from the CLI): no step starts until you resume it."),
        format!("Resumed plan {plan} (from the CLI): its steps can start again."),
        format!(
            "Paused step second of plan {plan} (from the CLI): it doesn't run until you resume it."
        ),
        format!("Resumed step second of plan {plan} (from the CLI): it can run again."),
    ]);
    who.extend(["a token"; 4]);
    let audited = pauses_recorded(&rig, &boss).await;
    let texts: Vec<String> = audited.iter().map(|record| record.text()).collect();
    assert_eq!(texts, expected);
    let by: Vec<&str> = audited.iter().map(|record| record.by.as_str()).collect();
    assert_eq!(by, who);
    assert!(audited.iter().all(|r| r.plan == plan));

    // Each card, and the run kept for a restart, say where its pause came from.
    let paused = post(format!("{whole}/pause"), tab, None, tasks).await;
    assert_eq!(paused.status, 200, "{}", paused.body);
    let paused = ui::pause_plan_in_running_ui(&profile, plan, Some("second"), false).await;
    assert!(paused.unwrap().is_some());
    let steps = boss
        .until("both pauses are on the card", |steps| {
            step_of(steps, "second")["paused"]["plan"].is_object()
                && step_of(steps, "second")["paused"]["step"].is_object()
        })
        .await;
    let card = &step_of(&steps, "second")["paused"];
    assert_eq!(card["plan"]["from"], "from the web UI, Tasks page");
    assert_eq!(card["step"]["from"], "from the CLI");
    let kept = rig.kept();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0]["paused"]["plan"]["from"], "web_ui");
    assert_eq!(
        kept[0]["paused"]["plan"]["place"],
        json!({ "page": "tasks" })
    );
    assert_eq!(kept[0]["paused"]["steps"]["second"]["from"], "command_line");

    // The API's list and `proofkin audit` find and say them.
    let listed = boss
        .call("GET", "/api/audit?kind=plan_pause&from=cli&limit=100")
        .await
        .json();
    let entries = listed["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 6, "{listed}");
    assert_eq!(entries[1]["plan_pause_text"], expected[expected.len() - 1]);
    let cli_profile = rig.home.path().join("profiles").join("boss");
    std::fs::create_dir_all(&cli_profile).unwrap();
    std::fs::copy(profile.audit_path(), cli_profile.join("audit.jsonl")).unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
        .args(["audit", "--kind", "plan_pause", "--profile", "boss"])
        .env("PROOFKIN_HOME", rig.home.path())
        .env("PROOFKIN_SECRET_STORE", "file")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let shown = String::from_utf8(out.stdout).unwrap();
    for line in &expected {
        assert!(shown.contains(line), "{line} not in {shown}");
    }
    boss.agent.shutdown().await;
}

/// Issue #4359: when another GitHub account the owner allows pauses a plan through a tunnel, the
/// audit line, its search and the step's card name that account, not the owner, and the tab
/// can't pass for the CLI. The owner's own account there is still "you".
#[tokio::test]
async fn a_plan_paused_by_another_allowed_github_account_names_it_not_the_owner() {
    use sha2::{Digest, Sha256};

    let rig = PauseRig::new(&["first"]).await;
    let profile = Profile::open_in(rig.home.path(), "boss").unwrap();
    let tunnel = "abc123-7420.usw2.devtunnels.ms";
    profile.set_github("alice", "github.com").unwrap();
    profile.add_ui_host(tunnel, false).unwrap();
    profile
        .set_ui_github_client_id(Some("Ov23liFakeClient1234"))
        .unwrap();
    profile.allow_ui_github_account("bob").unwrap();
    // Their tabs, signed in with GitHub at the tunnel.
    let (alice, bob) = ("a".repeat(64), "b".repeat(64));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let now = u64::try_from(now).unwrap();
    let sessions: Vec<Value> = [("alice", &alice), ("bob", &bob)]
        .into_iter()
        .map(|(login, token)| {
            json!({
                "sha256": data_encoding::HEXLOWER.encode(&Sha256::digest(token.as_bytes())),
                "created_ns": now,
                "last_used_ns": now,
                "github": { "login": login, "host": tunnel },
            })
        })
        .collect();
    std::fs::write(
        profile.dir.join("ui-sessions.json"),
        Value::Array(sessions).to_string(),
    )
    .unwrap();
    let boss = rig.boss().await;
    let plan = boss
        .plan("first @worker first\nsecond after first @worker second")
        .await;
    rig.until_started("first", 1).await;

    let post = async |action: &str, token: &str| {
        let res = request_with(
            boss.port,
            "POST",
            &format!("/api/plans/{plan}/{action}"),
            tunnel,
            Some(token),
            Some(r#"{"page":"tasks"}"#),
            &[("X-Proofkin-From", "cli")],
        )
        .await;
        assert_eq!(res.status, 200, "{action}: {}", res.body);
    };
    post("pause", &bob).await;
    let steps = boss
        .until("the card says its plan is paused", |steps| {
            step_of(steps, "second")["paused"]["plan"].is_object()
        })
        .await;
    let card = &step_of(&steps, "second")["paused"]["plan"];
    assert_eq!(card["by"], "peer bob");
    assert_eq!(card["from"], "from the web UI, Tasks page");
    post("resume", &alice).await;

    let audited = pauses_recorded(&rig, &boss).await;
    let texts: Vec<String> = audited.iter().map(|record| record.text()).collect();
    let by_bob = format!(
        "Paused plan {plan} (by peer bob, from the web UI, Tasks page): no step starts until you \
         resume it."
    );
    let by_owner =
        format!("Resumed plan {plan} (from the web UI, Tasks page): its steps can start again.");
    assert_eq!(texts, [by_bob.as_str(), by_owner.as_str()]);
    let by: Vec<&str> = audited.iter().map(|record| record.by.as_str()).collect();
    assert_eq!(by, ["peer bob", "you"]);
    for (query, found) in [
        ("by=peer&q=bob", &by_bob),
        ("by=peer", &by_bob),
        ("by=you", &by_owner),
    ] {
        let path = format!("/api/audit?kind=plan_pause&{query}");
        let listed = boss.call("GET", &path).await.json();
        let entries = listed["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 1, "{query}: {listed}");
        assert_eq!(entries[0]["plan_pause_text"], found.as_str(), "{query}");
    }
    boss.agent.shutdown().await;
}

/// Issue #4359: pausing or resuming an Idea pauses or resumes its running plan with one audit
/// line and one activity line, from that Idea. When the plan is already so, only the Idea
/// changes, and neither line is written.
#[tokio::test]
async fn an_ideas_pause_and_resume_of_its_plan_are_recorded_as_from_that_idea() {
    use proofkin::idea::{Idea, Ideas, NewFlow, StageRun, Status};

    let rig = PauseRig::new(&["first"]).await;
    let boss = rig.boss().await;
    let profile = Profile::open_in(rig.home.path(), "boss").unwrap();
    let plan = boss
        .plan("first @worker first\nsecond after first @worker second")
        .await;
    rig.until_started("first", 1).await;
    // An Idea whose first stage runs that plan.
    let ideas = Ideas::new(profile.dir.join("ideas"));
    let flow = ideas
        .create(NewFlow {
            idea: Idea {
                problem: "People forget what they want to buy.".into(),
                ..Idea::default()
            },
            peer: "worker".into(),
            folder: "data".into(),
            ..NewFlow::default()
        })
        .unwrap();
    ideas
        .update(&flow.id, |flow| {
            let stage = &mut flow.stages[0];
            stage.status = Status::Running;
            stage.attempt = 1;
            stage.runs.push(StageRun {
                attempt: 1,
                playbook: "spec".into(),
                plan,
                run: "not-saved-yet".into(),
                lands: false,
                verdict: None,
                passed: false,
            });
            Ok(())
        })
        .unwrap();

    let post = async |path: String| {
        let res = boss.call("POST", &path).await;
        assert_eq!(res.status, 200, "{path}: {}", res.body);
    };
    post(format!("/api/ideas/{}/pause", flow.id)).await;
    let steps = boss
        .until("the card says its plan is paused", |steps| {
            step_of(steps, "second")["paused"]["plan"].is_object()
        })
        .await;
    assert_eq!(
        step_of(&steps, "second")["paused"]["plan"]["from"],
        format!("from {}", flow.id)
    );
    post(format!("/api/ideas/{}/resume", flow.id)).await;
    let from_idea = [
        format!(
            "Paused plan {plan} (from {}): no step starts until you resume it.",
            flow.id
        ),
        format!(
            "Resumed plan {plan} (from {}): its steps can start again.",
            flow.id
        ),
    ];
    let audited = pauses_recorded(&rig, &boss).await;
    let texts: Vec<String> = audited.iter().map(|record| record.text()).collect();
    assert_eq!(texts, from_idea);
    assert!(
        audited.iter().all(|record| record.by == "a token"),
        "by who asked the Idea to: {audited:?}"
    );

    // Its plan is paused already: the Idea's pause changes nothing of the plan.
    post(format!("/api/plans/{plan}/pause")).await;
    post(format!("/api/ideas/{}/pause", flow.id)).await;
    let audited = pauses_recorded(&rig, &boss).await;
    assert_eq!(audited.len(), 3, "{audited:?}");
    boss.agent.shutdown().await;
}

/// #3610: a cleared overlap isn't released a second time by Start without waiting.
/// Start now, on the same route, releases two waits and says so separately.
#[tokio::test]
async fn manual_plan_wait_changes_name_the_actor_source_and_waits_in_audit_feed_and_run() {
    use proofkin::runs::{RunRecord, utc};

    let rig = PauseRig::new(&["hang"]).await;
    let boss = rig.boss().await;
    let session = new_ui_session(boss.port, &boss.token).await;
    let gate = boss.plan("hang @worker hang").await;
    rig.until_started("hang", 1).await;
    let edit = boss
        .plan(&format!("wait: plan {gate}\nedit @worker edit src/x.rs"))
        .await;
    let fix = boss
        .plan(&format!("wait: plan {gate}\nfix @worker fix src/x.rs"))
        .await;
    boss.until("Run after it is offered for the overlap", |steps| {
        paused_of(steps, "fix").is_some_and(|p| p["overlaps"][0]["plan"] == edit)
    })
    .await;
    let now = boss
        .plan(&format!("wait: plan {gate}\nother @worker other"))
        .await;
    let path = format!("/api/plans/{fix}/waits");
    let other = format!("/api/plans/{now}/waits");
    let body = json!({ "wait": format!("plan {edit}") }).to_string();
    let web = ("X-Proofkin-From", "web_ui");
    for (method, url, token, headers, status) in [
        (
            "POST",
            &path,
            &boss.token,
            vec![("X-Proofkin-From", "cli")],
            200,
        ),
        ("POST", &path, &session, vec![web], 409),
        (
            "POST",
            &format!("{path}/not-overlap"),
            &boss.token,
            vec![("X-Proofkin-From", "unknown")],
            200,
        ),
        ("DELETE", &path, &session, vec![web], 200),
        ("POST", &other, &boss.token, vec![], 200),
        (
            "DELETE",
            &other,
            &session,
            vec![web, ("X-Proofkin-Action", "start_now")],
            200,
        ),
    ] {
        let res = request_with(
            boss.port,
            method,
            url,
            &boss.host,
            Some(token),
            (method == "POST").then_some(body.as_str()),
            &headers,
        )
        .await;
        assert_eq!(res.status, status, "{method} {url}: {}", res.body);
    }

    let audit = boss.call("GET", "/api/audit?kind=plan_wait").await.json();
    let entries = audit["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 5, "{audit}");
    let feed = boss.call("GET", "/api/state").await.json()["feed"].clone();
    let gate_wait = format!("plan {gate}");
    let edit_wait = format!("plan {edit}");
    let expected = [
        (
            fix,
            "run_after",
            "a token",
            "command_line",
            json!([edit_wait]),
            format!("Plan {fix} waits for plan {edit} (by a token, CLI)"),
        ),
        (
            fix,
            "not_overlap",
            "a token",
            "api",
            json!([edit_wait]),
            format!(
                "Plan {fix} no longer waits for plan {edit} (by a token, API): not a real overlap"
            ),
        ),
        (
            fix,
            "start_without_waiting",
            "you",
            "web_ui",
            json!([gate_wait]),
            format!(
                "Plan {fix} starts without waiting (by you, web UI): it waited for plan {gate}"
            ),
        ),
        (
            now,
            "run_after",
            "a token",
            "api",
            json!([edit_wait]),
            format!("Plan {now} waits for plan {edit} (by a token, API)"),
        ),
        (
            now,
            "start_now",
            "you",
            "web_ui",
            json!([gate_wait, edit_wait]),
            format!(
                "Plan {now} starts now (by you, web UI): it waited for plan {gate} and plan {edit}"
            ),
        ),
    ];
    // PauseRig uses the temp directory itself as the profiles folder.
    let profile = Profile::open_in(rig.home.path(), "boss").unwrap();
    let cli_profile = rig.home.path().join("profiles").join("boss");
    std::fs::create_dir_all(&cli_profile).unwrap();
    std::fs::copy(profile.audit_path(), cli_profile.join("audit.jsonl")).unwrap();
    let cli = |args: &[&str]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
            .args(args)
            .args(["--profile", "boss"])
            .env("PROOFKIN_HOME", rig.home.path())
            .env("PROOFKIN_SECRET_STORE", "file")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let listed = cli(&["audit", "--kind", "plan_wait"]);
    let found = cli(&["audit", "--kind", "plan_wait", "--search", &fix.to_string()]);
    assert!(found.contains(&expected[2].5), "{found}");
    for (entry, (plan, action, by, from, waits, line)) in entries.iter().rev().zip(expected) {
        assert_eq!(entry["plan"], plan);
        assert_eq!(entry["plan_wait"], action);
        assert_eq!(entry["by"], by);
        assert_eq!(entry["from"], from);
        assert_eq!(entry["waits"], waits);
        assert_eq!(entry["plan_wait_text"], line);
        assert!(listed.contains(&line), "{listed}");
        assert!(
            feed.as_array().unwrap().iter().any(|f| f["text"] == line),
            "{feed}"
        );
    }

    // Both runs end before either dependency does. The CLI rebuilds the report from run.json.
    let ended = boss
        .until("both released plans finished and were saved", |steps| {
            ["fix", "other"].iter().all(|step| {
                let s = step_of(steps, step);
                s["status"] == "done" && s["run"].is_string()
            })
        })
        .await;
    for (plan, step) in [(fix, "fix"), (now, "other")] {
        let id = step_of(&ended, step)["run"].as_str().unwrap();
        let dir = profile.runs_dir();
        let run = RunRecord::load(&dir, id).unwrap();
        assert_eq!(run.plan, Some(plan));
        let saved = std::fs::read_to_string(dir.join(id).join("report.md")).unwrap();
        let details = boss.call("GET", &format!("/api/runs/{id}")).await.json();
        let cli_run = cli_profile.join("runs").join(id);
        std::fs::create_dir_all(&cli_run).unwrap();
        std::fs::copy(dir.join(id).join("run.json"), cli_run.join("run.json")).unwrap();
        let shown = cli(&["runs", "show", id]);
        let mut releases = Vec::new();
        for entry in entries
            .iter()
            .rev()
            .filter(|e| e["plan"] == plan && e["plan_wait"] != "run_after")
        {
            assert_eq!(entry["run"], id);
            let ms = entry["ts_ms"].as_u64().unwrap();
            for wait in entry["waits"].as_array().unwrap() {
                releases.push(json!({
                    "wait": wait, "action": entry["plan_wait"], "by": entry["by"],
                    "from": entry["from"], "ts_ms": ms
                }));
                let text = if plan == now {
                    let wait = wait.as_str().unwrap();
                    format!("Plan {now} starts now (by you, web UI): it waited for {wait}")
                } else {
                    entry["plan_wait_text"].as_str().unwrap().to_owned()
                };
                let line = format!("- {}.{:03} UTC: {text}", utc(ms / 1000), ms % 1000);
                for report in [&saved, &shown, details["report"].as_str().unwrap()] {
                    assert!(
                        report.lines().any(|l| l == line),
                        "{line} missing from {report}"
                    );
                }
            }
        }
        assert_eq!(json!(run.released_waits), json!(releases));
        assert_eq!(details["released_waits"], json!(releases));
    }
    rig.open("hang", 1);
    let done = boss
        .until("all plans finished", |steps| {
            steps.len() == 4
                && steps
                    .iter()
                    .all(|s| s["status"] == "done" && s["run"].is_string())
        })
        .await;
    let met = step_of(&done, "edit")["run"].as_str().unwrap();
    let details = boss.call("GET", &format!("/api/runs/{met}")).await.json();
    assert_eq!(details["released_waits"], json!([]), "its wait was met");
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

fn wait_on_overlaps(rig: &PauseRig) {
    use proofkin::github::{Repo, RepoStore};

    let clone = rig.home.path().join("clone");
    std::fs::create_dir_all(clone.join(".proofkin")).unwrap();
    std::fs::write(
        clone.join(".proofkin").join("plan-conventions.md"),
        "---\nwait: overlapping\n---\n",
    )
    .unwrap();
    let profile = Profile::open_in(rig.home.path(), "boss").unwrap();
    RepoStore {
        repos: vec![Repo {
            name: "data".into(),
            slug: "acme/data".into(),
            host: "github.com".into(),
            path: clone,
            branch: "main".into(),
        }],
    }
    .save(&profile.repos_path())
    .unwrap();
}

/// A manual start passes the overlap check even if a separate pause prevents the first send.
#[tokio::test]
async fn an_unmarked_release_of_an_overlap_survives_a_restart_before_the_first_step() {
    let rig = PauseRig::new(&["edit src/x.rs"]).await;
    wait_on_overlaps(&rig);
    let boss = rig.boss().await;
    let edit = boss.plan("edit @worker:data edit src/x.rs").await;
    rig.until_started("edit src/x.rs", 1).await;
    let fix = boss.plan("fix @worker:data fix src/x.rs").await;
    let wait = format!("plan {edit}");
    boss.until("the overlap holds the plan", |steps| {
        paused_of(steps, "fix").is_some_and(|p| p["waits"][0]["wait"] == wait)
    })
    .await;
    let plan = format!("/api/plans/{fix}");
    let paused = boss.call("POST", &format!("{plan}/pause")).await;
    assert_eq!(paused.status, 200, "{}", paused.body);
    let released = boss.call("DELETE", &format!("{plan}/waits")).await;
    assert_eq!(released.status, 200, "{}", released.body);
    let audit = boss
        .call("GET", "/api/audit?kind=plan_wait&by=token&from=api")
        .await
        .json();
    let record = &audit["entries"][0];
    assert_eq!(record["plan_wait"], "start_without_waiting", "{audit}");
    assert_eq!(record["waits"], json!([wait]));
    let steps = boss
        .until("the added wait stays on the card as dropped", |steps| {
            let line = &step_of(steps, "fix")["plan_run"]["waits"][0];
            line["wait"] == wait && line["state"] == "dropped"
        })
        .await;
    let profile = Profile::open_in(rig.home.path(), "boss").unwrap();
    let editing = &step_of(&steps, "edit")["id"];
    let fixing = &step_of(&steps, "fix")["id"];
    wait_kept(
        &profile.tasks_path(),
        &format!("{editing}:running {fixing}:waiting"),
    )
    .await;
    boss.agent.shutdown().await;

    let boss = rig.boss().await;
    let resumed = boss.call("POST", &format!("{plan}/resume")).await;
    assert_eq!(resumed.status, 200, "{}", resumed.body);
    let steps = boss
        .until("the released plan finishes first", |steps| {
            let step = step_of(steps, "fix");
            step["status"] == "done" && step["run"].is_string()
        })
        .await;
    let run = step_of(&steps, "fix")["run"].as_str().unwrap();
    assert_eq!(record["run"], run);
    let details = boss.call("GET", &format!("/api/runs/{run}")).await.json();
    assert_eq!(
        details["released_waits"],
        json!([{
            "wait": wait, "by": "a token", "from": "api",
            "action": "start_without_waiting", "ts_ms": record["ts_ms"]
        }])
    );
    rig.open("edit src/x.rs", 1);
    boss.agent.shutdown().await;
}

/// With `wait: overlapping` in the plan conventions of folder data (acme/data), a plan waits at
/// its start for the overlapping plans that started before it, and one that hasn't started
/// holds none (#1593). Plan A waits for plan C, so it hasn't started. Plan B changes src/x.rs,
/// as plan A does: the plan check notes the overlap with plan A without a fix, and plan B
/// starts at once. Once plan C is done, plan A reaches its start and waits for plan B: its card
/// says so and its step doesn't start until plan B is done.
#[tokio::test]
async fn a_plan_reaching_its_start_waits_for_the_overlapping_plan_that_started_before_it() {
    let rig = PauseRig::new(&["hold", "edit src/x.rs"]).await;
    wait_on_overlaps(&rig);
    let boss = rig.boss().await;
    let c = boss.plan("hold @worker hold").await;
    rig.until_started("hold", 1).await;
    let a = boss
        .plan(&format!("wait: plan {c}\nfix @worker:data fix src/x.rs"))
        .await;
    boss.until("plan A waits for plan C", |steps| {
        paused_of(steps, "fix").is_some_and(|p| p["waits"][0]["wait"] == format!("plan {c}"))
    })
    .await;

    let edit = "edit @worker:data edit src/x.rs";
    let problems = boss.check(edit).await;
    let overlaps = problems_coded(&problems, "plan_overlap");
    assert_eq!(overlaps.len(), 1, "{problems:#?}");
    let message = overlaps[0]["message"].as_str().unwrap();
    assert!(
        message.contains(&format!(
            "plan {a} hasn't started, so it makes no plan wait"
        )),
        "{message}"
    );
    assert!(overlaps[0]["fixes"].is_null(), "{problems:#?}");
    let b = boss.plan(edit).await;
    rig.until_started("edit src/x.rs", 1).await;

    rig.open("hold", 1);
    boss.until("plan A, at its start, waits for plan B", |steps| {
        paused_of(steps, "fix").is_some_and(|p| {
            p["waits"].as_array().is_some_and(|waits| waits.len() == 1)
                && p["waits"][0]["wait"] == format!("plan {b}")
                && p["waits"][0]["text"].as_str().is_some_and(|text| {
                    text.starts_with(&format!("Waiting for plan {b} ("))
                        && text.ends_with(
                            "to finish and merge its pull requests: both change src/x.rs",
                        )
                })
        })
    })
    .await;
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(
        rig.started("fix src/x.rs"),
        0,
        "plan A started beside plan B"
    );

    rig.open("edit src/x.rs", 1);
    let steps = boss
        .until("plan A started once plan B was done", |steps| {
            status_of(steps, "fix") == "done"
        })
        .await;
    assert!(step_of(&steps, "fix")["paused"].is_null(), "{steps:#?}");
    assert_eq!(rig.started("fix src/x.rs"), 1);
    boss.agent.shutdown().await;
}

/// Issue #2577: with `wait: overlapping` in the plan conventions of folder data (acme/data),
/// plan B, which changes src/x.rs, runs. The plan check of an urgent plan that changes it too
/// says the conventions add the wait when the plan starts, without a `wait:` line, and offers
/// **Run without waiting** beside **Run after it**. Urgent alone still waits: plan U's card
/// shows its priority and its wait for plan B, with the files that make it. Plan W, with
/// `wait: off`, starts at once while plan B runs, and the check of its text says it waits for
/// nothing.
#[tokio::test]
async fn a_plan_with_wait_off_starts_beside_overlapping_work_the_conventions_would_wait_for() {
    use proofkin::github::{Repo, RepoStore};

    let rig = PauseRig::new(&["edit src/x.rs"]).await;
    let clone = rig.home.path().join("clone");
    std::fs::create_dir_all(clone.join(".proofkin")).unwrap();
    std::fs::write(
        clone.join(".proofkin").join("plan-conventions.md"),
        "---\nwait: overlapping\n---\n",
    )
    .unwrap();
    let profile = Profile::open_in(rig.home.path(), "boss").unwrap();
    RepoStore {
        repos: vec![Repo {
            name: "data".into(),
            slug: "acme/data".into(),
            host: "github.com".into(),
            path: clone,
            branch: "main".into(),
        }],
    }
    .save(&profile.repos_path())
    .unwrap();
    let boss = rig.boss().await;
    let b = boss.plan("edit @worker:data edit src/x.rs").await;
    rig.until_started("edit src/x.rs", 1).await;

    let urgent = "priority: urgent\nlater @worker:data update src/x.rs";
    let problems = boss.check(urgent).await;
    let overlaps = problems_coded(&problems, "plan_overlap");
    assert_eq!(overlaps.len(), 1, "{problems:#?}");
    let message = overlaps[0]["message"].as_str().unwrap();
    assert!(
        message.contains(
            "(wait: overlapping): they add this wait when the plan starts, even without a wait: \
             line, so deleting its wait: lines doesn't stop it. Run without waiting (wait: off)"
        ),
        "{message}"
    );
    let labels: Vec<&str> = overlaps[0]["fixes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["label"].as_str().unwrap())
        .collect();
    assert_eq!(labels, ["Run after it", "Run without waiting"]);

    boss.plan(urgent).await;
    let steps = boss
        .until("urgent plan U, at its start, waits for plan B", |steps| {
            paused_of(steps, "later").is_some_and(|p| p["waits"][0]["wait"] == format!("plan {b}"))
        })
        .await;
    let later = step_of(&steps, "later");
    assert_eq!(later["plan_run"]["priority"], "urgent", "{later:#?}");
    assert_eq!(later["paused"]["waits"][0]["files"], json!(["src/x.rs"]));

    let off = "priority: urgent\nwait: off\nfix @worker:data fix src/x.rs";
    boss.plan(off).await;
    rig.until_started("fix src/x.rs", 1).await;
    let steps = boss
        .until("plan W is done", |steps| status_of(steps, "fix") == "done")
        .await;
    assert!(step_of(&steps, "fix")["paused"].is_null(), "{steps:#?}");
    assert_eq!(rig.started("edit src/x.rs"), 1);
    assert_eq!(
        rig.started("update src/x.rs"),
        0,
        "plan U started beside plan B"
    );

    let problems = boss.check(off).await;
    let said = problems_coded(&problems, "plan_overlap");
    let of_b = said
        .iter()
        .find(|p| {
            p["message"]
                .as_str()
                .unwrap()
                .contains(&format!("plan {b} ("))
        })
        .unwrap_or_else(|| panic!("{problems:#?}"));
    assert!(
        of_b["message"]
            .as_str()
            .unwrap()
            .ends_with("but this plan waits for nothing (wait: off): both run, and their pull requests may conflict"),
        "{of_b:#?}"
    );
    assert_eq!(of_b["fixes"][0]["label"], "Run after it", "{of_b:#?}");
    assert_eq!(of_b["fixes"].as_array().unwrap().len(), 1, "{of_b:#?}");
    boss.agent.shutdown().await;
}

/// Issue #2346: with `wait: overlapping` in the plan conventions of folder data (acme/data),
/// plan A, whose step says it changes src/x.rs and src/y.rs, waits at its start for plans B1
/// and B2, whose steps say they change one each. Its card shows each wait with what made it:
/// the step of each plan whose text says so, with that sentence. **Not a real overlap** on its
/// wait for plan B2 clears that wait alone: the wait for plan B1 still holds plan A, whose step
/// doesn't start, and its plan view says why it no longer waits for plan B2. Plan E's own
/// `wait: plan B1` line names no files: it isn't an overlap, and clearing it is refused. Plan D,
/// held only by a wait for plan B2, reaches its start once that wait is cleared: its step is
/// sent. Once plan B1 is done, the check at plan A's start doesn't make it wait for plan B2
/// again: it starts beside it.
#[tokio::test]
async fn not_a_real_overlap_clears_only_that_wait_and_the_others_still_hold_the_plan() {
    use proofkin::github::{Repo, RepoStore};

    let rig = PauseRig::new(&["edit src/x.rs", "write src/y.rs"]).await;
    let clone = rig.home.path().join("clone");
    std::fs::create_dir_all(clone.join(".proofkin")).unwrap();
    std::fs::write(
        clone.join(".proofkin").join("plan-conventions.md"),
        "---\nwait: overlapping\n---\n",
    )
    .unwrap();
    let profile = Profile::open_in(rig.home.path(), "boss").unwrap();
    RepoStore {
        repos: vec![Repo {
            name: "data".into(),
            slug: "acme/data".into(),
            host: "github.com".into(),
            path: clone,
            branch: "main".into(),
        }],
    }
    .save(&profile.repos_path())
    .unwrap();
    let boss = rig.boss().await;
    let b1 = boss.plan("edit @worker:data edit src/x.rs").await;
    rig.until_started("edit src/x.rs", 1).await;
    let b2 = boss.plan("write @worker:data write src/y.rs").await;
    rig.until_started("write src/y.rs", 1).await;

    // Each wait shows the steps and the sentences that made it.
    let fix = "fix src/x.rs and src/y.rs";
    let a = boss.plan(&format!("fix @worker:data {fix}")).await;
    let steps = boss
        .until("plan A, at its start, waits for plans B1 and B2", |steps| {
            paused_of(steps, "fix")
                .is_some_and(|p| p["waits"].as_array().is_some_and(|w| w.len() == 2))
        })
        .await;
    let waits = &paused_of(&steps, "fix").unwrap()["waits"];
    assert_eq!(waits[0]["wait"], format!("plan {b1}"), "{waits:#}");
    assert_eq!(
        waits[0]["guesses"],
        json!([
            { "step": "fix", "sentence": fix, "files": ["src/x.rs"] },
            { "plan": b1, "step": "edit", "sentence": "edit src/x.rs", "files": ["src/x.rs"] },
        ])
    );
    assert_eq!(waits[1]["wait"], format!("plan {b2}"), "{waits:#}");
    assert_eq!(
        waits[1]["guesses"],
        json!([
            { "step": "fix", "sentence": fix, "files": ["src/y.rs"] },
            { "plan": b2, "step": "write", "sentence": "write src/y.rs", "files": ["src/y.rs"] },
        ])
    );

    // Not a real overlap clears the wait for plan B2 alone.
    let clear = format!("/api/plans/{a}/waits/not-overlap");
    let cleared = boss
        .send("POST", &clear, json!({ "wait": format!("plan {b2}") }))
        .await;
    assert_eq!(cleared.status, 200, "{}", cleared.body);
    assert_eq!(
        cleared.json()["message"],
        format!(
            "Plan {a} no longer waits for plan {b2}: not a real overlap. It still waits for plan \
             {b1}."
        )
    );
    boss.until("only the wait for plan B1 holds plan A", |steps| {
        let dropped = step_of(steps, "fix")["plan_run"]["waits"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|line| {
                line["wait"] == format!("plan {b2}")
                    && line["state"] == "dropped"
                    && line["text"] == format!("No longer waits for plan {b2}: not a real overlap")
            });
        dropped
            && paused_of(steps, "fix").is_some_and(|p| {
                p["waits"].as_array().is_some_and(|w| w.len() == 1)
                    && p["waits"][0]["wait"] == format!("plan {b1}")
            })
    })
    .await;
    // Plan E's own `wait:` line names no files: it isn't an overlap, so it can't be cleared.
    let e = boss
        .plan(&format!("wait: plan {b1}\nlater @worker later"))
        .await;
    boss.until("plan E waits for plan B1", |steps| {
        paused_of(steps, "later").is_some_and(|p| p["waits"][0]["wait"] == format!("plan {b1}"))
    })
    .await;
    for (path, wait, status, error) in [
        (&clear, format!("plan {b2}"), 409, "doesn't wait for"),
        (&clear, "soon".to_owned(), 400, "wait:"),
        (
            &format!("/api/plans/{e}/waits/not-overlap"),
            format!("plan {b1}"),
            409,
            "isn't an overlap: it names no files",
        ),
        (
            &"/api/plans/999999/waits/not-overlap".to_owned(),
            format!("plan {b1}"),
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
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(rig.started(fix), 0, "plan A started beside plan B1");
    assert_eq!(rig.started("later"), 0, "plan E started beside plan B1");

    // A plan whose only wait is cleared reaches its start: its step is sent, and waits there
    // for one of the worker's slots, which plans B1 and B2 take.
    let d = boss.plan("tidy @worker:data tidy src/y.rs").await;
    boss.until("plan D, at its start, waits for plan B2", |steps| {
        paused_of(steps, "tidy").is_some_and(|p| p["waits"][0]["wait"] == format!("plan {b2}"))
    })
    .await;
    let cleared = boss
        .send(
            "POST",
            &format!("/api/plans/{d}/waits/not-overlap"),
            json!({ "wait": format!("plan {b2}") }),
        )
        .await;
    assert_eq!(cleared.status, 200, "{}", cleared.body);
    assert_eq!(
        cleared.json()["message"],
        format!(
            "Plan {d} no longer waits for plan {b2}: not a real overlap. It waits for nothing \
             else."
        )
    );
    boss.until("plan D reached its start", |steps| {
        status_of(steps, "tidy") != "waiting"
            && paused_of(steps, "tidy").is_some_and(|p| p["waits"].is_null())
    })
    .await;
    // Clearing the last overlap must not leave a second, unexplained start in the feed.
    let feed = boss.call("GET", "/api/state").await.json()["feed"].clone();
    let prefix = format!("Plan {d} ");
    let lines: Vec<_> = feed
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["text"].as_str()?.strip_prefix(&prefix))
        .filter(|line| line.starts_with("no longer waits") || line.starts_with("starts"))
        .collect();
    assert_eq!(
        lines,
        [format!(
            "no longer waits for plan {b2} (by a token, API): not a real overlap"
        )]
    );

    // Once plan B1 is done, plan A doesn't wait for plan B2 again.
    rig.open("edit src/x.rs", 1);
    boss.until("plan A started beside plan B2", |steps| {
        status_of(steps, "fix") == "done"
    })
    .await;
    assert_eq!(rig.started(fix), 1);
    let ended = rig.worked.ended.lock().unwrap().clone();
    assert!(
        !ended
            .iter()
            .any(|p| p.lines().last() == Some("write src/y.rs")),
        "plan B2's step ended: {ended:?}"
    );
    rig.open("write src/y.rs", 1);
    boss.until("plan B2 is done, and plan E after plan B1", |steps| {
        status_of(steps, "write") == "done" && status_of(steps, "later") == "done"
    })
    .await;
    boss.agent.shutdown().await;
}

/// Issue #5226: Run after it on a plan whose only step runs says no step is left to start, and
/// changes nothing; a plan with a step left takes it. Once the plan it overlaps with ends, the
/// overlap leaves the card of the plan that still runs.
#[tokio::test]
async fn run_after_it_needs_a_step_left_to_start_and_an_ended_plans_overlap_goes() {
    let rig = PauseRig::new(&["edit src/x.rs", "fix src/x.rs"]).await;
    let boss = rig.boss().await;
    let first = boss.plan("edit @worker edit src/x.rs").await;
    rig.until_started("edit src/x.rs", 1).await;
    let running = boss.plan("fix @worker fix src/x.rs").await;
    rig.until_started("fix src/x.rs", 1).await;
    let steps = boss
        .until("the running plan's card offers what it can do", |steps| {
            paused_of(steps, "fix").is_some_and(|p| p["overlaps"][0]["plan"] == first)
                && step_of(steps, "fix")["plan_run"]["actions"] == json!(["cancel"])
        })
        .await;
    let before = paused_of(&steps, "fix").unwrap().clone();
    let wait = json!({ "wait": format!("plan {first}") });
    let refused = boss
        .send("POST", &format!("/api/plans/{running}/waits"), wait.clone())
        .await;
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert_eq!(
        refused.json()["error"],
        format!("plan {running} has no step left to start, so it can't wait for anything")
    );
    let steps = boss.until("its card is read again", |_| true).await;
    assert_eq!(paused_of(&steps, "fix"), Some(&before));
    let audit = boss.call("GET", "/api/audit?kind=plan_wait").await.json();
    assert_eq!(audit["entries"], json!([]), "{audit}");

    // The worker's two slots are taken, so this one's step hasn't started.
    let later = boss.plan("tidy @worker tidy").await;
    let added = boss
        .send("POST", &format!("/api/plans/{later}/waits"), wait)
        .await;
    assert_eq!(added.status, 200, "{}", added.body);

    rig.open("edit src/x.rs", 1);
    let steps = boss
        .until("the ended plan's overlap is gone", |steps| {
            status_of(steps, "edit") == "done"
                && paused_of(steps, "fix").is_none_or(|p| p["overlaps"].is_null())
        })
        .await;
    assert_eq!(status_of(&steps, "fix"), "running");
    boss.agent.shutdown().await;
}
