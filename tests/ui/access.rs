// The tests of who may use the web UI and from where: its link and token, sessions and signed-in
// devices, the Host check, allowed hosts and GitHub sign-in there, and the security headers.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

#[tokio::test]
async fn ui_requires_token_and_local_host_and_runs_tasks() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "solo").unwrap();
    let link_path = profile.dir.join("ui-link");
    let mut config = AgentConfig::new("solo", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let executor: Arc<dyn Executor> = Arc::new(Echo);
    config.executor = Some(executor.clone());
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile,
        network: Network::Local,
        serving: false,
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

    assert_eq!(std::fs::read_to_string(&link_path).unwrap(), server.url);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&link_path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();
    assert_eq!(token.len(), 32);
    let host = format!("127.0.0.1:{port}");

    let page = request(port, "GET", "/", &host, None, None).await;
    assert_eq!(page.status, 200);
    assert!(
        page.headers
            .contains("content-security-policy: default-src 'self'")
    );
    assert!(page.headers.contains("x-content-type-options: nosniff"));

    let anonymous = request(port, "GET", "/api/state", &host, None, None).await;
    assert_eq!(anonymous.status, 401);
    let wrong = request(port, "GET", "/api/state", &host, Some("0123"), None).await;
    assert_eq!(wrong.status, 401);
    let rebound = request(
        port,
        "GET",
        "/api/state",
        "evil.example:80",
        Some(token),
        None,
    )
    .await;
    assert_eq!(rebound.status, 403, "foreign Host must be refused");

    let state = request(port, "GET", "/api/state", &host, Some(token), None).await;
    assert_eq!(state.status, 200);
    assert_eq!(state.json()["me"]["name"], "solo");
    let localhost = format!("localhost:{port}");
    let state = request(port, "GET", "/api/state", &localhost, Some(token), None).await;
    assert_eq!(state.status, 200);

    let empty = r#"{"provider":"copilot","prompt":"  ","target":"local"}"#;
    let rejected = request(port, "POST", "/api/tasks", &host, Some(token), Some(empty)).await;
    assert_eq!(rejected.status, 400);

    let task = r#"{"provider":"copilot","prompt":"hello","target":"local"}"#;
    let created = request(port, "POST", "/api/tasks", &host, Some(token), Some(task)).await;
    assert_eq!(created.status, 200, "{}", created.body);

    let done = tokio::time::timeout(wait(), async {
        loop {
            let state = request(port, "GET", "/api/state", &host, Some(token), None)
                .await
                .json();
            let task = state["tasks"][0].clone();
            if task["status"] != "running" {
                return task;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("task finished");
    assert_eq!(done["status"], "done");
    assert_eq!(done["title"], "hello");
    assert!(done.get("output").is_none() && done.get("prompt").is_none());
    let path = format!("/api/tasks/{}", done["id"]);
    let anonymous = request(port, "GET", &path, &host, None, None).await;
    assert_eq!(anonymous.status, 401);
    let detail = task_detail(port, token, &done["id"]).await;
    assert_eq!(detail["prompt"], "hello");
    assert_eq!(detail["output"], "echo: hello");
    let missing = request(port, "GET", "/api/tasks/999", &host, Some(token), None).await;
    assert_eq!(missing.status, 404);
    assert!(missing.json()["error"].is_string());
    // The task names the model that did the work, as its provider said.
    assert_eq!(done["model"], "echo-model-1");
    agent.shutdown().await;
    server.stopped().await.unwrap();
    assert!(!link_path.exists());
}

/// #2624: the web UI's page and every script and stylesheet it loads carry one CSP whose img-src
/// allows only the page's own images and data: URLs, so Markdown in a request or a peer's output
/// can't fetch a remote image, and whose other directives still let the page load its own
/// scripts and styles. The documents sandbox, which draws the Markdown a run's steps wrote with
/// the same renderer, loads images from nowhere else either.
#[tokio::test]
async fn the_web_ui_is_served_with_a_csp_that_allows_images_only_from_itself_and_data_urls() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, _) = solo_ui(home.path()).await;
    let host = format!("127.0.0.1:{port}");
    let policy_of = |served: &Response, path: &str| -> String {
        let policies: Vec<&str> = served
            .headers
            .lines()
            .filter_map(|l| l.strip_prefix("content-security-policy: "))
            .collect();
        assert_eq!(policies.len(), 1, "{path}: {}", served.headers);
        policies[0].to_owned()
    };
    let sources = |policy: &str, name: &str, path: &str| -> Vec<String> {
        let named: Vec<&str> = policy
            .split(';')
            .map(str::trim)
            .filter(|d| d.split_whitespace().next() == Some(name))
            .collect();
        assert_eq!(named.len(), 1, "{path}: one {name} in {policy}");
        named[0]
            .split_whitespace()
            .skip(1)
            .map(str::to_owned)
            .collect()
    };
    // The page, then each script and stylesheet it names (`src="/…"`, `href="/…"`).
    let page = request(port, "GET", "/", &host, None, None).await;
    let mut paths = vec!["/".to_owned()];
    for attr in ["src=\"/", "href=\"/"] {
        for (at, _) in page.body.match_indices(attr) {
            let named = &page.body[at + attr.len() - 1..];
            paths.push(named[..named.find(['"', '?']).unwrap()].to_owned());
        }
    }
    for path in [
        "/app.css",
        "/app.js",
        "/markdown.js",
        "/md-preview.js",
        "/inbox.js",
    ] {
        assert!(paths.iter().any(|p| p == path), "{path} in {paths:?}");
    }
    for path in &paths {
        let served = request(port, "GET", path, &host, None, None).await;
        assert_eq!(served.status, 200, "{path}");
        let policy = policy_of(&served, path);
        assert_eq!(
            sources(&policy, "img-src", path),
            ["'self'", "data:"],
            "{path}"
        );
        for name in ["default-src", "script-src", "style-src"] {
            assert_eq!(sources(&policy, name, path), ["'self'"], "{path}: {name}");
        }
        assert_eq!(
            sources(&policy, "frame-ancestors", path),
            ["'none'"],
            "{path}"
        );
    }
    let path = "/docs-sandbox/markdown.js";
    let served = request(port, "GET", path, &host, None, None).await;
    assert_eq!(served.status, 200, "{path}");
    let policy = policy_of(&served, path);
    assert_eq!(sources(&policy, "img-src", path), ["'self'", "data:"]);
    agent.shutdown().await;
}

// Unix only: on Windows, listening on every address can ask the user about the firewall.
#[cfg(unix)]
#[tokio::test]
async fn a_web_ui_listening_beyond_loopback_passes_its_health_check_and_refuses_the_api_without_a_token()
 {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    profile.add_ui_host("proofkin.test", true).unwrap();
    let profile = profile.reload().unwrap();
    let mut config = AgentConfig::new("boss", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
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
    // As the container image starts it: --ui-listen 0.0.0.0, behind its reverse proxy.
    let server = ui::start(
        agent.clone(),
        events,
        info,
        None,
        "0.0.0.0:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();
    let local = format!("127.0.0.1:{port}");

    ui::check_health(port).await.unwrap();
    let anonymous = request(port, "GET", "/api/state", &local, None, None).await;
    assert_eq!(anonymous.status, 401, "{}", anonymous.body);
    let proxied = [
        ("X-Forwarded-For", "203.0.113.7"),
        ("X-Forwarded-Proto", "https"),
        ("X-Forwarded-Host", "proofkin.test"),
    ];
    let anonymous = request_with(
        port,
        "GET",
        "/api/state",
        "proofkin.test",
        None,
        None,
        &proxied,
    )
    .await;
    assert_eq!(anonymous.status, 401, "{}", anonymous.body);
    // A proxied request is never this computer's, even at 127.0.0.1.
    let spoofed = request_with(
        port,
        "GET",
        "/api/state",
        &local,
        Some(token),
        None,
        &proxied,
    )
    .await;
    assert_eq!(spoofed.status, 403, "{}", spoofed.body);
    let signed = request(port, "GET", "/api/state", &local, Some(token), None).await;
    assert_eq!(signed.status, 200, "{}", signed.body);

    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let closed_port = closed.local_addr().unwrap().port();
    drop(closed);
    let error = ui::check_health(closed_port).await.unwrap_err().to_string();
    assert!(
        error.contains(&format!("doesn't answer at 127.0.0.1:{closed_port}")),
        "{error}"
    );
    agent.shutdown().await;
}

#[tokio::test]
async fn ui_session_exchange_needs_the_current_link_and_keeps_only_a_private_hash() {
    use sha2::{Digest, Sha256};

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "solo").unwrap();
    let (agent, port, link) = solo_ui(home.path()).await;
    let host = format!("127.0.0.1:{port}");
    let path = profile.dir.join("ui-sessions.json");
    let wrong = if link.starts_with('0') { "1" } else { "0" }.repeat(32);
    for token in [None, Some(wrong.as_str())] {
        let res = request(port, "POST", "/api/session", &host, token, None).await;
        assert_eq!(res.status, 401);
        assert!(res.json()["error"].is_string());
    }
    let foreign = request(
        port,
        "POST",
        "/api/session",
        "evil.example:80",
        Some(&link),
        None,
    )
    .await;
    assert_eq!(foreign.status, 403);
    assert!(!path.exists());

    let session = new_ui_session(port, &link).await;
    let refused = request(port, "POST", "/api/session", &host, Some(&session), None).await;
    assert_eq!(refused.status, 401, "a session cannot mint another session");
    let hash = data_encoding::HEXLOWER.encode(&Sha256::digest(session.as_bytes()));
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(!saved.contains(&session) && !saved.contains(&link));
    let file: Value = serde_json::from_str(&saved).unwrap();
    let entries = file.as_array().unwrap();
    assert_eq!(entries.len(), 1);
    let entry = entries[0].as_object().unwrap();
    assert_eq!(entry.len(), 3);
    assert_eq!(entry["sha256"], hash);
    assert!(entry["created_ns"].as_u64().unwrap() > 0);
    assert_eq!(entry["created_ns"], entry["last_used_ns"]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let from_disk = request(port, "GET", "/api/state", &host, Some(&hash), None).await;
    assert_eq!(from_disk.status, 401, "the hash is not a bearer token");
    for path in ["/api/state", "/api/audit"] {
        let res = request(port, "GET", path, &host, Some(&session), None).await;
        assert_eq!(res.status, 200);
        assert!(!res.body.contains(&session) && !res.body.contains(&hash));
    }
    agent.shutdown().await;
}

#[tokio::test]
async fn ui_sessions_expire_after_seven_days_unused_and_save_uses_at_most_hourly() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "solo").unwrap();
    let (agent, port, link) = solo_ui(home.path()).await;
    let host = format!("127.0.0.1:{port}");
    let path = profile.dir.join("ui-sessions.json");
    let session = new_ui_session(port, &link).await;
    let state =
        async |token: &str| request(port, "GET", "/api/state", &host, Some(token), None).await;
    let set_age = |seconds: u64| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let used = u64::try_from(nanos).unwrap() - seconds * 1_000_000_000;
        let mut file: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        file[0]["created_ns"] = json!(used);
        file[0]["last_used_ns"] = json!(used);
        let saved = file.to_string();
        std::fs::write(&path, &saved).unwrap();
        saved
    };
    let unknown = "0".repeat(64);
    assert_eq!(state(&unknown).await.status, 401);

    let saved = set_age(59 * 60);
    assert_eq!(state(&session).await.status, 200);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
    let saved = set_age(60 * 60);
    assert_eq!(state(&session).await.status, 200);
    let updated = std::fs::read_to_string(&path).unwrap();
    let before: Value = serde_json::from_str(&saved).unwrap();
    let after: Value = serde_json::from_str(&updated).unwrap();
    assert_eq!(after[0]["created_ns"], before[0]["created_ns"]);
    assert!(
        after[0]["last_used_ns"].as_u64().unwrap() > before[0]["last_used_ns"].as_u64().unwrap()
    );
    assert_eq!(state(&session).await.status, 200);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), updated);

    let week = 7 * 24 * 60 * 60;
    set_age(week - 60);
    assert_eq!(state(&session).await.status, 200);
    let saved = set_age(week);
    assert_eq!(state(&session).await.status, 401);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), saved, "no revival");
    agent.shutdown().await;
}

