// The tests of tasks: sending, cancelling and clearing them, squads' tasks, and the Tasks pane and
// form.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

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
    assert!(
        state.to_string().len() < 32_000,
        "the result is read on open"
    );
    let detail = task_detail(port, &token, &tasks[0]["id"]).await;
    let output = detail["output"].as_str().unwrap();
    assert!(output.starts_with("echo: éé"));
    assert!(output.ends_with("characters are kept after a restart)"));
    assert_eq!(
        output.chars().filter(|c| *c == 'é').count(),
        32_000 - "echo: ".len()
    );
    assert_eq!(tasks[1]["status"], "cancelled");
    assert_eq!(
        task_detail(port, &token, &tasks[1]["id"]).await["output"],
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

/// #4476: with a sign-in warning on every peer that serves the provider, "auto" sends no task
/// and says where to sign in. A task sent to the peer by name still goes there, and once one
/// succeeds "auto" picks the peer again.
#[tokio::test]
async fn auto_sends_no_task_while_every_peer_has_a_sign_in_warning() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let expired = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let (w1, _e1) = auto_resume_worker(
        &profile,
        "w1",
        SecretKey::generate(),
        ExpiredSignIn(expired.clone()),
    )
    .await;
    let (page, server) = signoff_page(profile, None).await;
    connect_resume_worker(&page, "w1", &w1).await;
    let send = async |target: &str| {
        let body = json!({
            "provider": "copilot", "prompt": "hello", "target": target, "share": "app",
        });
        page.call("POST", "/api/tasks", Some(body)).await
    };
    let by_name = w1.id().to_string();
    for (target, ends) in [
        ("auto", "failed"),
        (by_name.as_str(), "failed"),
        (by_name.as_str(), "done"),
        ("auto", "done"),
    ] {
        if ends == "done" {
            expired.store(false, std::sync::atomic::Ordering::SeqCst);
        }
        let sent = send(target).await;
        assert_eq!(sent.status, 200, "{}", sent.body);
        wait_status(&page, sent.json()["id"].as_u64().unwrap(), ends).await;
        if ends == "failed" {
            let refused = send("auto").await;
            assert_eq!(refused.status, 400, "{}", refused.body);
            for says in [
                "Copilot sign-in failed on w1 at ",
                "proofkin auth login copilot",
            ] {
                assert!(refused.body.contains(says), "{}", refused.body);
            }
        }
    }
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

/// What `page` answers when asked to run `prompt` with `provider` on `target`.
async fn start_task(page: &ChatPage, provider: &str, target: &str, prompt: &str) -> Response {
    let task = json!({ "provider": provider, "target": target, "prompt": prompt });
    page.call("POST", "/api/tasks", Some(task)).await
}

/// The first task on `page`, once it no longer runs.
async fn settled_task(page: &ChatPage) -> Value {
    tokio::time::timeout(wait(), async {
        loop {
            let state = page.call("GET", "/api/state", None).await.json();
            let task = state["tasks"][0].clone();
            if task["status"] != "running" {
                return task;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the task finishes")
}

/// A task on its own can go to a squad (`#name`): its least busy member that can run
/// it, as a plan step would; it moves on to another member when that one refuses it,
/// and its card names the squad and the member that ran it.
#[tokio::test]
async fn ui_gives_tasks_to_a_squad_member_and_moves_them_when_one_refuses() {
    let home = tempfile::tempdir().unwrap();
    // m1 refuses every task of the boss's, which the boss can't foresee: it caps what the boss
    // may use of its accounts at no task a day. m2 takes them.
    let none = Caps {
        tasks_per_day: Some(0),
        ..Caps::default()
    };
    let (page, members) = squad_page(home.path(), 100, Some(none)).await;

    let started = start_task(&page, "copilot", "#devs", "count the files").await;
    assert_eq!(started.status, 200, "{}", started.body);
    let started = started.json();
    assert_eq!(
        (&started["target"], &started["squad"]),
        (&Value::from("m1"), &Value::from("devs")),
        "both are idle: the tie goes by name"
    );
    let task = settled_task(&page).await;
    assert_eq!(task["status"], "done", "{task}");
    assert_eq!(task["target"], "m2", "m1 refused it, so it moved: {task}");
    assert_eq!(task["squad"], "devs");
    assert_eq!(task["peer"], "m2");
    assert_eq!(task["folder"], "data");
    let task = task_detail(page.port, &page.token, &task["id"]).await;
    assert!(
        task["output"]
            .as_str()
            .unwrap()
            .contains("echo: count the files"),
        "{task}"
    );

    // A squad that doesn't exist, or that nobody in it can run the task for, is refused.
    let unknown = start_task(&page, "copilot", "#ops", "x").await;
    assert_eq!(unknown.status, 400);
    assert!(
        unknown.body.contains("no squad named ops"),
        "{}",
        unknown.body
    );
    let claude = start_task(&page, "claude", "#devs", "x").await;
    assert_eq!(claude.status, 400);
    assert!(
        claude
            .body
            .contains("no online member of squad #devs can run it"),
        "{}",
        claude.body
    );
    page.agent.shutdown().await;
    for (member, _) in members {
        member.shutdown().await;
    }
}

/// Issue #2205: a task on its own for a squad never goes to a member at its hourly limit for
/// this agent (m1 lets it delegate no task an hour), which would refuse it: it goes straight to
/// a member with room, and its card names the member it skipped.
#[tokio::test]
async fn ui_gives_squad_tasks_to_a_member_with_room_skipping_one_at_its_hourly_limit() {
    let home = tempfile::tempdir().unwrap();
    let (page, members) = squad_page(home.path(), 0, None).await;
    wait_until("the boss learns m1's hourly limit", || {
        page.agent
            .peers()
            .iter()
            .any(|p| p.name == "m1" && p.load.and_then(|load| load.quota_hold()).is_some())
    })
    .await;

    let started = start_task(&page, "copilot", "#devs", "count the files").await;
    assert_eq!(started.status, 200, "{}", started.body);
    let started = started.json();
    assert_eq!(
        (&started["target"], &started["squad"]),
        (&Value::from("m2"), &Value::from("devs")),
        "{started}"
    );
    assert_eq!(
        started["progress"]["text"], "on m2: m1 skipped: it reached its hourly limit (0 tasks)",
        "{started}"
    );
    let task = settled_task(&page).await;
    assert_eq!(task["status"], "done", "{task}");
    assert_eq!(task["target"], "m2", "it never went to m1: {task}");
    page.agent.shutdown().await;
    for (member, _) in members {
        member.shutdown().await;
    }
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
/// all finished. Clearing runs at once (no question), sends only their IDs and keeps the rest,
/// focus and the screen reader's status, with the button busy (aria-disabled, never disabled)
/// meanwhile; it offers an inline Undo that brings them back, showing a refusal by it; a refusal
/// to clear shows inline and keeps the picks; Clear finished clears the done and cancelled ones,
/// is aria-disabled saying why while none can go and says in its Undo that those that failed,
/// timed out or lost contact stay until they are picked, keeping them alike as the agent's
/// clear_keeps says (#3118); the head counts the Failed ones only and
/// offers Select failed, which picks only them; a failed plan a going resume takes up has no checkbox, and once something is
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

/// The Tasks pane's one find bar (ui/pane-find.js, #2497): words and numbers (words match a
/// card's peers, repositories and models too), and the qualifiers is: (with needs-me and held),
/// peer:, repo:, plan:, pr:, issue:, model:, priority: and since: (one kind's values match any,
/// different kinds all; a wrong value is an inline error, aria-invalid), matched against what
/// each section's cards carry, each qualifier a chip whose × removes it. It hides the cards that
/// don't match, marks the words found, folds a section without a match to its heading, says
/// per section how many match with a link that moves focus to the section, and says the total
/// in a debounced polite status. The query is kept per profile in the browser's storage and in
/// the address (#tasks?q=…), keeping the toolbar's parameters; a link wins over storage; live
/// redraws keep it; Escape clears it, and / focuses it except from a text field
/// (tests/pane_find.test.cjs, run in node).
#[test]
fn the_tasks_pane_has_one_find_bar_with_qualifiers_kept_in_storage_and_the_address() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/pane_find.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the pane find tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The toolbars of the Tasks pane's sections that filter and sort what the page has
/// (ui/pane-sections.js, #2500): the Inbox filters by source, state (Ignored listed with the
/// rest), kind and triage grade and sorts by triage, newest or oldest; Waiting for your approval,
/// Waiting to start and From an idea sort oldest or newest; Health filters its monitors by
/// state, SLO and folder, Knowledge its topics by kind, sharing and TSG status, Skills by source,
/// sharing and plugin, and Schedules by state and last run, each with its own sorts; a section
/// with only a few items shows only the find bar; each section keeps its filters in the address;
/// and the find bar's words and qualifiers match each section's cards, Skills folding apart from
/// Knowledge and opening from its link (tests/pane_sections.test.cjs, run in node).
#[test]
fn tasks_pane_sections_filter_sort_and_show_find_matches() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/pane_sections.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the pane sections tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Tasks grouped by status (ui/task-groups.js, #2498, #4602): each status goes to its group
/// (Needs you, Running, Waiting, Not started, Done, Failed, Cancelled, then Ended before today,
/// collapsed by default, its count by outcome), a plan family stays one card in its newest
/// run's group, and a live update moves a card between groups.
/// The toolbar filters by status, kind (plans, single tasks, chat questions, or started by a
/// lead, the Inbox or a schedule), the peers and squads work runs on, repository, priority, a
/// pull request and a held merge, and sorts within each group; each group's count says what
/// its filters and the find hide, and its collapsed state is kept in the browser. Select failed
/// and Clear finished act on the cards shown and say how many are hidden. A link to a card
/// expands the group that holds it, and keeps it so; one the filters or the find hide gets a
/// note with Clear instead (tests/task_groups.test.cjs, run in node).
#[test]
fn tasks_are_grouped_by_status_with_filters_sorts_and_the_find_on_top() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/task_groups.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the task groups tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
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

/// Text from outside (a request, a peer's output) is drawn inert (#2624): an <img onerror>, a
/// script and HTML comments stay text, a remote Markdown image is never loaded and shows as
/// "image blocked: <host>", zero-width and bidi characters show as markers with their count,
/// and a link, an issue's or pull request's #N too, shows its destination host. The cases
/// (tests/markdown_inert.test.cjs) run in node, which loads ui/markdown.js as the page does.
#[test]
fn untrusted_markdown_blocks_remote_images_shows_link_hosts_and_reveals_hidden_characters() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/markdown_inert.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Markdown tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert_eq!(stdout.matches("ok: ").count(), 4, "{stdout}");
}

/// The Run task form and the plan builder offer what a worker lets peers pick: the
/// models it allows, else all its account offers (by name only when it lists none), what
/// several allow together, and the reasoning levels it allows that the model supports,
/// with its defaults as the model takes them, the first choice naming where the default
/// comes from (#2332). The squad dialog and card say what a peer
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

/// A worker whose Copilot sign-in expired (#4476), while it holds true.
struct ExpiredSignIn(Arc<std::sync::atomic::AtomicBool>);

#[async_trait]
impl Executor for ExpiredSignIn {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, _task: &LlmTask, _ctx: &TaskContext) -> anyhow::Result<Ran> {
        anyhow::ensure!(
            !self.0.load(std::sync::atomic::Ordering::SeqCst),
            "Copilot task failed: Authorization error. Your credentials may be expired or \
             invalid. (Request ID: C0DE:1F2A:77AB)"
        );
        Ok(Ran::new("signed in again", None))
    }
}

/// #4476: a task sent to a squad whose member's Copilot sign-in failed goes on to another
/// member. `/api/state` gives the peer's warning, with the command to sign in there, and the
/// feed says it once, neither with the provider's error; both "auto" and the squad pass the peer
/// over after that. A task sent to it by name still goes there, and its success ends the
/// warning.
#[tokio::test]
async fn a_failed_provider_sign_in_warns_in_the_state_and_the_feed_until_a_task_succeeds() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let expired = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let (w1, _e1) = auto_resume_worker(
        &profile,
        "w1",
        SecretKey::generate(),
        ExpiredSignIn(expired.clone()),
    )
    .await;
    let (w2, _e2) = auto_resume_worker(&profile, "w2", SecretKey::generate(), Echo).await;
    let (page, server) = signoff_page(profile, None).await;
    connect_resume_worker(&page, "w1", &w1).await;
    connect_resume_worker(&page, "w2", &w2).await;

    let send = async |target: &str, ends: &str| {
        let body = json!({
            "provider": "copilot", "prompt": "hello", "target": target, "share": "app",
        });
        let sent = page.call("POST", "/api/tasks", Some(body)).await;
        assert_eq!(sent.status, 200, "{}", sent.body);
        let id = sent.json()["id"].clone();
        wait_status(&page, id.as_u64().unwrap(), ends).await;
        let task = task_detail(page.port, &page.token, &id).await;
        task["target"].as_str().unwrap().to_owned()
    };
    let warnings = async |name: &str| {
        let state = page.call("GET", "/api/state", None).await.json();
        let peers = state["peers"].as_array().unwrap();
        let peer = peers.iter().find(|peer| peer["name"] == name).unwrap();
        peer["sign_in_warnings"].clone()
    };
    let said = async || {
        let mut feed = resume_feed(&page).await;
        feed.retain(|line| line.contains("sign-in failed"));
        feed
    };

    assert_eq!(send("#any", "done").await, "w2", "it moved on");
    let warned = warnings("w1").await;
    let text = warned[0]["text"].as_str().unwrap().to_owned();
    let command =
        "proofkin auth login copilot --gh-user <login> --host <host> --profile <its profile>";
    assert_eq!(warned.as_array().unwrap().len(), 1);
    assert_eq!(warned[0]["provider"], "copilot");
    assert_eq!(warned[0]["command"], command);
    assert_eq!(warned[0]["falls_back"], false);
    assert!(warned[0]["since_ms"].as_u64().unwrap() > 1_600_000_000_000);
    assert!(
        text.starts_with("Copilot sign-in failed on w1 at ")
            && text.ends_with(&format!(": sign in again there (`{command}`)")),
        "{text}"
    );
    assert_eq!(warnings("w2").await, json!([]));
    assert_eq!(said().await, [text.as_str()]);

    assert_eq!(send("auto", "done").await, "w2");
    let by_name = w1.id().to_string();
    assert_eq!(send(&by_name, "failed").await, "w1");
    assert_eq!(said().await.len(), 1, "the feed says it once");

    expired.store(false, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(send(&by_name, "done").await, "w1");
    assert_eq!(warnings("w1").await, json!([]));
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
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

// Noon UTC, 31 January 2025, as in tests/task_groups.test.cjs (#3612).
const PAGE_NOW: u64 = 1_738_324_800_000;

#[tokio::test]
async fn the_whole_page_agents_task_times_follow_the_fixture_clock() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, token) = ui_of_at(home.path(), "boss", Some(PAGE_NOW)).await;
    let host = format!("127.0.0.1:{port}");
    let task = r#"{"provider":"copilot","prompt":"hello","target":"local"}"#;
    let created = request(port, "POST", "/api/tasks", &host, Some(&token), Some(task)).await;
    assert_eq!(created.status, 200, "{}", created.body);
    wait_kept(&home.path().join("boss").join("tasks.json"), "1:done").await;
    let state = request(port, "GET", "/api/state", &host, Some(&token), None).await;
    let task = &state.json()["tasks"][0];
    let start = task["started_ms"].as_u64().unwrap();
    let end = task["finished_ms"].as_u64().unwrap();
    assert_eq!(created.json()["started_ms"], start);
    assert_eq!((start, end), (PAGE_NOW, PAGE_NOW));
    agent.shutdown().await;
}
