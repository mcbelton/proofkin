// The tests of plugins and tools: importing plugins, and the MCP servers and skills offered.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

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

/// Issue #4487: `/api/mcp` gives each folder's most access and why no task can use a server that
/// needs more, as `proofkin mcp add` says it, and so do the answers to an offer and an edit; it
/// says the same of each access a server may need, for the offer form. A built-in server offered
/// without an access is offered at read-only, another one at full.
#[tokio::test]
async fn the_mcp_api_says_when_a_folder_allows_less_access_than_a_server_needs() {
    let home = tempfile::tempdir().unwrap();
    let desk = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "owner").unwrap();
    let mut shares = profile.shares().unwrap();
    shares
        .add("desk", desk.path(), Access::WorkspaceWrite)
        .unwrap();
    shares.save(&profile.shares_path()).unwrap();
    let (_agent, port, token) = ui_of(home.path(), "owner").await;
    let host = format!("127.0.0.1:{port}");
    let call = async |method: &str, path: &str, body: Value| {
        let body = (!body.is_null()).then(|| body.to_string());
        let answer = request(port, method, path, &host, Some(&token), body.as_deref()).await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        answer.json()
    };

    let web = json!({"share": "desk", "name": "web", "command_line": "node server.js"});
    let web = call("POST", "/api/mcp", web).await["server"].clone();
    assert_eq!(web["access"], "full");
    assert_eq!(
        web["unusable"],
        "no task in desk can use it: the folder allows at most workspace-write; offer it with \
         --access workspace-write or less"
    );
    let adx = json!({"share": "desk", "name": "adx", "azure_data_explorer": true});
    let adx = call("POST", "/api/mcp", adx).await["server"].clone();
    assert_eq!(adx["access"], "read-only");
    assert_eq!(adx.get("unusable"), Some(&Value::Null));

    let state = call("GET", "/api/mcp", Value::Null).await;
    assert_eq!(state["shares"][0]["max_access"], "workspace-write");
    assert_eq!(state["shares"][0]["mcp"], json!([adx, web]));
    assert_eq!(
        state["shares"][0]["unusable_at"],
        json!({"read-only": null, "workspace-write": null, "full": web["unusable"]})
    );

    let edit = json!({"access": "workspace-write"});
    let edited = call("PATCH", "/api/mcp/desk/web", edit).await;
    assert_eq!(edited["server"]["access"], "workspace-write");
    assert_eq!(edited["server"].get("unusable"), Some(&Value::Null));
}

/// Issue #4487: a Work IQ server offered from a pasted MCP configuration is Work IQ as much as
/// the built-in choice, so the activity feed says it is for eligible tasks, not peers' tasks.
#[tokio::test]
async fn an_imported_work_iq_server_is_said_to_be_offered_to_eligible_tasks() {
    let home = tempfile::tempdir().unwrap();
    let app = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "owner").unwrap();
    let mut shares = profile.shares().unwrap();
    shares.add("app", app.path(), Access::Full).unwrap();
    shares.save(&profile.shares_path()).unwrap();
    let (_agent, port, token) = ui_of(home.path(), "owner").await;
    let host = format!("127.0.0.1:{port}");

    let config = json!({"mcpServers": {
        "workiq": {"type": "http", "url": "https://workiq.svc.cloud.microsoft/mcp"},
        "docs": {"type": "http", "url": "https://docs.example.com/mcp"},
    }})
    .to_string();
    for (name, workiq, tasks) in [
        ("workiq", true, "eligible tasks"),
        ("docs", false, "peers' tasks"),
    ] {
        let body = json!({"share": "app", "name": name, "server": name, "config": config});
        let body = body.to_string();
        let offered = request(port, "POST", "/api/mcp", &host, Some(&token), Some(&body)).await;
        assert_eq!(offered.status, 200, "{}", offered.body);
        assert_eq!(offered.json()["server"]["workiq"], workiq);
        let feed = request(port, "GET", "/api/feed", &host, Some(&token), None).await;
        assert_eq!(
            feed.json()["items"][0]["text"],
            format!("'app' offers MCP server '{name}' to {tasks} with at least full access")
        );
    }
}