#[tokio::test]
async fn the_twenty_first_ui_session_evicts_the_least_recently_used_not_the_oldest() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "solo").unwrap();
    let (agent, port, link) = solo_ui(home.path()).await;
    let host = format!("127.0.0.1:{port}");
    let state =
        async |token: &str| request(port, "GET", "/api/state", &host, Some(token), None).await;
    let mut sessions = Vec::new();
    for _ in 0..20 {
        sessions.push(new_ui_session(port, &link).await);
    }
    // Even a use within the hour (not saved to disk) changes the eviction order.
    assert_eq!(state(&sessions[0]).await.status, 200);
    sessions.push(new_ui_session(port, &link).await);
    let saved: Value =
        serde_json::from_slice(&std::fs::read(profile.dir.join("ui-sessions.json")).unwrap())
            .unwrap();
    assert_eq!(saved.as_array().unwrap().len(), 20);
    for (index, token) in sessions.iter().enumerate() {
        assert_eq!(
            state(token).await.status,
            if index == 1 { 401 } else { 200 }
        );
    }
    agent.shutdown().await;
}

const EDGE_ON_WINDOWS: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
     (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0";
const SAFARI_ON_IPHONE: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) \
     AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Mobile/15E148 Safari/604.1";

/// A tab's session made with the link by a browser that says it is `user_agent`.
async fn device_session(port: u16, link: &str, user_agent: &str) -> String {
    let host = format!("127.0.0.1:{port}");
    let headers = [("User-Agent", user_agent)];
    let res = request_with(
        port,
        "POST",
        "/api/session",
        &host,
        Some(link),
        None,
        &headers,
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.body);
    res.json()["session"].as_str().unwrap().to_owned()
}

/// `GET /api/devices` as `token`: the devices signed in.
async fn signed_in_devices(port: u16, token: &str) -> Vec<Value> {
    let host = format!("127.0.0.1:{port}");
    let res = request(port, "GET", "/api/devices", &host, Some(token), None).await;
    assert_eq!(res.status, 200, "{}", res.body);
    assert!(res.headers.contains("cache-control: no-store"));
    res.json()["devices"].as_array().unwrap().clone()
}

/// Waits a few seconds, well under the 15 s keepalive, for a live stream to close.
async fn closes_at_once(mut events: Lines<BufReader<TcpStream>>) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while events.next_line().await.unwrap_or(None).is_some() {}
    })
    .await
    .expect("the revoked device's live stream closes at once, not at its next keepalive");
}

