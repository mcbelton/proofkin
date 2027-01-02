// The tests of settings: the Settings page and its cards, the page's layout, projects, models,
// checks, keeping awake and digital workers.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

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

/// #2622: a folder can have its own Where CI's checks run (`PUT /api/plans/checks` with a
/// `folder`), which its steps take over the profile's; each folder says whether it is set for
/// it or inherited, and Reset (`POST /api/plans/checks/reset`) removes a folder's own, or gives
/// the profile's its default.
#[tokio::test]
async fn a_folder_can_have_its_own_checks_setting_and_reset_makes_it_inherit_again() {
    use proofkin::profile::PlanChecks;

    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    let (page, server) = signoff_page(profile.clone(), None).await;
    let (path, reset) = ("/api/plans/checks", "/api/plans/checks/reset");
    let folder = |shown: &Value, name: &str| -> Value {
        let folders = shown["folders"].as_array().unwrap();
        let found = folders.iter().find(|f| f["folder"] == name);
        found.cloned().unwrap_or(Value::Null)
    };
    let fresh = page.call("GET", path, None).await.json();
    assert_eq!(fresh["origin"]["shown"], "Default: local", "{fresh}");

    let ci = page.call("PUT", path, Some(json!({ "mode": "ci" }))).await;
    assert_eq!(ci.status, 200, "{}", ci.body);
    let own = json!({ "mode": "local", "folder": "app" });
    let set = page.call("PUT", path, Some(own)).await;
    assert_eq!(set.status, 200, "{}", set.body);
    let shown = set.json();
    assert_eq!(shown["mode"], "ci", "the profile's stays");
    let app = folder(&shown, "app");
    assert_eq!(app["mode"], "local", "{shown}");
    assert_eq!(
        (&app["origin"]["source"], &app["origin"]["shown"]),
        (&json!("set"), &json!("Set for this folder"))
    );
    assert_eq!(
        (&app["origin"]["fallback"], &app["origin"]["modified"]),
        (&json!("ci"), &json!(true))
    );
    let config = profile.reload().unwrap().config;
    assert_eq!(config.plan_checks_in(Some("app")), PlanChecks::Local);
    assert_eq!(config.plan_checks_in(Some("other")), PlanChecks::Ci);
    let bad = json!({ "mode": "ci", "folder": "../x" });
    let refused = page.call("PUT", path, Some(bad)).await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(refused.json()["error"].is_string());

    let back = page
        .call("POST", reset, Some(json!({ "folder": "app" })))
        .await;
    assert_eq!(back.status, 200, "{}", back.body);
    assert_eq!(
        folder(&back.json(), "app"),
        Value::Null,
        "no longer its own"
    );
    assert!(
        profile
            .reload()
            .unwrap()
            .config
            .plan_checks_folders
            .is_empty()
    );
    let back = page.call("POST", reset, Some(json!({}))).await;
    assert_eq!(back.status, 200, "{}", back.body);
    assert_eq!(back.json()["mode"], "local");
    assert_eq!(back.json()["origin"]["source"], "default");
    assert_eq!(
        profile.reload().unwrap().config.plan_checks,
        PlanChecks::Local
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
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
    assert_eq!(state["projects"][0]["first"], "acme/web");
    assert_eq!(
        state["projects"][0]["repos"][0]["folders"],
        json!([]),
        "no connected peer's folder is linked to it yet"
    );
    assert!(home.path().join("boss/projects.json").is_file());

    // What the command line set for its merges and sign-offs outlasts each save below.
    use proofkin::owner_keeps::{DelegateKept, KeepsChange, MergeKept};
    use proofkin::project::ProjectStore;
    let path = home.path().join("boss/projects.json");
    let kept = ProjectStore::update(&path, |store| {
        let shop = store.find("shop")?.clone();
        let change = KeepsChange {
            merge: Some(MergeKept::Owner),
            delegate: Some(DelegateKept::Off),
        };
        Ok(store.replace(shop, change).keeps)
    })
    .unwrap();
    assert!(kept.merge_owner && kept.delegate_off);

    // Changed without a tracker, it stays tracked as its first repository, though its URL is
    // written in another form and another repository lands before it.
    let azure = "https://dev.azure.com/acme/shop/_git/api";
    let changed = json!({
        "name": "shop",
        "repos": ["acme/web", "git@ssh.dev.azure.com:v3/acme/shop/api"],
        "first": azure,
    });
    let changed = boss.call("POST", "/api/projects", Some(changed)).await;
    assert_eq!(changed.status, 200, "{}", changed.body);
    let state = boss.call("GET", "/api/state", None).await.json();
    assert_eq!(repos(&state), ["acme/web", azure]);
    assert_eq!(state["projects"][0]["first"], azure);
    assert_eq!(state["projects"][0]["tracker"], "ado:acme/shop");

    let changed = json!({
        "name": "shop",
        "repos": ["acme/api", "acme/web"],
        "tracker": "acme/tasks",
    });
    let changed = boss.call("POST", "/api/projects", Some(changed)).await;
    assert_eq!(changed.status, 200, "{}", changed.body);
    let state = boss.call("GET", "/api/state", None).await.json();
    assert_eq!(state["projects"].as_array().unwrap().len(), 1, "replaced");
    let saved = ProjectStore::load(&path).unwrap();
    assert_eq!(saved.find("shop").unwrap().keeps, kept);
    assert_eq!(repos(&state), ["acme/api", "acme/web"]);
    assert_eq!(state["projects"][0]["tracker"], "acme/tasks");
    assert_eq!(state["projects"][0]["first"], Value::Null);

    for (body, error) in [
        (
            json!({ "name": "none", "repos": [] }),
            "a project links repositories: give at least one",
        ),
        (
            json!({ "name": "shop", "repos": ["acme/web", "web"] }),
            "\"web\" isn't a repository: write owner/repo, host/owner/repo or an Azure Repos \
             URL (https://dev.azure.com/<organization>/<project>/_git/<repository>)",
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

/// Issue #4183: Settings makes a project of one repository, and the page's state gives the host
/// of each repository that names one, Azure Repos too, and none for a bare one no folder is
/// linked to. A refusal says which field it is about: an Azure Repos URL as the tracker is
/// refused with the `ado:` form to write, which is taken.
#[tokio::test]
async fn settings_makes_projects_with_hosts_and_says_which_field_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let [boss] = chat_pages(home.path(), ["boss"], None).await;
    let azure = "https://dev.azure.com/acme/shop/_git/api";
    let solo = json!({ "name": "solo", "repos": ["acme/web"] });
    let hosted = json!({
        "name": "hosted",
        "repos": ["acme.ghe.com/acme/web", azure, "acme/infra"],
        "tracker": "ado:acme/shop",
    });
    for body in [solo, hosted] {
        let made = boss.call("POST", "/api/projects", Some(body)).await;
        assert_eq!(made.status, 200, "{}", made.body);
    }
    let state = boss.call("GET", "/api/state", None).await.json();
    let project = |name: &str| -> Value {
        let projects = state["projects"].as_array().unwrap();
        projects.iter().find(|p| p["name"] == name).unwrap().clone()
    };
    let bare = |slug: &str| json!({ "repo": slug, "slug": slug, "host": null, "folders": [] });
    assert_eq!(project("solo")["repos"], json!([bare("acme/web")]));
    assert_eq!(project("solo")["names_tracker"], false);
    assert_eq!(project("hosted")["tracker"], "ado:acme/shop");
    assert_eq!(project("hosted")["names_tracker"], true);
    let web = json!({
        "repo": "acme.ghe.com/acme/web", "slug": "acme/web", "host": "acme.ghe.com", "folders": [],
    });
    let api = json!({
        "repo": azure, "slug": "acme/shop/api", "host": "dev.azure.com", "folders": [],
    });
    assert_eq!(
        project("hosted")["repos"],
        json!([web, api, bare("acme/infra")])
    );

    for (body, field, says) in [
        (
            json!({ "name": "my shop", "repos": [], "tracker": azure }),
            "name",
            "project names use letters",
        ),
        (
            json!({ "name": "shop", "repos": ["acme/web", "web"], "tracker": azure }),
            "repos",
            "\"web\" isn't a repository",
        ),
        (
            json!({ "name": "shop", "repos": ["acme/web"], "order": ["acme/db"] }),
            "repos",
            "the order names acme/db",
        ),
        (
            json!({ "name": "shop", "repos": [azure], "tracker": azure }),
            "tracker",
            "write ado:<organization>/<project> for its project's Azure Boards: ado:acme/shop",
        ),
    ] {
        let refused = boss.call("POST", "/api/projects", Some(body.clone())).await;
        assert_eq!(refused.status, 400, "{body}: {}", refused.body);
        let refused = refused.json();
        assert_eq!(refused["field"], field, "{body}: {refused}");
        assert!(
            refused["error"].as_str().unwrap().contains(says),
            "{refused}"
        );
    }
}

/// Issue #4620: the project form's route saves who keeps the project's merges and sign-offs,
/// and gives it back in its answer and in the page's state. Unset, both follow the boss's
/// setting; what a save leaves out stays as it is, and `default` goes back. A setting it doesn't
/// know is refused, and saves nothing.
#[tokio::test]
async fn the_project_forms_route_saves_and_returns_what_stays_with_the_owner() {
    use proofkin::project::ProjectStore;

    let home = tempfile::tempdir().unwrap();
    let [boss] = chat_pages(home.path(), ["boss"], None).await;
    let path = home.path().join("boss/projects.json");
    let body = |keeps: Option<Value>| {
        let mut body = json!({ "name": "shop", "repos": ["acme/web"] });
        if let Some(keeps) = keeps {
            body["keeps"] = keeps;
        }
        body
    };
    let shown = |merge: &str, delegate: &str| json!({ "merge": merge, "delegate": delegate });
    for (keeps, merge, delegate) in [
        (None, "default", "default"),
        (Some(json!({ "merge": "owner" })), "owner", "default"),
        (Some(json!({ "delegate": "off" })), "owner", "off"),
        (None, "owner", "off"),
        (Some(json!({})), "owner", "off"),
        (Some(json!({ "merge": "default" })), "default", "off"),
        (Some(shown("owner", "default")), "owner", "default"),
    ] {
        let sent = body(keeps);
        let saved = boss.call("POST", "/api/projects", Some(sent.clone())).await;
        assert_eq!(saved.status, 200, "{sent}: {}", saved.body);
        assert_eq!(saved.json()["keeps"], shown(merge, delegate), "{sent}");
        let state = boss.call("GET", "/api/state", None).await.json();
        let listed = &state["projects"][0]["keeps"];
        assert_eq!(*listed, shown(merge, delegate), "{sent}");
        let store = ProjectStore::load(&path).unwrap();
        let kept = store.find("shop").unwrap().keeps;
        assert_eq!(kept.merge_owner, merge == "owner", "{sent}");
        assert_eq!(kept.delegate_off, delegate == "off", "{sent}");
    }

    let before = std::fs::read(&path).unwrap();
    for keeps in [
        json!({ "merge": "boss" }),
        json!({ "delegate": true }),
        json!({ "merge": "default", "merges": "owner" }),
    ] {
        let sent = body(Some(keeps));
        let refused = boss.call("POST", "/api/projects", Some(sent.clone())).await;
        assert!((400..500).contains(&refused.status), "{sent}");
        assert_eq!(std::fs::read(&path).unwrap(), before, "{sent}");
    }
}

/// Issue #4183: the project form in Settings takes one repository or more, in each form a
/// repository and a tracker have, and sends them as typed; what is missing, or refused by the
/// agent, such as an Azure Repos URL as the tracker, shows by its field and goes as the field
/// changes. Its two checkboxes keep merges and sign-offs with the owner (#4620). Lead on a project picks the folder linked to its repository on the host it names.
/// The cases (tests/project_form.test.cjs) run in node on ui/index.html's own dialog.
#[test]
fn the_project_form_takes_hosts_and_shows_each_error_by_its_field() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/project_form.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the project form tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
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
/// layout; Skip to composer shows it; Reset layout clears what was kept.
#[test]
fn the_layout_controls_are_buttons_that_change_show_and_save_the_layout() {
    layout_cases("page");
}

/// Settings says where each overridable value comes from (#2622): Where CI's checks run and each
/// folder's, each allowlist grant and each Inbox handler's policy in each repository show their
/// default, "Set for this …" with what Reset gives them and a Modified badge, or "Inherited from
/// …"; each set one has its own Reset, applied at once when it lowers what is allowed and asked
/// first, naming the effect, when it raises it, with focus kept on its line; Modified only shows
/// just the modified settings, with a search too, and says how many or that none is.
#[test]
fn settings_say_where_each_value_comes_from_reset_each_one_and_filter_the_modified() {
    settings_cases("origins");
}

/// Each section of the Settings page, in the issue's order, has its heading and link; each
/// setting shows its name, what it does and its value now, and its controls save through the
/// same API as before (keep awake, upgrades, pause, peers, share limits and pull requests,
/// models, merge, Work IQ's budget, the stand-in, workers, hosts, Connect and retention). The
/// commands in its text keep each word whole on one line, the profile's name too (#1676).
#[test]
fn the_settings_page_sections_show_their_settings_and_save_through_the_same_api() {
    settings_cases("sections");
}

#[test]
fn link_repo_and_get_started_offer_connect_with_the_other_hosts_url_and_account_or_login_command() {
    settings_cases("link");
}

/// Issues #2670 and #2672: a digital worker's Delete, which can't be undone and reaches its key,
/// allowlist entry, squads and profile, asks first with the owner typing its name; another name
/// keeps the dialog open with the error under the field. While it deletes, Delete is busy:
/// aria-disabled, never disabled, keeping the focus, its words and accessible name alike
/// "Deleting helper…", and another click asks and deletes nothing. Cancel deletes nothing.
/// Of two GitHub CLI account lookups at once, the newer one's accounts stay.
#[test]
fn deleting_a_digital_worker_asks_for_its_name_and_is_busy_while_it_deletes() {
    settings_cases("workers");
}

/// The header's gear and `#settings/<section>` open the page at that section, with focus on its
/// heading; the search filters settings by name, says how many match, and Escape or a section's
/// link clears it; closing returns to the main page and the gear.
#[test]
fn settings_deep_links_open_their_section_and_search_finds_a_setting() {
    settings_cases("routes");
}

/// `#settings/<section>/<setting>` (#4552) scrolls to that setting's card, focuses its heading and
/// marks it briefly, once per navigation: also for a link opened as the page loads whose card
/// shows later, and never again on a refresh. An unknown setting and the section's own link open
/// the section's top; a peer's and a stand-in message's addresses stay theirs; the page writes no
/// history entry of its own.
#[test]
fn a_settings_link_opens_one_setting_and_focuses_it_once() {
    settings_cases("setting-links");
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

/// This agent › Delegated knowledge approvals (#1551) sits beside Delegated sign-offs: off by
/// default, it says it covers only a topic without labels that isn't marked personal, never a
/// topic with labels, one marked personal or a skill, and turns on and off through its own API,
/// saying "Saving…" and showing a refusal inline.
#[test]
fn the_delegated_knowledge_approvals_setting_never_covers_labeled_or_personal_topics() {
    settings_cases("knowledge");
}

/// GitHub and the tracker › Fix main first (#1879), after Cancel CI on conflicts: on by
/// default for an agent that runs plans and off for a worker (#2347), it says a revert asks first
/// and how to change its limit, and turns off and on through its own API, saying "Saving…" and
/// showing a refusal inline.
#[test]
fn the_fix_main_first_setting_is_on_by_default_and_turns_off_and_on() {
    settings_cases("fix-main");
}

/// Issue #2462: the Merging card lists each linked repository's open lessons pull request,
/// linked, with who merges it and why it waits. Approve merge… shows only where the boss asks
/// for it, asks first, says "Approving…" while it sends, and shows a refusal under the list in
/// the agent's words; Hold holds one at once and Release… asks first; the empty list says none
/// is open. Issue #2816: a repair shows its worker, round, progress, verified head, retries and
/// next round, a warning with its blocker once the boss stops, and, under ask, that the repaired
/// head still needs its owner's approval. Issue #2848: after the boss restarts, a running round
/// says its worker keeps it running, waiting for the boss to come back, then that the boss
/// rejoined it. Issue #3188: a repair whose last round acted on nothing names no round in its
/// warning (tests/settings.test.cjs lessons).
#[test]
fn the_merging_card_lists_lessons_pull_requests_and_approves_the_merge_the_boss_asks_for() {
    settings_cases("lessons");
}

/// Issues #2854 and #2889: a lessons pull request that needs a repair, with none running, has
/// Address now… on its row. It opens a worker picker that lists the workers that may repair it
/// first and each other peer with what it misses; a pick of yours starts a round, a peer that
/// isn't yours asks first what it does with the round and offers Mark yours…, which opens its
/// allowlist entry, and the row follows the round once it starts (tests/settings.test.cjs
/// lessons-repair).
#[test]
fn address_now_on_a_lessons_pull_request_picks_its_worker_and_asks_before_one_that_isnt_yours() {
    settings_cases("lessons-repair");
}

/// Issue #2529: the Merging card has a switch for each linked GitHub repository (none for Azure
/// Repos), off unless the agent says it is on, that turns taking over its Dependabot and
/// Renovate pull requests on or off, busy while it saves; it lists the bot pull requests the
/// boss handled with what it did, and Take over… on one that waits for its owner or couldn't be
/// taken over asks first, then takes it over; a refusal shows under the list in the agent's
/// words (tests/settings.test.cjs deps).
#[test]
fn the_merging_card_turns_taking_over_dependency_bot_pull_requests_on_per_repository() {
    settings_cases("deps");
}

#[test]
fn settings_change_automatic_releases_and_all_four_triggers_per_github_repository() {
    settings_cases("releases");
}

/// Issue #2522: GitHub and the tracker › GitHub events, after Repository trackers, shows each
/// repository's GitHub event subscription as /api/repo-accounts gives it: Listening since when
/// with the events heard, or Looking with why, gh's words and the command that installs gh's
/// webhook extension where it is missing; no subscription now and an agent that doesn't report
/// them each say so in the card (tests/settings.test.cjs events).
#[test]
fn settings_show_each_repositorys_github_event_subscription_or_why_it_looks() {
    settings_cases("events");
}

/// Issue #2622: Settings › Remote access › Signed-in devices, read as its section opens, lists each
/// device the agent gives with its name, how it signed in and when it was first and last seen,
/// "This device" marked and without a Revoke. Revoke on another and Revoke all others each ask
/// first (on Cancel, naming the device or how many), are busy while they send, and then the list
/// shows what the agent says is left, not only a hidden row; a refusal shows under it in the
/// agent's words, and Revoke all others leaves this device (tests/settings.test.cjs devices).
#[test]
fn settings_list_the_signed_in_devices_and_revoke_one_or_all_others_keeping_this_one() {
    settings_cases("devices");
}

/// Issue #2670: a setting's button while it saves (automatic resumes, Pause, the CI's checks
/// menu) is aria-disabled, not disabled, keeps its focus, even in the button drawn again, says
/// "Saving…" (the menu named so too), sends nothing on a second click, and is as it was once
/// saved or refused, the refusal shown inline in the agent's words.
#[test]
fn settings_buttons_keep_their_focus_and_ignore_repeats_while_they_save() {
    settings_cases("busy");
}

/// This agent › Your name (#1889), after Name and identity: empty, it shows the name the
/// stand-in falls back to (the Work IQ display name) and says where that comes from; it saves
/// through `PUT /api/profile/name` only once changed, saying "Saving…", the stand-in's card
/// then showing its label with the name; a refusal shows inline in the agent's words, keeping
/// what was typed; Cancel puts the name back; clearing it goes back to the fallback; and the
/// Stand-in dialog's General tab shows and changes the same name, which the field follows.
#[test]
fn your_name_in_settings_shows_the_name_it_falls_back_to_and_saves_through_its_own_api() {
    settings_cases("name");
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

/// Issue #2496: the Merging card lists your plans' running pull request steps whose merge waits
/// for the base branch's rules: the unmet rules (conversations linked to their host), the
/// approvals and code owners still needed, GitHub's merge queue since when, and the merge
/// method; it says the boss never bypasses them and offers no bypass button.
#[test]
fn the_merging_card_lists_the_steps_waiting_for_the_base_branchs_rules_and_the_merge_method() {
    settings_cases("rules");
}

/// Issue #4325: a digital worker's Edit… opens the New digital worker dialog filled in with what
/// it has, sends only what changed, says a refusal beside the field it names, offers a restart
/// for what applies when the worker next starts, never sends what a factory agent's release
/// sets, and leaves nothing behind for New worker. Its role stays one line of text, and a worker
/// without memory says so until its owner sets some up (#4550).
#[test]
fn a_digital_workers_edit_sends_only_changes_and_shows_refusals_beside_their_field() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/workers_edit.test.cjs");
    let out = std::process::Command::new("node")
        .arg(cases)
        .output()
        .expect("node must be installed to run the web UI's worker tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #4326: the New digital worker dialog and Edit… offer Work IQ (or how to sign in), each
/// ticked folder's MCP servers with their tools, and skills, none ticked for a new worker; Work
/// IQ's server brings the sign-in and keeps changes a choice of its own; a refusal shows beside
/// the field it names; a factory agent with an active release opens its Deploy, from New worker
/// only; the skills' filter hides none of what is ticked from Save (#4550); and a worker's row
/// says what it has, a skill its owner deleted too.
#[test]
fn a_digital_workers_dialog_offers_work_iq_mcp_servers_skills_and_factory_agents() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/workers.test.cjs");
    let out = std::process::Command::new("node")
        .arg(cases)
        .output()
        .expect("node must be installed to run the web UI's worker tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #4328: a digital worker's row says what it has and leaves out what it doesn't, also once
/// it is edited; its More… menu chats with it, gives it a task, shows its log, data folder and
/// audit log, and deletes it once its name is typed; and the worker dialog shows each folder on
/// one line, its path shortened and the whole one for the pointer, the keyboard and a screen
/// reader.
#[test]
fn a_digital_workers_row_says_what_it_has_and_its_more_menu_acts_on_it() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/workers_rows.test.cjs");
    let out = std::process::Command::new("node")
        .arg(cases)
        .output()
        .expect("node must be installed to run the web UI's worker tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issues #4327 and #4549: a digital worker's row and its Edit… say of each folder its owner
/// doesn't share, as text, that only the worker shares it, and of no other. Take it off is busy
/// while it runs, says beside the folder why it failed, and then both show the folders the worker
/// has now, with the dialog's other edits kept. Edit… has no checkbox for such a folder or its MCP
/// servers, and Save keeps them. Share it as yours… opens the form that shares a folder, filled
/// in, and shares nothing until its owner confirms there.
#[test]
fn a_folder_only_the_worker_shares_is_warned_of_and_taken_off_from_its_row_and_edit() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/worker_folders.test.cjs");
    let out = std::process::Command::new("node")
        .arg(cases)
        .output()
        .expect("node must be installed to run the web UI's worker tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #2622: an Inbox handler's card, the stand-in's card and each allowlisted peer say who
/// last changed them, when and from where ("Changed by you yesterday, 09:00 · web UI"), read
/// when a section with history opens and again after a setting changes. History… lists the kept
/// changes newest first with their values before and after; Restore previous value is offered
/// only while a change still holds, otherwise the dialog says why. A restore is busy while it
/// runs, confirms as you when the agent asks, asks first before giving another person's peer
/// a shell, shows a refusal inline in the server's words and reloads the list, and on success
/// updates the card's line.
#[test]
fn settings_show_each_settings_last_change_and_restore_its_previous_value() {
    settings_cases("history");
}

/// Issue #2898: Settings › Peers says, for each connected peer waiting to upgrade, how long it
/// has waited and what holds it: each step by its plan and each pull request round by its pull
/// request, all listed in words, a draining peer's wait marked; an offline peer, or one whose
/// wait ended, has no such line (tests/settings.test.cjs upgrades).
#[test]
fn settings_peers_say_how_long_a_peer_waited_to_upgrade_and_what_holds_it() {
    settings_cases("upgrades");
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

/// Runs one part of tests/repo_settings.test.cjs (#2197) in node: Settings' Repository accounts
/// and Repository trackers, and the plan check's privacy guard error.
fn repo_settings_case(part: &str) {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/repo_settings.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(part)
        .output()
        .expect("node must be installed to run the Settings repository tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert_eq!(stdout.trim(), format!("ok: {part}"));
}

/// Issue #2197: Settings › Repository accounts shows the profile's GitHub account as the default
/// for new repositories on its host, not every repository's; each host's accounts side by side,
/// two on one GHE.com host each with its own repository; and each repository's one account with
/// Change, which offers its host's accounts and a token, says "Checking access…", shows a
/// refusal inline in the agent's words and changes nothing, and sends Azure Repos by its URL.
#[test]
fn settings_shows_each_hosts_accounts_with_their_repositories_and_change_refuses_one_without_access()
 {
    repo_settings_case("accounts");
}

/// Issue #2197: Settings › Repository trackers shows each tracker with the repositories mapped to
/// it, the profile's link as the tracker of those on its host without their own, and each
/// repository's tracker with Change; the privacy guard's refusal shows its reason and its fixes
/// (its own issues, off), which change it in one click.
#[test]
fn settings_shows_each_trackers_repositories_and_a_privacy_refusal_with_its_fixes() {
    repo_settings_case("trackers");
}

/// Issue #2197: the plan check's privacy guard error shows with its fix and a button that opens
/// Settings › Repository trackers, in the composer, the plan editor and the Develop screen.
#[test]
fn the_plan_checks_tracker_error_shows_its_fixes_and_the_way_to_settings() {
    repo_settings_case("plan-check");
}