/// Issue #886: the MCP server form offers the built-in Microsoft Dev Box server, with its version
/// (0.0.3-alpha.4 unless another is given), what tasks may do with it (read, and start, stop or
/// restart a dev box) and that they never create, delete or repair one; its tool and argument
/// rule fields can't add those, and the form shows the agent's refusal, as it shows a version
/// npm can't install (tests/mcp_form.test.cjs, on the page's own scripts against an agent of its
/// own whose npm is the fake one). Nothing refused is saved or installed. Offered, the server is
/// installed once, pinned, in the agent's Proofkin home and checked, and saved with its rules
/// and the narrower one typed in the form. The API refuses a Dev Box server with another
/// built-in server, a cluster or a command, and a version for a server that isn't built in.
/// Issue #4487: the form's access choices follow the picked folder (app allows full access, desk
/// workspace-write and notes read-only) and the server's own default, and it warns about one
/// that no task there could use.
#[tokio::test]
async fn ui_mcp_form_offers_devbox_preset() {
    use std::process::Stdio;

    let home = tempfile::tempdir().unwrap();
    let app = tempfile::tempdir().unwrap();
    let desk = tempfile::tempdir().unwrap();
    let notes = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(&home.path().join("profiles"), "boss").unwrap();
    profile.save().unwrap();
    let mut shares = profile.shares().unwrap();
    shares.add("app", app.path(), Access::Full).unwrap();
    shares
        .add("desk", desk.path(), Access::WorkspaceWrite)
        .unwrap();
    shares.add("notes", notes.path(), Access::ReadOnly).unwrap();
    shares.save(&profile.shares_path()).unwrap();
    // The fake npm (tests/fixtures/fake_npm.cjs), which installs the fake Dev Box server, but has
    // no version 0.0.5.
    let npm = home.path().join("fake-npm");
    std::fs::create_dir_all(&npm).unwrap();
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    for file in ["fake_npm.cjs", "devbox_mcp.mjs", "fake_mcp.mjs"] {
        std::fs::copy(fixtures.join(file), npm.join(file)).unwrap();
    }
    std::fs::write(npm.join("registry.json"), r#"{"0.0.5": {"missing": true}}"#).unwrap();
    let script = npm.join("fake_npm.cjs");
    let script = script.display();
    let (launcher, text) = if cfg!(windows) {
        ("npm.cmd", format!("@echo off\r\nnode \"{script}\" %*\r\n"))
    } else {
        ("npm", format!("#!/bin/sh\nexec node '{script}' \"$@\"\n"))
    };
    let launcher = npm.join(launcher);
    std::fs::write(&launcher, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let mut agent = tokio::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
        .args([
            "--name",
            "boss",
            "--network",
            "local",
            "--listen",
            "127.0.0.1:0",
        ])
        .args(["--ui", "--no-open"])
        .env("PROOFKIN_HOME", home.path())
        .env("PROOFKIN_SECRET_STORE", "file")
        .env("PROOFKIN_NPM", &launcher)
        // Not a sign-in service's agent, even when the tests run under one.
        .env_remove(proofkin::service::SERVICE_ENV)
        .current_dir(home.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    // What the agent prints, for when a case fails.
    let said = Arc::new(Mutex::new(String::new()));
    let mut errors = BufReader::new(agent.stderr.take().unwrap()).lines();
    let kept = said.clone();
    tokio::spawn(async move {
        while let Ok(Some(line)) = errors.next_line().await {
            kept.lock().unwrap().push_str(&format!("{line}\n"));
        }
    });
    let mut printed = BufReader::new(agent.stdout.take().unwrap()).lines();
    web_ui_ready(&mut printed).await;
    let kept = said.clone();
    tokio::spawn(async move {
        while let Ok(Some(line)) = printed.next_line().await {
            kept.lock().unwrap().push_str(&format!("{line}\n"));
        }
    });
    let link = std::fs::read_to_string(profile.ui_link_path()).unwrap();
    let (port, token) = link
        .strip_prefix("http://127.0.0.1:")
        .unwrap()
        .split_once("/#t=")
        .unwrap();
    let port: u16 = port.parse().unwrap();
    let host = format!("127.0.0.1:{port}");

    for (body, error) in [
        (
            json!({"share": "app", "name": "devbox", "devbox": true, "azure_data_explorer": true}),
            "Pick one built-in server: Work IQ, Azure Data Explorer or Microsoft Dev Box",
        ),
        (
            json!({"share": "app", "name": "devbox", "devbox": true,
                   "cluster_uri": "https://help.kusto.windows.net"}),
            "A cluster URI is only for the built-in Azure Data Explorer server",
        ),
        (
            json!({"share": "app", "name": "devbox", "devbox": true,
                   "command_line": "npx -y @microsoft/devbox-mcp"}),
            "The Microsoft Dev Box server starts with its own command",
        ),
        (
            json!({"share": "app", "name": "box", "command_line": "node box.js",
                   "version": "0.0.3-alpha.4"}),
            "A version is only for the built-in Azure Data Explorer and Microsoft Dev Box servers",
        ),
    ] {
        let body = body.to_string();
        let refused = request(port, "POST", "/api/mcp", &host, Some(token), Some(&body)).await;
        assert_eq!(refused.status, 400, "{}", refused.body);
        assert!(refused.body.contains(error), "{}", refused.body);
    }

    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mcp_form.test.cjs");
    let out = tokio::process::Command::new("node")
        .arg(cases)
        .arg(format!("http://127.0.0.1:{port}"))
        .arg(token)
        .output()
        .await
        .expect("node must be installed to run the MCP server form tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let agent_said = said.lock().unwrap().clone();
    assert!(
        out.status.success(),
        "{stdout}{stderr}\nthe agent said:\n{agent_said}"
    );
    assert!(stdout.starts_with("ok: "), "{stdout}");

    // npm ran for 0.0.5, which it doesn't have, then once for 0.0.3-alpha.4: exactly that
    // version, into a folder beside the install, which took its place once checked.
    let runs: Vec<Vec<String>> = std::fs::read_to_string(npm.join("calls.jsonl"))
        .unwrap()
        .lines()
        .map(|line| {
            let run: Value = serde_json::from_str(line).unwrap();
            serde_json::from_value(run["args"].clone()).unwrap()
        })
        .collect();
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert_eq!(
        runs[0].last().map(String::as_str),
        Some("@microsoft/devbox-mcp@0.0.5")
    );
    assert_eq!(runs[1][..2], ["install", "--prefix"]);
    assert_eq!(
        runs[1].last().map(String::as_str),
        Some("@microsoft/devbox-mcp@0.0.3-alpha.4")
    );
    let installs = home.path().join("mcp").join("devbox");
    let mut installed: Vec<String> = std::fs::read_dir(&installs)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| !name.starts_with(".lock-"))
        .collect();
    installed.sort();
    assert_eq!(installed, ["0.0.3-alpha.4"]);

    // Saved with its preset, run with node on that install, with its rules and the narrower one.
    let saved = profile.shares().unwrap().get("app").unwrap().mcp["devbox"].clone();
    assert_eq!(
        saved.preset,
        Some(proofkin::mcp_preset::McpPreset::devbox(None).unwrap())
    );
    assert_eq!(saved.command.as_deref(), Some("node"));
    let server = installs
        .join("0.0.3-alpha.4")
        .join("node_modules")
        .join("@microsoft")
        .join("devbox-mcp")
        .join("dist")
        .join("devbox-mcp-server.mjs");
    assert_eq!(saved.args.len(), 1);
    assert_eq!(
        std::path::absolute(&saved.args[0]).unwrap(),
        std::path::absolute(&server).unwrap()
    );
    assert!(server.is_file());
    let rules: Vec<String> = saved.arg_rules.iter().map(ToString::to_string).collect();
    assert_eq!(
        rules,
        [
            "--allow-arg devbox_resource:operation=read",
            "--allow-arg project_resource:operation=read",
            "--allow-arg pool_resource:operation=read",
            "--allow-arg schedule_resource:action=listAll",
            "--allow-arg devbox_action:action=start,stop,restart",
            "--allow-arg devbox_action:action=start",
        ]
    );
    agent.kill().await.unwrap();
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