/// Settings › Remote access lists each signed-in device (#2622): its name in our words from
/// its browser, first and last seen, how it signed in, and which one asks; never a token or
/// the hash kept for it.
#[tokio::test]
async fn the_devices_list_names_each_signed_in_device_and_marks_the_one_asking() {
    use sha2::{Digest, Sha256};

    let home = tempfile::tempdir().unwrap();
    let (agent, port, link) = solo_ui(home.path()).await;
    let laptop = device_session(port, &link, EDGE_ON_WINDOWS).await;
    let phone = device_session(port, &link, SAFARI_ON_IPHONE).await;
    let unnamed = new_ui_session(port, &link).await;

    let devices = signed_in_devices(port, &phone).await;
    assert_eq!(devices.len(), 3, "{devices:?}");
    let named = |name: &str| {
        devices
            .iter()
            .find(|device| device["name"] == name)
            .unwrap_or_else(|| panic!("{name} in {devices:?}"))
            .clone()
    };
    let iphone = named("Safari on iPhone");
    assert_eq!(iphone["this_device"], true);
    assert_eq!(iphone["signed_in"], json!({ "with": "link" }));
    let first = iphone["first_seen_ms"].as_u64().unwrap();
    assert!(first > 0 && iphone["last_seen_ms"].as_u64().unwrap() >= first);
    assert_eq!(named("Edge on Windows")["this_device"], false);
    assert_eq!(named("Unknown device")["this_device"], false);
    let ids: std::collections::HashSet<_> = devices.iter().map(|d| d["id"].clone()).collect();
    assert_eq!(ids.len(), 3, "each device has its own id");
    let text = Value::Array(devices.clone()).to_string();
    for token in [&laptop, &phone, &unnamed, &link] {
        let hash = data_encoding::HEXLOWER.encode(&Sha256::digest(token.as_bytes()));
        assert!(!text.contains(token.as_str()) && !text.contains(&hash));
    }
    assert!(
        !text.contains("Mozilla"),
        "the User-Agent itself is never shown"
    );

    // The most recently seen first; the link itself is no device.
    assert_eq!(
        signed_in_devices(port, &laptop).await[0]["name"],
        "Edge on Windows"
    );
    let by_link = signed_in_devices(port, &link).await;
    assert_eq!(by_link.len(), 3);
    assert!(by_link.iter().all(|device| device["this_device"] == false));
    agent.shutdown().await;
}

/// Revoke ends a device's session on the server at once (#2622): its next request is
/// refused, its open live stream closes without waiting for a keepalive, and the device that
/// asked stays signed in.
#[tokio::test]
async fn revoking_a_device_refuses_its_next_request_and_closes_its_live_stream() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, link) = solo_ui(home.path()).await;
    let host = format!("127.0.0.1:{port}");
    let laptop = device_session(port, &link, EDGE_ON_WINDOWS).await;
    let phone = device_session(port, &link, SAFARI_ON_IPHONE).await;
    let state =
        async |token: &str| request(port, "GET", "/api/state", &host, Some(token), None).await;
    assert_eq!(state(&phone).await.status, 200);
    let stream = ui_events(port, "/api/events", &phone).await;
    let devices = signed_in_devices(port, &laptop).await;
    let id = devices
        .iter()
        .find(|device| device["name"] == "Safari on iPhone")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let path = format!("/api/devices/{id}");
    let revoked = request(port, "DELETE", &path, &host, Some(&laptop), None).await;
    assert_eq!(revoked.status, 200, "{}", revoked.body);
    assert_eq!(revoked.json()["revoked"], 1);
    closes_at_once(stream).await;
    assert_eq!(
        state(&phone).await.status,
        401,
        "the revoked device is refused"
    );
    let again = ui_events_refused(port, &phone).await;
    assert_eq!(again, 401, "and can't open a new live stream");

    assert_eq!(
        state(&laptop).await.status,
        200,
        "the device asking stays in"
    );
    let left = signed_in_devices(port, &laptop).await;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0]["name"], "Edge on Windows");
    let gone = request(port, "DELETE", &path, &host, Some(&laptop), None).await;
    assert_eq!(gone.status, 404);
    assert!(gone.json()["error"].is_string());
    agent.shutdown().await;
}

/// The status of a live stream `/api/events` opened with `token`.
async fn ui_events_refused(port: u16, token: &str) -> u16 {
    let host = format!("127.0.0.1:{port}");
    let path = format!("/api/events?token={token}");
    request(port, "GET", &path, &host, None, None).await.status
}

/// Revoke all others ends every session but the asking device's (#2622): the others' next
/// requests are refused and their live streams close, and the asking device stays signed in.
#[tokio::test]
async fn revoking_all_others_keeps_the_asking_device_signed_in_and_refuses_the_rest() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, link) = solo_ui(home.path()).await;
    let host = format!("127.0.0.1:{port}");
    let laptop = device_session(port, &link, EDGE_ON_WINDOWS).await;
    let phone = device_session(port, &link, SAFARI_ON_IPHONE).await;
    let tablet = new_ui_session(port, &link).await;
    let state =
        async |token: &str| request(port, "GET", "/api/state", &host, Some(token), None).await;
    let stream = ui_events(port, "/api/events", &tablet).await;

    let revoked = request(
        port,
        "POST",
        "/api/devices/revoke-others",
        &host,
        Some(&laptop),
        None,
    )
    .await;
    assert_eq!(revoked.status, 200, "{}", revoked.body);
    assert_eq!(revoked.json()["revoked"], 2);
    closes_at_once(stream).await;
    assert_eq!(state(&phone).await.status, 401);
    assert_eq!(state(&tablet).await.status, 401);
    assert_eq!(
        state(&laptop).await.status,
        200,
        "the asking device stays in"
    );
    let left = signed_in_devices(port, &laptop).await;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0]["this_device"], true);

    // With none left to sign out, nothing changes.
    let none = request(
        port,
        "POST",
        "/api/devices/revoke-others",
        &host,
        Some(&laptop),
        None,
    )
    .await;
    assert_eq!(none.json()["revoked"], 0);
    assert_eq!(state(&laptop).await.status, 200);
    agent.shutdown().await;
}

#[tokio::test]
async fn ui_link_open_prints_only_a_running_agents_link() {
    use std::process::Stdio;

    let fixture = TrackerFixture::new();
    let link_path = fixture.profile.dir.join("ui-link");
    let open_print = || async {
        tokio::time::timeout(
            wait(),
            fixture
                .command(&["open", "--profile", "boss", "--print"])
                .output(),
        )
        .await
        .expect("proofkin open finished")
        .unwrap()
    };
    let not_running = |out: std::process::Output| {
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        let error = String::from_utf8(out.stderr).unwrap();
        assert!(
            error.contains("no agent for profile 'boss' is running with --ui"),
            "{error}"
        );
        assert!(error.contains("proofkin --name boss --ui"), "{error}");
        assert!(!error.contains("/#t="), "the private link was logged");
    };
    not_running(open_print().await);

    let mut child = fixture
        .command(&[
            "--name",
            "display-name",
            "--profile",
            "boss",
            "--network",
            "local",
            "--listen",
            "127.0.0.1:0",
            "--ui",
            "--no-open",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let startup = web_ui_ready(&mut lines).await;
    assert!(startup.contains("proofkin open --profile boss"));
    assert!(!startup.contains("/#t="), "the private link was logged");
    let saved = std::fs::read_to_string(&link_path).unwrap();
    let out = open_print().await;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8(out.stdout).unwrap().trim_end(), saved);

    let (address, token) = saved.split_once("/#t=").unwrap();
    let wrong = if token.starts_with('0') { '1' } else { '0' };
    let wrong = wrong.to_string().repeat(32);
    std::fs::write(&link_path, format!("{address}/#t={wrong}")).unwrap();
    not_running(open_print().await);

    std::fs::write(&link_path, &saved).unwrap();
    child.kill().await.unwrap(); // A crash leaves the link but nothing answering there.
    assert_eq!(std::fs::read_to_string(&link_path).unwrap(), saved);
    not_running(open_print().await);
}

#[tokio::test]
async fn ui_hosts_let_an_allowed_tunnel_host_in_and_still_refuse_every_other_host() {
    let fixture = TrackerFixture::new();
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
    let tunnel = "abc123-7420.usw2.devtunnels.ms";

    let (ok, listed, _) = cli(&["ui", "hosts", "list"]).await;
    assert!(ok);
    assert!(
        listed.contains("answers only at 127.0.0.1 and localhost"),
        "{listed}"
    );
    for (host, why) in [
        ("*.devtunnels.ms", "wildcard"),
        ("10.0.0.0/24", "IP range"),
        ("192.168.1.20", "IP address"),
        ("[::1]:7420", "IP address"),
        ("https://abc123-7420.usw2.devtunnels.ms", "is a URL"),
        ("abc123-7420.usw2.devtunnels.ms.", "ends with a dot"),
        ("abc123-7420.usw2.devtunnels.ms:99999", "invalid port"),
    ] {
        let (ok, _, error) = cli(&["ui", "hosts", "add", host]).await;
        assert!(!ok, "{host} was allowed");
        assert!(error.contains(why), "{host}: {error}");
    }
    assert!(fixture.profile.reload().unwrap().config.ui_hosts.is_empty());
    let (ok, _, error) = cli(&["open", "--print", "--host", tunnel]).await;
    assert!(!ok);
    assert!(error.contains("doesn't answer at"), "{error}");
    assert!(error.contains("proofkin ui hosts add"), "{error}");

    let (ok, added, error) = cli(&[
        "ui",
        "hosts",
        "add",
        "ABC123-7420.usw2.DevTunnels.ms",
        "--no-github-sign-in",
    ])
    .await;
    assert!(ok, "{error}");
    assert!(
        added.contains(&format!("also answers at {tunnel}")),
        "{added}"
    );
    assert!(added.contains("never --allow-anonymous"), "{added}");
    let (ok, again, _) = cli(&["ui", "hosts", "add", tunnel, "--no-github-sign-in"]).await;
    assert!(ok);
    assert!(again.contains("already answers"), "{again}");
    let (_, listed, _) = cli(&["ui", "hosts", "list"]).await;
    assert_eq!(listed.trim(), format!("{tunnel} (the link alone)"));

    // Enable integrations so the agent card is available on loopback.
    let (ok, _, error) = cli(&["connect"]).await;
    assert!(ok, "{error}");
    let (mut child, port, token) = fixture.start_ui("60").await;
    let local = format!("127.0.0.1:{port}");
    let state = request(port, "GET", "/api/state", &local, Some(&token), None).await;
    let state = state.json();
    assert_eq!(state["me"]["ui_hosts"], serde_json::json!([tunnel]));
    let notices: Vec<_> = state["feed"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| {
            item["text"]
                .as_str()
                .is_some_and(|text| text.contains("The web UI also answers at this host"))
        })
        .collect();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0]["level"], "warn");
    assert!(notices[0]["text"].as_str().unwrap().contains(tunnel));

    // The allowed host added to take the link works, in any case, only with the link's token.
    let upper = tunnel.to_ascii_uppercase();
    for host in [tunnel, upper.as_str()] {
        let page = request(port, "GET", "/", host, None, None).await;
        assert_eq!(page.status, 200, "{host}");
        let api = request(port, "GET", "/api/state", host, Some(&token), None).await;
        assert_eq!(api.status, 200, "{host}");
        let anonymous = request(port, "GET", "/api/state", host, None, None).await;
        assert_eq!(anonymous.status, 401, "{host}");
    }
    // Every other non-loopback host is still refused, and other agents' endpoints never
    // answer at the allowed host.
    for host in [
        "xyz789-7420.usw2.devtunnels.ms",
        "abc123-7420.usw2.devtunnels.ms:443",
        "abc123-7420.usw2.devtunnels.ms.",
        "devtunnels.ms",
        "evil.example",
    ] {
        let res = request(port, "GET", "/api/state", host, Some(&token), None).await;
        assert_eq!(
            (res.status, res.body.as_str()),
            (403, "forbidden host"),
            "{host}"
        );
        assert_eq!(
            request(port, "GET", "/", host, None, None).await.status,
            403
        );
    }
    for path in ["/mcp", "/.well-known/agent-card.json"] {
        let res = request(port, "GET", path, tunnel, None, None).await;
        assert_eq!(res.status, 403, "{path}");
    }
    assert_eq!(
        request(
            port,
            "GET",
            "/.well-known/agent-card.json",
            &local,
            None,
            None
        )
        .await
        .status,
        200
    );
    for host in [local.clone(), format!("localhost:{port}")] {
        let res = request(port, "GET", "/api/state", &host, Some(&token), None).await;
        assert_eq!(res.status, 200, "{host}");
    }

    let (ok, link, error) = cli(&["open", "--print", "--host", upper.as_str()]).await;
    assert!(ok, "{error}");
    assert_eq!(link.trim_end(), format!("https://{tunnel}/#t={token}"));
    let (ok, _, error) = cli(&[
        "open",
        "--print",
        "--host",
        "xyz789-7420.usw2.devtunnels.ms",
    ])
    .await;
    assert!(!ok);
    assert!(error.contains("doesn't answer at"), "{error}");

    // The running agent picks up the CLI's changes within seconds.
    let status_at = |host: String| {
        let token = token.clone();
        async move {
            request(port, "GET", "/api/state", &host, Some(&token), None)
                .await
                .status
        }
    };
    let becomes = |host: &'static str, status: u16| async move {
        tokio::time::timeout(wait(), async {
            while status_at(host.to_owned()).await != status {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{host} never answered {status}"));
    };
    let other = "box-7420.euw.devtunnels.ms";
    let (ok, _, error) = cli(&["ui", "hosts", "add", other, "--no-github-sign-in"]).await;
    assert!(ok, "{error}");
    becomes(other, 200).await;
    let (ok, removed, error) = cli(&["ui", "hosts", "remove", other]).await;
    assert!(ok, "{error}");
    assert!(
        removed.contains(&format!("no longer answers at {other}")),
        "{removed}"
    );
    becomes(other, 403).await;
    let (ok, _, error) = cli(&["ui", "hosts", "remove", other]).await;
    assert!(!ok);
    assert!(error.contains("doesn't answer at"), "{error}");

    // The page's Remove: the host stops working at once.
    let path = format!("/api/ui-hosts/{tunnel}");
    let anonymous = request(port, "DELETE", &path, &local, None, None).await;
    assert_eq!(anonymous.status, 401);
    let removed = request(port, "DELETE", &path, &local, Some(&token), None).await;
    assert_eq!(removed.status, 200, "{}", removed.body);
    assert_eq!(removed.json()["ui_hosts"], serde_json::json!([]));
    assert_eq!(status_at(tunnel.to_owned()).await, 403);
    let (_, listed, _) = cli(&["ui", "hosts", "list"]).await;
    assert!(
        listed.contains("answers only at 127.0.0.1 and localhost"),
        "{listed}"
    );
    child.kill().await.unwrap();
}

/// What a default Dev Tunnel forwards to the agent's `port` (issue #993): `Host` and `Origin`
/// rewritten to localhost, and its own `X-Forwarded-*` headers naming the tunnel's host.
fn default_dev_tunnel(port: u16, tunnel: &str) -> Vec<(String, String)> {
    [
        ("Origin", format!("http://localhost:{port}")),
        ("X-Forwarded-Host", tunnel.to_owned()),
        ("X-Forwarded-For", "203.0.113.7".to_owned()),
        ("X-Real-IP", "203.0.113.7".to_owned()),
        ("X-Forwarded-Proto", "https".to_owned()),
        ("X-Forwarded-Port", "443".to_owned()),
        ("X-Original-URI", "/headers?x=1".to_owned()),
        ("X-Request-ID", "4f1c2b".to_owned()),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_owned(), value))
    .collect()
}

#[tokio::test]
async fn a_dev_tunnel_that_rewrites_host_to_localhost_is_refused_with_its_fix_and_never_local() {
    let fixture = TrackerFixture::new();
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
    let tunnel = "abc123-7420.usw2.devtunnels.ms";
    let link_only = "box-7420.euw.devtunnels.ms";
    let (ok, added, error) = cli(&["ui", "hosts", "add", tunnel]).await;
    assert!(ok, "{error}");
    assert!(
        added.contains(
            "devtunnel port update <tunnel> -p 7420 --host-header unchanged --origin-header \
             unchanged"
        ),
        "{added}"
    );
    let (ok, added, error) = cli(&["ui", "hosts", "add", link_only, "--no-github-sign-in"]).await;
    assert!(ok, "{error}");
    assert!(added.contains("--host-header unchanged"), "{added}");
    let (ok, _, error) = cli(&["ui", "github-app", "Ov23liFakeClient1234"]).await;
    assert!(ok, "{error}");
    let (ok, _, error) = cli(&["connect"]).await;
    assert!(ok, "{error}");
    let integration = fixture
        .profile
        .reload()
        .unwrap()
        .integration_token()
        .unwrap()
        .unwrap();
    let (mut child, port, token) = fixture.start_ui("60").await;
    let local = format!("127.0.0.1:{port}");
    let localhost = format!("localhost:{port}");
    let send = |method: &'static str,
                path: &'static str,
                host: String,
                bearer: Option<String>,
                headers: Vec<(String, String)>| async move {
        let headers: Vec<(&str, &str)> = headers
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        request_with(port, method, path, &host, bearer.as_deref(), None, &headers).await
    };
    let fix = format!(
        "devtunnel port update <tunnel> -p {port} --host-header unchanged --origin-header \
         unchanged"
    );
    let explained = format!("This tunnel forwards the page as localhost. Run: {fix}, then reload.");

    // A default tunnel: whether its Host says localhost or 127.0.0.1, the page, the API, MCP,
    // A2A and the agent card all refuse it, the link's token and the integration token alike.
    let rewritten = default_dev_tunnel(port, tunnel);
    for host in [localhost.clone(), local.clone()] {
        let page = send("GET", "/", host.clone(), None, rewritten.clone()).await;
        assert_eq!(page.status, 403, "{host}");
        assert!(page.headers.contains("content-type: text/html"), "{host}");
        assert!(
            page.headers
                .contains("content-security-policy: default-src 'none'")
        );
        assert!(
            page.body
                .contains("<h1>This tunnel forwards the page as localhost.</h1>"),
            "{}",
            page.body
        );
        assert!(
            page.body
                .contains(&fix.replace('<', "&lt;").replace('>', "&gt;"))
        );
        let script = send("GET", "/app.js", host.clone(), None, rewritten.clone()).await;
        assert_eq!(script.status, 403);
        for (method, path) in [
            ("GET", "/api/sign-in"),
            ("GET", "/api/state"),
            ("POST", "/api/session"),
        ] {
            let api = send(
                method,
                path,
                host.clone(),
                Some(token.clone()),
                rewritten.clone(),
            )
            .await;
            assert_eq!(api.status, 403, "{path}: {}", api.body);
            assert_eq!(api.json()["error"], explained.as_str(), "{path}");
        }
        for (method, path) in [
            ("POST", "/mcp"),
            ("POST", "/a2a"),
            ("GET", "/.well-known/agent-card.json"),
        ] {
            let other = send(
                method,
                path,
                host.clone(),
                Some(integration.clone()),
                rewritten.clone(),
            )
            .await;
            assert_eq!(
                (other.status, other.body.as_str()),
                (403, "forbidden host"),
                "{path}"
            );
        }
    }

    // Forwarded without saying for which host, or for hosts that disagree: refused the same way.
    let header = |name: &str, value: &str| (name.to_owned(), value.to_owned());
    for headers in [
        vec![header("X-Forwarded-For", "203.0.113.7")],
        vec![header("X-Real-IP", "203.0.113.7")],
        vec![header("Forwarded", "for=203.0.113.7;proto=https")],
        vec![header(
            "X-Forwarded-Host",
            &format!("{tunnel}, evil.example"),
        )],
        vec![
            header("X-Forwarded-Host", tunnel),
            header("Forwarded", "host=evil.example"),
        ],
    ] {
        for host in [localhost.clone(), tunnel.to_owned()] {
            let api = send(
                "GET",
                "/api/state",
                host.clone(),
                Some(token.clone()),
                headers.clone(),
            )
            .await;
            assert_eq!(api.status, 403, "{host} {headers:?}: {}", api.body);
            let error = api.json()["error"].as_str().unwrap().to_owned();
            assert!(error.contains(&fix), "{error}");
            let card = send(
                "GET",
                "/.well-known/agent-card.json",
                host,
                None,
                headers.clone(),
            )
            .await;
            assert_eq!(card.status, 403);
        }
    }
    // Even a proxy that forwards for localhost itself is never this computer.
    let to_itself = vec![header("X-Forwarded-Host", &localhost)];
    let api = send(
        "GET",
        "/api/state",
        localhost.clone(),
        Some(token.clone()),
        to_itself,
    )
    .await;
    assert_eq!((api.status, api.body.as_str()), (403, "forbidden host"));

    // The tunnel with its headers kept: the page loads and asks for the GitHub sign-in, and
    // the link alone opens nothing; other agents' endpoints still refuse it.
    let mut kept = default_dev_tunnel(port, tunnel);
    kept[0] = header("Origin", &format!("https://{tunnel}"));
    let at_tunnel = |method: &'static str, path: &'static str, bearer: Option<String>| {
        send(method, path, tunnel.to_owned(), bearer, kept.clone())
    };
    assert_eq!(at_tunnel("GET", "/", None).await.status, 200);
    assert_eq!(
        at_tunnel("GET", "/api/sign-in", None).await.json(),
        json!({ "github": true })
    );
    assert_eq!(at_tunnel("GET", "/api/state", None).await.status, 401);
    let link = at_tunnel("GET", "/api/state", Some(token.clone())).await;
    assert_eq!(link.status, 401);
    assert!(
        link.json()["error"]
            .as_str()
            .unwrap()
            .contains("sign in with GitHub")
    );
    let session = at_tunnel("POST", "/api/session", Some(token.clone())).await;
    assert_eq!(session.status, 401);
    for (method, path) in [
        ("POST", "/mcp"),
        ("POST", "/a2a"),
        ("GET", "/.well-known/agent-card.json"),
    ] {
        let other = at_tunnel(method, path, Some(integration.clone())).await;
        assert_eq!(
            (other.status, other.body.as_str()),
            (403, "forbidden host"),
            "{path}"
        );
    }
    // At a host added with --no-github-sign-in, the link opens it, as without the tunnel.
    let mut kept = default_dev_tunnel(port, link_only);
    kept[0] = header("Origin", &format!("https://{link_only}"));
    let state = send(
        "GET",
        "/api/state",
        link_only.to_owned(),
        Some(token.clone()),
        kept,
    )
    .await;
    assert_eq!(state.status, 200, "{}", state.body);

    // A plain loopback request is this computer's, as before.
    let state = request(port, "GET", "/api/state", &local, Some(&token), None).await;
    assert_eq!(state.status, 200);
    let method = request(port, "GET", "/api/sign-in", &localhost, None, None).await;
    assert_eq!(method.json(), json!({ "github": false }));
    let card = request(
        port,
        "GET",
        "/.well-known/agent-card.json",
        &local,
        None,
        None,
    )
    .await;
    assert_eq!(card.status, 200);

    // The feed said it once for the tunnel, naming its host and never the visitor's address.
    let feed = state.json()["feed"].as_array().unwrap().clone();
    let said: Vec<&str> = feed
        .iter()
        .filter_map(|item| item["text"].as_str())
        .filter(|text| text.contains("The web UI refused a tab forwarded for"))
        .collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains(tunnel), "{}", said[0]);
    assert!(said[0].contains(&fix), "{}", said[0]);
    assert!(
        !serde_json::to_string(&feed)
            .unwrap()
            .contains("203.0.113.7"),
        "the feed named the visitor's address"
    );
    child.kill().await.unwrap();
}

/// A refused request's small body is read before the refusal is sent, so the client gets its
/// 403 even when the body comes after the head, as through a relay that passes the head on
/// first: MCP at an allowed host through a proxy, MCP through a proxy that rewrote its Host,
/// and a host that isn't allowed. Refused unread, a body that came later reset the connection
/// on Windows, and the reset dropped the 403 before the relay read it (#2977).
#[tokio::test]
async fn a_refused_request_whose_body_comes_after_its_head_still_gets_its_403() {
    let fixture = TrackerFixture::new();
    let tunnel = "abc123-7420.usw2.devtunnels.ms";
    let out = fixture
        .command(&["ui", "hosts", "add", tunnel, "--profile", "boss"])
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let (mut child, port, _) = fixture.start_ui("60").await;
    let localhost = format!("localhost:{port}");
    for (path, host, forwarded) in [
        ("/mcp", tunnel, true),
        ("/mcp", localhost.as_str(), true),
        ("/api/session", "evil.example", false),
    ] {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let mut head = format!(
            "POST {path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\n\
             Content-Length: 2\r\nConnection: close\r\n"
        );
        if forwarded {
            head += &format!("X-Forwarded-Host: {tunnel}\r\nX-Forwarded-For: 203.0.113.7\r\n");
        }
        head += "\r\n";
        stream.write_all(head.as_bytes()).await.unwrap();
        // Time for an answer that doesn't wait for the body to be sent before it comes.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let wrote = stream.write_all(b"{}").await;
        let mut answer = Vec::new();
        let read = stream.read_to_end(&mut answer).await;
        let answer = String::from_utf8_lossy(&answer);
        assert!(
            wrote.is_ok() && read.is_ok() && answer.starts_with("HTTP/1.1 403 "),
            "{path} at {host}: wrote {wrote:?}, read {read:?}: {answer:?}"
        );
    }
    child.kill().await.unwrap();
}

#[tokio::test]
async fn a_tab_at_an_allowed_host_signs_in_with_github_only_as_an_allowed_account_and_no_token_is_kept()
 {
    let fixture = TrackerFixture::new(); // The profile's own GitHub account is alice.
    let (github, github_url) = FakeGithub::start().await;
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
    let tunnel = "abc123-7420.usw2.devtunnels.ms";
    let (ok, added, error) = cli(&["ui", "hosts", "add", tunnel]).await;
    assert!(ok, "{error}");
    assert!(added.contains("signs in with GitHub"), "{added}");
    assert!(added.contains("no GitHub client ID yet"), "{added}");
    let (mut child, port, token, printed) = fixture
        .start_ui_with(&[
            ("PROOFKIN_TRACKER_SETTLE_SECS", "60"),
            ("PROOFKIN_TEST_GITHUB_URL", &github_url),
            ("PROOFKIN_TEST_GITHUB_API_URL", &github_url),
        ])
        .await;
    let local = format!("127.0.0.1:{port}");
    let mut answers = Vec::new();

    // Without a client ID nothing opens the web UI at the tunnel, and it says how to set one up.
    let method = request(port, "GET", "/api/sign-in", tunnel, None, None).await;
    assert_eq!(method.json()["github"], true);
    let setup = method.json()["error"].as_str().unwrap().to_owned();
    for part in [
        "no GitHub client ID",
        "Enable Device Flow",
        "proofkin ui github-app <CLIENT_ID> --profile boss",
        "--no-github-sign-in",
    ] {
        assert!(setup.contains(part), "{part}: {setup}");
    }
    for bearer in [None, Some(token.as_str())] {
        let refused = request(port, "GET", "/api/state", tunnel, bearer, None).await;
        assert_eq!(refused.status, 403, "{}", refused.body);
        assert_eq!(refused.json()["error"], setup.as_str());
    }
    let refused = request(port, "POST", "/api/sign-in/github", tunnel, None, None).await;
    assert_eq!(refused.status, 403);
    assert!(github.client_ids.lock().unwrap().is_empty());

    // On this computer nothing changes: the link alone, or a session made with it.
    let method = request(port, "GET", "/api/sign-in", &local, None, None).await;
    assert_eq!(method.json(), json!({ "github": false }));
    let link_session = new_ui_session(port, &token).await;
    for bearer in [&token, &link_session] {
        let state = request(port, "GET", "/api/state", &local, Some(bearer), None).await;
        assert_eq!(state.status, 200);
    }
    let refused = request(port, "POST", "/api/sign-in/github", &local, None, None).await;
    assert_eq!(refused.status, 400);

    // With a client ID, the tunnel takes a GitHub sign-in only: not the link, nor its sessions.
    let (ok, _, error) = cli(&["ui", "github-app", "Ov23liFakeClient1234"]).await;
    assert!(ok, "{error}");
    tokio::time::timeout(wait(), async {
        while request(port, "GET", "/api/sign-in", tunnel, None, None)
            .await
            .json()
            .get("error")
            .is_some()
        {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the agent took the client ID");
    for bearer in [&token, &link_session] {
        let refused = request(port, "GET", "/api/state", tunnel, Some(bearer), None).await;
        assert_eq!(refused.status, 401);
        assert!(
            refused.json()["error"]
                .as_str()
                .unwrap()
                .contains("sign in with GitHub"),
            "{}",
            refused.body
        );
    }
    let refused = request(port, "POST", "/api/session", tunnel, Some(&token), None).await;
    assert_eq!(refused.status, 401);
    assert_eq!(
        request(port, "GET", "/", tunnel, None, None).await.status,
        200
    );

    // The profile's own account gets in, after the agent polled GitHub at its interval, then
    // slower when GitHub said slow_down. The page never sees GitHub's device code.
    let (started, ended) = sign_in_with_github(port, tunnel, &github, "alice").await;
    assert_eq!(started["user_code"], "ABCD-0001");
    assert_eq!(
        started["verification_uri"],
        "https://github.com/login/device"
    );
    assert!(started.get("device_code").is_none(), "{started}");
    assert!(!started.to_string().contains("device-1"), "{started}");
    assert_eq!(ended.status, 200, "{}", ended.body);
    assert!(ended.headers.contains("cache-control: no-store"));
    assert_eq!(ended.json()["login"], "alice");
    let alice = ended.json()["session"].as_str().unwrap().to_owned();
    answers.extend([started.to_string(), ended.body.clone()]);
    let polls = github.codes.lock().unwrap()["device-1"].1.clone();
    assert_eq!(polls.len(), 3);
    assert!(
        polls[1] - polls[0] >= Duration::from_millis(950),
        "{polls:?}"
    );
    assert!(
        polls[2] - polls[1] >= Duration::from_millis(1950),
        "{polls:?}"
    );
    assert_eq!(
        *github.client_ids.lock().unwrap(),
        vec!["Ov23liFakeClient1234".to_owned()]
    );
    let state = request(port, "GET", "/api/state", tunnel, Some(&alice), None).await;
    assert_eq!(state.status, 200);
    answers.push(state.body);
    // Its session opens only the tunnel, and makes no other.
    let refused = request(port, "GET", "/api/state", &local, Some(&alice), None).await;
    assert_eq!(refused.status, 401);
    let refused = request(port, "POST", "/api/session", &local, Some(&alice), None).await;
    assert_eq!(refused.status, 401);

    // An account the owner adds gets in too; once removed, its tab is signed out.
    let (ok, _, error) = cli(&["ui", "github-users", "add", "@bob"]).await;
    assert!(ok, "{error}");
    let (ok, listed, _) = cli(&["ui", "github-users", "list"]).await;
    assert!(ok);
    assert_eq!(listed, "@alice (the profile's own)\n@bob\n");
    let (_, hosts, _) = cli(&["ui", "hosts", "list"]).await;
    assert_eq!(hosts.trim_end(), format!("{tunnel} (GitHub sign-in)"));
    let (_, ended) = sign_in_with_github(port, tunnel, &github, "bob").await;
    assert_eq!(ended.status, 200, "{}", ended.body);
    let bob = ended.json()["session"].as_str().unwrap().to_owned();
    answers.push(ended.body);
    let at_tunnel = |session: String| async move {
        request(port, "GET", "/api/state", tunnel, Some(&session), None)
            .await
            .status
    };
    assert_eq!(at_tunnel(bob.clone()).await, 200);
    let (ok, removed, error) = cli(&["ui", "github-users", "remove", "bob"]).await;
    assert!(ok, "{error}");
    assert!(removed.contains("may no longer sign in"), "{removed}");
    tokio::time::timeout(wait(), async {
        while at_tunnel(bob.clone()).await != 401 {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("bob's tab was signed out");
    assert_eq!(at_tunnel(alice.clone()).await, 200);

    // Any other account is refused and named in the feed, and the next sign-in must wait.
    let (_, ended) = sign_in_with_github(port, tunnel, &github, "mallory").await;
    assert_eq!(ended.status, 403, "{}", ended.body);
    assert!(
        ended.json()["error"]
            .as_str()
            .unwrap()
            .contains("@mallory may not use this agent's web UI"),
        "{}",
        ended.body
    );
    answers.push(ended.body);
    let again = request(port, "POST", "/api/sign-in/github", tunnel, None, None).await;
    assert_eq!(again.status, 429, "{}", again.body);
    assert!(
        again.json()["error"]
            .as_str()
            .unwrap()
            .contains("try again in")
    );
    assert_eq!(github.client_ids.lock().unwrap().len(), 3);
    let state = request(port, "GET", "/api/state", &local, Some(&token), None).await;
    let feed = state.json()["feed"].as_array().unwrap().clone();
    let said = |part: &str| {
        feed.iter()
            .find(|item| {
                item["text"]
                    .as_str()
                    .is_some_and(|text| text.contains(part))
            })
            .cloned()
    };
    let signed_in = format!("@alice signed in to the web UI with GitHub at {tunnel}");
    assert!(said(&signed_in).is_some(), "{feed:?}");
    let refusal = said("@mallory").expect("the feed names the refused account");
    assert_eq!(refusal["level"], "warn");
    let refusal = refusal["text"].as_str().unwrap();
    assert!(refusal.contains("was refused"), "{refusal}");
    assert!(
        refusal.contains("proofkin ui github-users add mallory --profile boss"),
        "{refusal}"
    );
    answers.push(state.body);

    // GitHub's tokens went to /user once each and nowhere else: no file, answer or output
    // has one.
    let tokens: Vec<String> = github
        .tokens
        .lock()
        .unwrap()
        .iter()
        .map(|(token, _)| token.clone())
        .collect();
    assert_eq!(tokens.len(), 3);
    assert_eq!(
        *github.user_auth.lock().unwrap(),
        tokens
            .iter()
            .map(|token| format!("Bearer {token}"))
            .collect::<Vec<_>>()
    );
    let mut files = Vec::new();
    let mut folders = vec![fixture.home.path().to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                files.push(path);
            }
        }
    }
    let sessions = fixture.profile.dir.join("ui-sessions.json");
    assert!(files.contains(&sessions));
    let saved = std::fs::read_to_string(&sessions).unwrap();
    assert!(saved.contains(r#""login": "alice""#), "{saved}");
    assert!(
        !saved.contains(&alice),
        "a session is saved only as its hash"
    );
    // Windows refuses to read a file another process holds locked (the running agent's
    // agent.lock): those are read once it has stopped.
    const ERROR_LOCK_VIOLATION: i32 = 33;
    let no_token = |file: &std::path::Path, bytes: &[u8]| {
        let text = String::from_utf8_lossy(bytes);
        for token in &tokens {
            assert!(
                !text.contains(token.as_str()),
                "{} has a token",
                file.display()
            );
        }
    };
    let mut locked = Vec::new();
    for file in &files {
        match std::fs::read(file) {
            Ok(bytes) => no_token(file, &bytes),
            Err(e) if cfg!(windows) && e.raw_os_error() == Some(ERROR_LOCK_VIOLATION) => {
                locked.push(file.clone());
            }
            Err(e) => panic!("{}: {e}", file.display()),
        }
    }
    for token in &tokens {
        for answer in &answers {
            assert!(!answer.contains(token), "{answer}");
        }
        assert!(!printed.lock().unwrap().contains(token));
    }

    // At the tunnel, `proofkin open` gives its address, without the link; signing out every
    // tab ends GitHub sign-ins too.
    let (ok, address, error) = cli(&["open", "--print", "--host", tunnel]).await;
    assert!(ok, "{error}");
    assert_eq!(address.trim_end(), format!("https://{tunnel}/"));
    let (ok, _, error) = cli(&["open", "--sign-out"]).await;
    assert!(ok, "{error}");
    assert_eq!(at_tunnel(alice).await, 401);
    child.kill().await.unwrap();
    for file in &locked {
        no_token(file, &std::fs::read(file).unwrap());
    }
}

#[tokio::test]
async fn a_ui_session_reconnects_after_restart_at_the_same_address_but_the_old_link_does_not() {
    let fixture = TrackerFixture::new();
    let (mut child, port, old_link) = fixture.start_ui("0").await;
    let session = new_ui_session(port, &old_link).await;
    child.kill().await.unwrap();

    let (mut child, restarted_port, link) = fixture.start_ui("0").await;
    assert_eq!(
        restarted_port, port,
        "existing tabs reconnect at the same origin"
    );
    assert!(old_link != link);
    let host = format!("127.0.0.1:{port}");
    for (token, status) in [(&old_link, 401), (&link, 200), (&session, 200)] {
        let res = request(port, "GET", "/api/state", &host, Some(token), None).await;
        assert_eq!(res.status, status);
    }
    let stale = request(port, "POST", "/api/session", &host, Some(&old_link), None).await;
    assert_eq!(stale.status, 401);

    let mut events = ui_events(port, "/api/events", &session).await;
    let chat = r#"{"text":"the tab reconnected"}"#;
    let sent = request(port, "POST", "/api/chat", &host, Some(&session), Some(chat)).await;
    assert_eq!(sent.status, 200);
    let feed = next_chat_event(&mut events, true).await;
    assert_eq!(feed["text"], "the tab reconnected");
    assert!(!feed.to_string().contains(&session));
    child.kill().await.unwrap();
}

#[tokio::test]
async fn open_sign_out_and_file_removal_revoke_live_ui_sessions() {
    let fixture = TrackerFixture::new();
    let (mut child, port, link) = fixture.start_ui("0").await;
    let host = format!("127.0.0.1:{port}");
    let path = fixture.profile.dir.join("ui-sessions.json");
    let state =
        async |token: &str| request(port, "GET", "/api/state", &host, Some(token), None).await;
    let first = new_ui_session(port, &link).await;
    let second = new_ui_session(port, &link).await;
    let mut events = ui_events(port, "/api/events", &first).await;
    assert_eq!(state(&first).await.status, 200);

    let sign_out = || async {
        let out = tokio::time::timeout(
            wait(),
            fixture
                .command(&["open", "--sign-out", "--profile", "boss"])
                .output(),
        )
        .await
        .expect("proofkin open --sign-out finished")
        .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(!stdout.contains(&first) && !stdout.contains(&second));
        stdout
    };
    assert!(sign_out().await.contains("signed out 2 tabs"));
    assert!(!path.exists());
    assert_eq!(state(&first).await.status, 401);
    assert_eq!(state(&second).await.status, 401);
    assert_eq!(state(&link).await.status, 200, "the link still works");

    let chat = r#"{"text":"after sign-out"}"#;
    let sent = request(port, "POST", "/api/chat", &host, Some(&link), Some(chat)).await;
    assert_eq!(sent.status, 200);
    tokio::time::timeout(wait(), async {
        while let Some(line) = events.next_line().await.unwrap() {
            assert!(
                !line.contains("after sign-out"),
                "revoked stream received feed data"
            );
        }
    })
    .await
    .expect("the revoked stream closed");

    let third = new_ui_session(port, &link).await;
    assert_eq!(state(&third).await.status, 200);
    std::fs::remove_file(&path).unwrap();
    assert_eq!(state(&third).await.status, 401);
    new_ui_session(port, &link).await;
    child.kill().await.unwrap();
    assert!(sign_out().await.contains("signed out 1 tab"));
    assert!(!path.exists());
}

/// The pasted link must be for this agent. The browser then exchanges it and stores the
/// session only; a rejected link leaves an existing sign-in alone (tests/link.test.cjs).
#[test]
fn the_page_exchanges_only_this_agents_link_and_stores_the_session() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/link.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the UI link and session tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A signed-out tab says so at its top, in an alert that stays in view while it scrolls and is hidden
/// until then, with the New link field and its Open button, and leaves the focus where it
/// was. The rest of the page keeps what it last showed, dimmed and inert under it, and sends
/// nothing more: api() and a run's download refuse before they fetch, the health panel's
/// refresh and the GitHub sign-in poll stop, and the event stream isn't opened again.
#[tokio::test]
async fn a_signed_out_tab_shows_the_banner_and_stops_its_requests() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, _) = solo_ui(home.path()).await;
    let host = format!("127.0.0.1:{port}");
    let page = request(port, "GET", "/", &host, None, None).await.body;
    let top = page.split("<body>").nth(1).unwrap().trim_start();
    assert!(top.starts_with(r#"<section class="session-banner""#));
    let banner = top.split("</section>").next().unwrap();
    let tag = banner.split('>').next().unwrap();
    assert!(
        tag.contains(r#"role="alert""#) && tag.ends_with(" hidden"),
        "{tag}"
    );
    for part in [
        r#"<h2 id="session-h">This tab is signed out</h2>"#,
        "Its sign-in ended: it went unused for 7 days, or every tab was signed out.",
        "Run <code>proofkin open --profile solo</code>, open the link the agent printed",
        "(it ends with #t=…), or paste it here.",
        r#"<label for="session-link">New link</label>"#,
        r#"<input type="text" id="session-link" inputmode="url""#,
        r#"placeholder="http://127.0.0.1:7420/#t=…""#,
        r#"<button type="submit" class="btn primary" id="session-open">Open</button>"#,
        r#"<p class="form-error" id="session-error" role="alert"></p>"#,
    ] {
        assert!(banner.contains(part), "{part}");
    }
    let css = request(port, "GET", "/app.css", &host, None, None)
        .await
        .body;
    let fixed = body_of(&css, ".session-banner {");
    assert!(fixed.contains("position: fixed; top: 0;"), "{fixed}");
    assert!(css.contains(".session-ended > [inert] {"));
    let app = request(port, "GET", "/app.js", &host, None, None)
        .await
        .body;
    // The page exchanges its link as it loads; requests made meanwhile wait for that.
    let sign_in = body_of(&app, "const signIn = (() => {");
    assert!(sign_in.contains("exchangeLink(link)"), "{sign_in}");
    assert!(sign_in.contains("showAuthError();"), "{sign_in}");
    assert!(body_of(&app, "async function api(path, options = {}) {").contains("await signIn;"));
    let start = body_of(&app, "async function startSession() {");
    assert!(start.find("await signIn;").unwrap() < start.find("connectEvents();").unwrap());
    assert!(
        body_of(&app, "async function openNewLink(e) {")
            .contains("await exchangeLink(link.token);")
    );
    assert!(body_of(&app, "function connectEvents() {").contains("loadState().catch("));
    let ended = body_of(&app, "function showAuthError() {");
    for part in [
        "clearInterval(opsRefresh);",
        "clearTimeout(ghFlowTimer);",
        ".inert = true;",
        r#"classList.add("session-ended")"#,
        r##"$("#session-banner").hidden = false;"##,
    ] {
        assert!(ended.contains(part), "{part}");
    }
    assert!(!ended.contains(".focus("), "the banner moves the focus");
    assert!(!ended.contains("#feed"), "the feed keeps what it showed");
    for part in [
        "opsRefresh = setInterval(",
        r##"$("#session-form").addEventListener("submit", openNewLink);"##,
    ] {
        assert!(app.contains(part), "{part}");
    }
    // Each way out asks first, and stops once the session has ended.
    let guard = regex::Regex::new(r"if \(authLost\) (throw|return)\b").unwrap();
    for (head, out) in [
        ("async function api(path, options = {}) {", "limitedFetch("),
        ("async function downloadRun(id, button) {", "limitedFetch("),
        ("function pollGhFlow() {", "setTimeout("),
        ("function connectEvents() {", "new EventSource("),
    ] {
        let body = body_of(&app, head);
        let asks = guard.find(body).expect(head).start();
        assert!(asks < body.find(out).expect(head), "{head}");
    }
    agent.shutdown().await;
}

/// The block of `script` (JavaScript or CSS) that opens with `head`, up to its `}` at the
/// start of a line.
fn body_of<'a>(script: &'a str, head: &str) -> &'a str {
    script
        .split(head)
        .nth(1)
        .and_then(|rest| rest.split("\n}").next())
        .unwrap_or_else(|| panic!("no {head}"))
}
