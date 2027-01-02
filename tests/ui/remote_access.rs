// The tests of remote access through a private Dev Tunnel: setting it up, hosting and checking
// it, its status, and its card.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

// ---------- remote access through a private Dev Tunnel (#1090) ----------

/// The boss of [`TrackerFixture`] with a fake devtunnel CLI (tests/fixtures/fake_devtunnel.cjs)
/// and a loopback stand-in for the Dev Tunnels relay, which the agent's check goes through.
struct TunnelFixture {
    agent: TrackerFixture,
    dir: std::path::PathBuf,
    devtunnel: std::path::PathBuf,
    relay: u16,
    upstream: Arc<std::sync::atomic::AtomicU16>,
    wedged: Arc<Mutex<Option<String>>>,
}

/// The agent of a [`TunnelFixture`], started.
struct TunnelUi {
    child: tokio::process::Child,
    port: u16,
    token: String,
    printed: Arc<Mutex<String>>,
}

/// How long the fake host processes may take to see stop-all, which they look for every
/// 100 ms, and exit.
const TUNNEL_HOSTS_EXIT: Duration = Duration::from_secs(10);

/// How long the agent of a [`TunnelFixture`] answers what the devtunnel CLI said before a
/// request refreshes it.
const TUNNEL_STATE_MAX_AGE_MS: &str = "500";

impl TunnelFixture {
    async fn new() -> Self {
        let agent = TrackerFixture::new();
        let home = agent.home.path().to_path_buf();
        let dir = home.join("devtunnel-state");
        std::fs::create_dir_all(&dir).unwrap();
        let script = home.join("fake-devtunnel.cjs");
        std::fs::write(&script, include_str!("../fixtures/fake_devtunnel.cjs")).unwrap();
        let devtunnel = home.join(if cfg!(windows) {
            "devtunnel.cmd"
        } else {
            "devtunnel"
        });
        let script = script.display();
        let launcher = if cfg!(windows) {
            format!("@node \"{script}\" %*\r\n")
        } else {
            format!("#!/bin/sh\nexec node '{script}' \"$@\"\n")
        };
        std::fs::write(&devtunnel, launcher).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&devtunnel, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let upstream = Arc::new(std::sync::atomic::AtomicU16::new(0));
        let wedged = Arc::new(Mutex::new(None));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let relay = listener.local_addr().unwrap().port();
        tokio::spawn(tunnel_relay(
            listener,
            dir.clone(),
            upstream.clone(),
            wedged.clone(),
        ));
        Self {
            agent,
            dir,
            devtunnel,
            relay,
            upstream,
            wedged,
        }
    }

    /// The agent with its web UI at `ui_port`, or at a port of its choosing.
    async fn start(&self, ui_port: Option<u16>) -> TunnelUi {
        let relay = format!("http://127.0.0.1:{}", self.relay);
        let port_arg = ui_port.map(|port| port.to_string());
        let args: Vec<&str> = match &port_arg {
            Some(port) => vec!["--ui-port", port],
            None => Vec::new(),
        };
        if let Some(port) = ui_port {
            self.upstream.store(port, Ordering::SeqCst);
        }
        let (child, port, token, printed) = self
            .agent
            .start_ui_args(
                &args,
                &[
                    ("PROOFKIN_DEVTUNNEL", self.devtunnel.to_str().unwrap()),
                    ("FAKE_DEVTUNNEL_DIR", self.dir.to_str().unwrap()),
                    ("PROOFKIN_TEST_TUNNEL_RELAY", &relay),
                    // What the devtunnel CLI said goes stale soon, so tests needn't wait for it.
                    ("PROOFKIN_TEST_STATE_MAX_AGE_MS", TUNNEL_STATE_MAX_AGE_MS),
                ],
            )
            .await;
        self.upstream.store(port, Ordering::SeqCst);
        TunnelUi {
            child,
            port,
            token,
            printed,
        }
    }

    /// Runs `proofkin ARGS --profile boss`: whether it succeeded, and what it printed.
    async fn cli(&self, args: &[&str]) -> (bool, String, String) {
        let args = [args, &["--profile", "boss"]].concat();
        let out = tokio::time::timeout(wait(), self.agent.command(&args).output())
            .await
            .expect("the command finished")
            .unwrap();
        (
            out.status.success(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        )
    }

    /// The devtunnel commands run so far, each as its arguments.
    fn calls(&self) -> Vec<Vec<String>> {
        std::fs::read_to_string(self.dir.join("calls.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// The tunnels the fake CLI has, made and not deleted, with their ports' options.
    fn tunnels(&self) -> Value {
        std::fs::read_to_string(self.dir.join("tunnels.json"))
            .map(|text| serde_json::from_str::<Value>(&text).unwrap()["tunnels"].clone())
            .unwrap_or_else(|_| json!({}))
    }

    /// The tunnel IDs of the host processes started so far.
    fn hosted(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("hosts.log"))
            .unwrap_or_default()
            .lines()
            .map(|line| line.split(' ').next().unwrap().to_owned())
            .collect()
    }

    /// The PIDs of the host processes started so far that still run this fixture's fake
    /// devtunnel: another process can get the PID of a host that ended.
    fn running_hosts(&self, system: &mut System) -> Vec<Pid> {
        let pids: Vec<Pid> = std::fs::read_to_string(self.dir.join("hosts.log"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.split_once(' ')?.1.parse().ok())
            .map(Pid::from_u32)
            .collect();
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&pids),
            true,
            ProcessRefreshKind::nothing()
                .without_tasks()
                .with_cmd(UpdateKind::Always),
        );
        let script = self.agent.home.path().join("fake-devtunnel.cjs");
        pids.into_iter()
            .filter(|pid| {
                system.process(*pid).is_some_and(|host| {
                    !matches!(host.status(), ProcessStatus::Zombie | ProcessStatus::Dead)
                        && host.cmd().iter().any(|arg| script == *arg)
                })
            })
            .collect()
    }

    /// Waits for the host processes to exit after stop-all is written, and kills those still
    /// running after [`TUNNEL_HOSTS_EXIT`]: their PIDs.
    fn wait_for_hosts_to_exit(&self) -> Vec<Pid> {
        let Ok(mut system) = System::new() else {
            return Vec::new();
        };
        let deadline = std::time::Instant::now() + TUNNEL_HOSTS_EXIT;
        let mut running = self.running_hosts(&mut system);
        while !running.is_empty() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
            running = self.running_hosts(&mut system);
        }
        for pid in &running {
            if let Some(host) = system.process(*pid) {
                host.kill();
            }
        }
        running
    }

    /// Ends the fake host processes left running, as when the agent is killed.
    fn end_hosts(&self) {
        let stop = self.dir.join("stop-all");
        std::fs::write(&stop, "").unwrap();
        let killed = self.wait_for_hosts_to_exit();
        assert!(
            killed.is_empty(),
            "the fake devtunnel hosts {killed:?} didn't see stop-all within {TUNNEL_HOSTS_EXIT:?}"
        );
        std::fs::remove_file(&stop).unwrap();
    }
}

impl Drop for TunnelFixture {
    fn drop(&mut self) {
        // The hosts must see stop-all before the fixture's folder goes, and stop-all with it. On
        // Windows a host is cmd.exe's child, so it outlives a killed agent: it would run on to
        // its 10-minute limit, holding the agent's output pipes, which the test's runtime waits
        // for as it shuts down (#2048).
        let _ = std::fs::write(self.dir.join("stop-all"), "");
        let killed = self.wait_for_hosts_to_exit();
        assert!(
            killed.is_empty() || std::thread::panicking(),
            "the fake devtunnel hosts {killed:?} didn't see stop-all within {TUNNEL_HOSTS_EXIT:?}"
        );
    }
}

impl TunnelUi {
    async fn call(&self, method: &str, path: &str) -> Response {
        let host = format!("127.0.0.1:{}", self.port);
        request(self.port, method, path, &host, Some(&self.token), None).await
    }

    /// `METHOD PATH` of the web UI's API, which must succeed: what it answered.
    async fn tunnel(&self, method: &str, path: &str) -> Value {
        let res = self.call(method, path).await;
        assert_eq!(res.status, 200, "{method} {path}: {}", res.body);
        res.json()
    }

    /// The remote access status once `done` holds for it.
    async fn status_until(&self, what: &str, done: impl Fn(&Value) -> bool) -> Value {
        let deadline = tokio::time::Instant::now() + wait();
        loop {
            let status = self.tunnel("GET", "/api/tunnel").await;
            if done(&status) {
                return status;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "waiting for {what}: {status:#}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// The texts of the feed's items.
    async fn feed(&self) -> Vec<String> {
        self.tunnel("GET", "/api/state").await["feed"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["text"].as_str().unwrap_or_default().to_owned())
            .collect()
    }

    /// The host fake tunnel `n` forwards this web UI's port at.
    fn host_of(&self, n: u32) -> String {
        format!("fake-{n}-{}.test.devtunnels.ms", self.port)
    }
}

/// The check's parts, by name, and whether each passed.
fn check_parts(status: &Value) -> Vec<(String, bool)> {
    status["check"]["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|part| {
            (
                part["name"].as_str().unwrap().to_owned(),
                part["ok"] == json!(true),
            )
        })
        .collect()
}

/// A loopback stand-in for the Dev Tunnels relay. It lets a request through only with the
/// connect token of a tunnel the fake CLI still has, at that tunnel's host (otherwise it sends
/// it to a sign-in, as the relay does), and passes it on to the web UI as `devtunnel host`
/// does: Host unchanged, with the X-Forwarded headers. At the `wedged` host a live stream gets
/// no answer, as when the relay wedged the port (#1080).
async fn tunnel_relay(
    listener: tokio::net::TcpListener,
    dir: std::path::PathBuf,
    upstream: Arc<std::sync::atomic::AtomicU16>,
    wedged: Arc<Mutex<Option<String>>>,
) {
    while let Ok((client, _)) = listener.accept().await {
        let (dir, upstream, wedged) = (dir.clone(), upstream.clone(), wedged.clone());
        tokio::spawn(async move {
            let _ = relay_one(client, &dir, &upstream, &wedged).await;
        });
    }
}

async fn relay_one(
    mut client: TcpStream,
    dir: &std::path::Path,
    upstream: &std::sync::atomic::AtomicU16,
    wedged: &Mutex<Option<String>>,
) -> std::io::Result<()> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if client.read(&mut byte).await? == 0 {
            return Ok(());
        }
        head.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    let mut lines = head.split("\r\n").filter(|line| !line.is_empty());
    let first = lines.next().unwrap_or_default().to_owned();
    let path = first.split(' ').nth(1).unwrap_or_default().to_owned();
    let (mut host, mut auth, mut kept) = (String::new(), String::new(), Vec::new());
    for line in lines {
        let (name, value) = line.split_once(':').unwrap_or((line, ""));
        match name.trim().to_ascii_lowercase().as_str() {
            "x-tunnel-authorization" => auth = value.trim().to_owned(),
            "x-tunnel-skip-antiphishing-page" => {}
            name => {
                if name == "host" {
                    host = value.trim().to_owned();
                }
                kept.push(line.to_owned());
            }
        }
    }
    let tunnels: Value = std::fs::read_to_string(dir.join("tunnels.json"))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let allowed = auth
        .strip_prefix("tunnel fake-connect-token-")
        .is_some_and(|id| {
            let name = id.split('.').next().unwrap_or_default();
            tunnels["tunnels"].get(id).is_some() && host.starts_with(&format!("{name}-"))
        });
    if !allowed {
        client
            .write_all(
                b"HTTP/1.1 302 Found\r\nLocation: https://login.microsoftonline.com/\r\n\
                  Content-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await?;
        return Ok(());
    }
    let held = wedged.lock().unwrap().as_deref() == Some(host.as_str());
    if held && path.starts_with("/api/events") {
        tokio::time::sleep(Duration::from_secs(60)).await;
        return Ok(());
    }
    let port = loop {
        match upstream.load(Ordering::SeqCst) {
            0 => tokio::time::sleep(Duration::from_millis(50)).await,
            port => break port,
        }
    };
    let mut server = TcpStream::connect(("127.0.0.1", port)).await?;
    let mut out = format!("{first}\r\n");
    for line in kept {
        out += &format!("{line}\r\n");
    }
    out += &format!(
        "X-Forwarded-Host: {host}\r\nX-Forwarded-Proto: https\r\nX-Forwarded-For: 203.0.113.9\r\n\r\n"
    );
    // The body follows the head through the pipe, as a real relay can send it: the web UI
    // reads a refused request's small body before its 403, so the refusal isn't lost (#2977).
    server.write_all(out.as_bytes()).await?;
    tokio::io::copy_bidirectional(&mut client, &mut server).await?;
    Ok(())
}

/// Set up first says what the profile still needs (a GitHub app) and makes nothing; then it
/// makes a private tunnel (created without --allow-anonymous) whose one port forwards the web
/// UI's port over HTTP with Host and Origin unchanged, and allows its host with a GitHub
/// sign-in, without hosting it yet. A second Set up is refused, and a devtunnel CLI that isn't
/// signed in stops Start with the command that signs in (#1090).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tunnel_setup_makes_a_private_tunnel_whose_port_keeps_host_and_origin_and_adds_its_host() {
    let fixture = TunnelFixture::new().await;
    let mut ui = fixture.start(None).await;
    let status = ui
        .status_until("what the devtunnel CLI says", |s| {
            !s["state_at_ms"].is_null()
        })
        .await;
    assert_eq!(status["ready"], "ready", "{status:#}");
    assert_eq!(status["login"], "alice");
    assert_eq!(status["tunnel"], Value::Null);
    let missing = status["missing"].to_string();
    assert!(
        missing.contains("proofkin ui github-app <CLIENT-ID> --profile boss"),
        "{missing}"
    );
    let refused = ui.call("POST", "/api/tunnel/setup").await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    let error = refused.json()["error"].as_str().unwrap().to_owned();
    assert!(
        error.starts_with("Set up needs first: A GitHub app"),
        "{error}"
    );
    assert!(error.contains("proofkin ui github-app"), "{error}");
    assert!(fixture.calls().iter().all(|call| call[0] != "create"));

    let (ok, _, error) = fixture
        .cli(&["ui", "github-app", "Ov23liFakeClient1234"])
        .await;
    assert!(ok, "{error}");
    assert_eq!(ui.tunnel("GET", "/api/tunnel").await["missing"], json!([]));
    let set_up = ui.tunnel("POST", "/api/tunnel/setup").await;
    let host = ui.host_of(1);
    assert_eq!(
        set_up["tunnel"],
        json!({
            "id": "fake-1.test",
            "host": host,
            "url": format!("https://{host}/"),
            "port": ui.port,
            "on": false,
            "host_allowed": true,
        })
    );
    assert_eq!(set_up["hosted"], false);
    // Private: made without --allow-anonymous; its one port forwards the web UI's port.
    let port = ui.port.to_string();
    let tunnels = fixture.tunnels();
    assert_eq!(tunnels["fake-1.test"]["create"], json!([]));
    assert_eq!(
        tunnels["fake-1.test"]["ports"],
        json!([{
            "port": ui.port,
            "options": ["-p", port, "--protocol", "http", "--host-header", "unchanged",
                "--origin-header", "unchanged"],
        }])
    );
    assert!(
        fixture
            .calls()
            .iter()
            .flatten()
            .all(|arg| !arg.contains("anonymous") && arg != "-a"),
        "{:?}",
        fixture.calls()
    );
    assert!(fixture.hosted().is_empty(), "Set up doesn't host it");
    // Its host is allowed with a GitHub sign-in: the link alone doesn't open the web UI there.
    let state = ui.tunnel("GET", "/api/state").await;
    assert_eq!(state["me"]["ui_hosts"], json!([host]));
    assert_eq!(state["me"]["ui_hosts_link_only"], json!([]));
    let there = request(ui.port, "GET", "/api/state", &host, Some(&ui.token), None).await;
    assert_eq!(there.status, 401, "{}", there.body);
    assert_eq!(there.json()["github"], true);
    let saved = fixture
        .agent
        .profile
        .reload()
        .unwrap()
        .config
        .ui_tunnel
        .unwrap();
    assert_eq!(
        (saved.id.as_str(), saved.host.as_str(), saved.port, saved.on),
        ("fake-1.test", host.as_str(), ui.port, false)
    );
    assert!(
        ui.feed()
            .await
            .iter()
            .any(|text| text.contains("Remote access: set up the private Dev Tunnel fake-1.test")),
    );

    let again = ui.call("POST", "/api/tunnel/setup").await;
    assert_eq!(again.status, 409, "{}", again.body);
    assert_eq!(fixture.tunnels().as_object().unwrap().len(), 1);

    std::fs::write(fixture.dir.join("signed-out"), "").unwrap();
    let status = ui
        .status_until("the CLI signed out", |s| s["ready"] == "signed-out")
        .await;
    assert_eq!(status["sign_in"], "devtunnel user login -g");
    let refused = ui.call("POST", "/api/tunnel/start").await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    let error = refused.json()["error"].as_str().unwrap().to_owned();
    assert!(error.contains("devtunnel user login -g"), "{error}");
    assert!(fixture.hosted().is_empty());
    ui.child.kill().await.unwrap();
}

/// Start hosts the tunnel as a child process and checks it end to end through the relay with
/// a connect token: the page loads, the API asks for a sign-in, MCP is refused, and a live
/// stream opens and carries an event. The host process's output goes to the profile's log; a
/// host process that crashes starts again; the token is never saved or printed, and the
/// check's session ends with it. A tunnel left on is hosted and checked again when the agent
/// starts; Stop ends hosting (#1090).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_started_tunnel_is_hosted_checked_end_to_end_and_restarted_after_a_crash() {
    let fixture = TunnelFixture::new().await;
    let (ok, _, error) = fixture
        .cli(&["ui", "github-app", "Ov23liFakeClient1234"])
        .await;
    assert!(ok, "{error}");
    let ui_port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut ui = fixture.start(Some(ui_port)).await;
    let host = ui.host_of(1);
    ui.tunnel("POST", "/api/tunnel/setup").await;
    let started = ui.tunnel("POST", "/api/tunnel/start").await;
    assert_eq!(started["tunnel"]["on"], true);
    assert_eq!(started["hosted"], true);
    assert_eq!(started["hosting"]["running"], true, "{started:#}");
    assert_eq!(fixture.hosted(), ["fake-1.test"]);
    assert_eq!(
        check_parts(&started),
        [
            ("page".to_owned(), true),
            ("sign-in".to_owned(), true),
            ("mcp".to_owned(), true),
            ("stream".to_owned(), true),
        ],
        "{started:#}"
    );
    assert_eq!(started["check"]["ok"], true);
    assert_eq!(started["check"]["wedged"], false);
    assert!(started["check"]["at_ms"].as_u64().unwrap() > 0);
    let token_call: Vec<String> = ["token", "fake-1.test", "--scopes", "connect"]
        .map(String::from)
        .to_vec();
    assert!(fixture.calls().contains(&token_call));
    assert!(
        ui.feed()
            .await
            .iter()
            .any(|text| text.contains(&format!("https://{host}/ passed its check"))),
    );
    // The host process's output is in the profile's log.
    let log = fixture.agent.profile.dir.join("devtunnel-host.log");
    let logged = std::fs::read_to_string(&log).unwrap();
    assert!(
        logged.contains("Ready to accept connections for tunnel: fake-1.test"),
        "{logged}"
    );
    assert_eq!(started["log"], log.display().to_string());

    // It crashes: it starts again, after a wait, and says so.
    std::fs::write(fixture.dir.join("crash-fake-1.test"), "").unwrap();
    let stopped = ui
        .status_until("the crash", |s| s["hosting"]["restarts"] == 1)
        .await;
    assert_eq!(stopped["hosted"], true);
    let restarted = ui
        .status_until("the restart", |s| s["hosting"]["running"] == true)
        .await;
    assert_eq!(restarted["hosting"]["restarts"], 1);
    let deadline = tokio::time::Instant::now() + wait();
    while fixture.hosted().len() < 2 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(fixture.hosted(), ["fake-1.test", "fake-1.test"]);
    assert!(
        ui.feed()
            .await
            .iter()
            .any(|text| text.contains("the Dev Tunnel fake-1.test stopped on its own")),
    );
    let logged = std::fs::read_to_string(&log).unwrap();
    assert!(
        logged.contains("Error: the relay closed the connection"),
        "{logged}"
    );
    assert_eq!(
        logged.matches("--- devtunnel host fake-1.test").count(),
        2,
        "{logged}"
    );
    let checked = ui.tunnel("POST", "/api/tunnel/check").await;
    assert_eq!(checked["check"]["ok"], true, "{checked:#}");

    // The connect token is kept nowhere: no file, no output. The check's sessions are gone.
    let mut files = vec![fixture.agent.home.path().to_path_buf()];
    while let Some(path) = files.pop() {
        if path.is_dir() {
            files.extend(std::fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
        } else if let Ok(bytes) = std::fs::read(&path) {
            let text = String::from_utf8_lossy(&bytes);
            assert!(
                !text.contains("fake-connect-token-fake-1.test"),
                "{} has the token",
                path.display()
            );
        }
    }
    assert!(!ui.printed.lock().unwrap().contains("fake-connect-token"));
    let sessions = std::fs::read_to_string(fixture.agent.profile.dir.join("ui-sessions.json"))
        .unwrap_or_default();
    assert!(!sessions.contains(&host), "{sessions}");

    // Killed with the tunnel on, the agent hosts it again when it starts, and checks it.
    ui.child.kill().await.unwrap();
    fixture.end_hosts();
    let mut ui = fixture.start(Some(ui_port)).await;
    let resumed = ui
        .status_until("the tunnel hosted again", |s| s["check"]["ok"] == true)
        .await;
    assert_eq!(resumed["hosted"], true);
    assert_eq!(fixture.hosted().len(), 3);
    assert!(
        ui.feed()
            .await
            .iter()
            .any(|text| text.contains(&format!("hosting the Dev Tunnel at https://{host}/ again"))),
    );

    let stopped = ui.tunnel("POST", "/api/tunnel/stop").await;
    assert_eq!(stopped["hosted"], false);
    assert_eq!(stopped["tunnel"]["on"], false);
    let saved = fixture.agent.profile.reload().unwrap().config.ui_tunnel;
    assert!(!saved.unwrap().on);
    ui.child.kill().await.unwrap();
}

/// When the relay wedged the tunnel's port, the check passes the page, the sign-in and MCP but
/// not the live stream, and says so: Replace is offered. `proofkin ui tunnel replace` asks for
/// --yes, naming what it deletes. Replace makes a new private tunnel, moves the web UI to its
/// host (the old one is refused), deletes the old tunnel, and hosts and checks the new one
/// (#1080, #1090).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tunnel_whose_live_stream_is_wedged_is_replaced_by_a_new_one_and_deleted() {
    let fixture = TunnelFixture::new().await;
    let (ok, _, error) = fixture
        .cli(&["ui", "github-app", "Ov23liFakeClient1234"])
        .await;
    assert!(ok, "{error}");
    let mut ui = fixture.start(None).await;
    let (old, new) = (ui.host_of(1), ui.host_of(2));
    ui.tunnel("POST", "/api/tunnel/setup").await;
    let started = ui.tunnel("POST", "/api/tunnel/start").await;
    assert_eq!(started["check"]["ok"], true, "{started:#}");

    *fixture.wedged.lock().unwrap() = Some(old.clone());
    let wedged = ui.tunnel("POST", "/api/tunnel/check").await;
    assert_eq!(
        check_parts(&wedged),
        [
            ("page".to_owned(), true),
            ("sign-in".to_owned(), true),
            ("mcp".to_owned(), true),
            ("stream".to_owned(), false),
        ],
        "{wedged:#}"
    );
    assert_eq!(wedged["check"]["ok"], false);
    assert_eq!(wedged["check"]["wedged"], true);
    let detail = wedged["check"]["parts"][3]["detail"].as_str().unwrap();
    assert!(
        detail.contains("wedged the tunnel's port (#1080)"),
        "{detail}"
    );
    assert!(
        ui.feed()
            .await
            .iter()
            .any(|text| text.contains("the relay wedged its port (#1080)")),
    );

    let (ok, _, error) = fixture.cli(&["ui", "tunnel", "replace"]).await;
    assert!(!ok);
    assert!(
        error.contains(&format!(
            "this deletes the Dev Tunnel fake-1.test, and the web UI stops answering at {old}"
        )),
        "{error}"
    );
    assert!(error.contains("--yes"), "{error}");
    assert!(fixture.tunnels().get("fake-1.test").is_some());

    let replaced = ui.tunnel("POST", "/api/tunnel/replace").await;
    assert_eq!(replaced["replaced"]["old_id"], "fake-1.test");
    assert_eq!(replaced["replaced"]["old_host"], old);
    assert_eq!(replaced["replaced"]["url"], format!("https://{new}/"));
    assert_eq!(replaced["replaced"]["warnings"], json!([]));
    assert_eq!(replaced["tunnel"]["id"], "fake-2.test");
    assert_eq!(replaced["tunnel"]["host"], new);
    assert_eq!(replaced["tunnel"]["on"], true);
    assert_eq!(replaced["hosted"], true);
    assert_eq!(replaced["check"]["ok"], true, "{replaced:#}");
    assert_eq!(replaced["check"]["id"], "fake-2.test");
    // The old tunnel is deleted; the new one is private, with the same port options.
    let delete_call: Vec<String> = ["delete", "fake-1.test", "-f"].map(String::from).to_vec();
    assert!(fixture.calls().contains(&delete_call));
    let tunnels = fixture.tunnels();
    assert_eq!(
        tunnels.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["fake-2.test"]
    );
    assert_eq!(tunnels["fake-2.test"]["create"], json!([]));
    assert_eq!(
        tunnels["fake-2.test"]["ports"][0]["options"],
        json!([
            "-p",
            ui.port.to_string(),
            "--protocol",
            "http",
            "--host-header",
            "unchanged",
            "--origin-header",
            "unchanged"
        ])
    );
    assert_eq!(fixture.hosted(), ["fake-1.test", "fake-2.test"]);
    // The web UI answers at the new host alone.
    let state = ui.tunnel("GET", "/api/state").await;
    assert_eq!(state["me"]["ui_hosts"], json!([new]));
    let gone = request(ui.port, "GET", "/", &old, None, None).await;
    assert_eq!(gone.status, 403);
    let page = request(ui.port, "GET", "/", &new, None, None).await;
    assert_eq!(page.status, 200);
    assert!(
        ui.feed()
            .await
            .iter()
            .any(|text| text.contains("replaced the Dev Tunnel fake-1.test with fake-2.test")),
    );
    // The fixture sees the host the killed agent leaves, so end_hosts and its drop wait for it
    // instead of passing at once (#2048).
    let Ok(mut system) = System::new() else {
        panic!("can't list the processes");
    };
    assert!(!fixture.running_hosts(&mut system).is_empty());
    ui.child.kill().await.unwrap();
    fixture.end_hosts();
}

/// `proofkin ui tunnel` does what the card does through the running agent: status, setup,
/// start (with its check), check, stop, and remove, which asks for --yes and then stops the
/// tunnel, removes its host and deletes it. Without a running agent it says how to start one
/// (#1090).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn proofkin_ui_tunnel_sets_up_starts_checks_and_removes_the_tunnel_from_the_command_line() {
    let fixture = TunnelFixture::new().await;
    let (ok, _, error) = fixture.cli(&["ui", "tunnel", "status"]).await;
    assert!(!ok);
    assert!(
        error.contains("has no running agent with a web UI on this computer"),
        "{error}"
    );
    let (ok, _, error) = fixture
        .cli(&["ui", "github-app", "Ov23liFakeClient1234"])
        .await;
    assert!(ok, "{error}");
    let mut ui = fixture.start(None).await;
    let host = ui.host_of(1);

    let (ok, out, error) = fixture.cli(&["ui", "tunnel", "status"]).await;
    assert!(ok, "{error}");
    assert!(
        out.contains("devtunnel CLI: ready, signed in as alice"),
        "{out}"
    );
    assert!(out.contains("No Dev Tunnel set up"), "{out}");
    let (ok, out, error) = fixture.cli(&["ui", "tunnel", "setup"]).await;
    assert!(ok, "{error}");
    assert!(
        out.contains(&format!("Dev Tunnel fake-1.test at https://{host}/")),
        "{out}"
    );
    assert!(out.contains("Not hosted"), "{out}");
    let (ok, out, error) = fixture.cli(&["ui", "tunnel", "start"]).await;
    assert!(ok, "{error}");
    assert!(out.contains("Hosted: running since"), "{out}");
    assert!(out.contains(": passed"), "{out}");
    assert!(out.contains("A live stream carries an event"), "{out}");
    let (ok, out, error) = fixture.cli(&["ui", "tunnel", "check"]).await;
    assert!(ok, "{error}");
    assert!(out.contains(": passed"), "{out}");
    let (ok, out, error) = fixture.cli(&["ui", "tunnel", "stop"]).await;
    assert!(ok, "{error}");
    assert!(out.contains("Not hosted"), "{out}");

    let (ok, _, error) = fixture.cli(&["ui", "tunnel", "remove"]).await;
    assert!(!ok);
    assert!(
        error.contains(&format!(
            "this deletes the Dev Tunnel fake-1.test, and the web UI stops answering at {host}"
        )),
        "{error}"
    );
    assert!(fixture.tunnels().get("fake-1.test").is_some());
    let (ok, out, error) = fixture.cli(&["ui", "tunnel", "remove", "--yes"]).await;
    assert!(ok, "{error}");
    assert!(
        out.contains("Removed the Dev Tunnel and its host."),
        "{out}"
    );
    assert!(out.contains("No Dev Tunnel set up"), "{out}");
    assert_eq!(fixture.tunnels(), json!({}));
    let delete_call: Vec<String> = ["delete", "fake-1.test", "-f"].map(String::from).to_vec();
    assert!(fixture.calls().contains(&delete_call));
    let profile = fixture.agent.profile.reload().unwrap();
    assert!(profile.config.ui_tunnel.is_none());
    assert!(profile.config.ui_hosts.is_empty());
    let gone = request(ui.port, "GET", "/", &host, None, None).await;
    assert_eq!(gone.status, 403);
    ui.child.kill().await.unwrap();
}

/// Every remote access action answers only this computer: through an allowed host, even with
/// the agent's link, each is refused (and says where to use it) before any devtunnel command
/// runs, as is one a proxy forwarded to 127.0.0.1; without a sign-in nothing opens at all
/// (#1090).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_remote_access_action_is_refused_through_an_allowed_host() {
    let fixture = TunnelFixture::new().await;
    let link_only = "relay.example.test";
    let (ok, _, error) = fixture
        .cli(&["ui", "hosts", "add", link_only, "--no-github-sign-in"])
        .await;
    assert!(ok, "{error}");
    let mut ui = fixture.start(None).await;
    let local = format!("127.0.0.1:{}", ui.port);
    for (method, path) in [
        ("GET", "/api/tunnel"),
        ("POST", "/api/tunnel/setup"),
        ("POST", "/api/tunnel/start"),
        ("POST", "/api/tunnel/stop"),
        ("POST", "/api/tunnel/check"),
        ("POST", "/api/tunnel/replace"),
        ("DELETE", "/api/tunnel"),
    ] {
        let through = request(ui.port, method, path, link_only, Some(&ui.token), None).await;
        assert_eq!(through.status, 403, "{method} {path}: {}", through.body);
        let said = through.json();
        assert_eq!(said["remote"], true);
        assert!(
            said["error"]
                .as_str()
                .unwrap()
                .contains("only on this computer"),
            "{said}"
        );
        let anonymous = request(ui.port, method, path, link_only, None, None).await;
        assert_eq!(anonymous.status, 401, "{method} {path}");
        let proxied = request_with(
            ui.port,
            method,
            path,
            &local,
            Some(&ui.token),
            None,
            &[("X-Forwarded-For", "203.0.113.9")],
        )
        .await;
        assert_eq!(proxied.status, 403, "{method} {path}");
    }
    assert!(fixture.calls().is_empty(), "{:?}", fixture.calls());
    let saved = fixture.agent.profile.reload().unwrap().config.ui_tunnel;
    assert!(saved.is_none());
    // At 127.0.0.1 with the link it answers.
    ui.status_until("the CLI ready", |s| s["ready"] == "ready")
        .await;
    ui.child.kill().await.unwrap();
}

/// `GET /api/tunnel` answers within 100 ms from what the devtunnel CLI said last, with when it
/// said it and whether a refresh runs. Once that has gone stale a request starts one refresh in
/// the background, however many ask meanwhile, and its new state replaces the old; Check again
/// (`?refresh=1`) starts one at once (#3180).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_tunnel_status_answers_at_once_from_its_last_state_and_refreshes_it_in_the_background()
{
    let _timed = TIMED.lock().await;
    let fixture = TunnelFixture::new().await;
    let mut ui = fixture.start(None).await;
    let user_shows = || {
        fixture
            .calls()
            .iter()
            .filter(|call| call[..] == ["user", "show"])
            .count()
    };
    let first = ui
        .status_until("the first state", |s| !s["state_at_ms"].is_null())
        .await;
    assert_eq!(first["ready"], "ready", "{first:#}");
    assert_eq!(first["state_refreshing"], false);
    let at = first["state_at_ms"].as_u64().unwrap();
    assert_eq!(user_shows(), 1);

    std::fs::write(fixture.dir.join("slow-user-show"), "2000").unwrap();
    std::fs::write(fixture.dir.join("signed-out"), "").unwrap();
    let max_age: u64 = TUNNEL_STATE_MAX_AGE_MS.parse().unwrap();
    tokio::time::sleep(Duration::from_millis(max_age + 100)).await;
    // The fastest of a few, so a busy test machine's pause alone doesn't fail it: nextest runs
    // other tests in processes of their own, which TIMED doesn't hold. An answer that waited
    // for the CLI would have its new state.
    let mut fastest = Duration::MAX;
    for _ in 0..5 {
        let asked = std::time::Instant::now();
        let stale = ui.tunnel("GET", "/api/tunnel").await;
        fastest = fastest.min(asked.elapsed());
        assert_eq!(stale["ready"], "ready", "the last state: {stale:#}");
        assert_eq!(stale["login"], "alice");
        assert_eq!(stale["state_at_ms"], at);
        assert_eq!(stale["state_refreshing"], true);
    }
    assert!(fastest < FAST_ANSWER, "took {fastest:?}");
    let refreshed = ui
        .status_until("the refresh", |s| s["ready"] == "signed-out")
        .await;
    assert!(
        refreshed["state_at_ms"].as_u64().unwrap() > at,
        "{refreshed:#}"
    );
    assert_eq!(refreshed["state_refreshing"], false);
    assert_eq!(user_shows(), 2, "one refresh at a time");

    std::fs::remove_file(fixture.dir.join("signed-out")).unwrap();
    let again = ui.tunnel("GET", "/api/tunnel?refresh=1").await;
    assert_eq!(again["state_refreshing"], true);
    assert_eq!(again["ready"], "signed-out");
    ui.status_until("Check again", |s| s["ready"] == "ready")
        .await;
    ui.child.kill().await.unwrap();
}

/// The Remote access card on the Settings page shows each state: not installed and not signed
/// in (with the commands that fix it), ready (Set up, or what it needs first), running and
/// healthy with its last check, and wedged with Replace offered; Replace and Remove ask first,
/// naming the tunnel and host they delete; through a tunnel host it offers nothing
/// (tests/tunnel.test.cjs, run in node).
#[test]
fn the_remote_access_card_shows_each_state_and_offers_replace_for_a_wedged_tunnel() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/tunnel.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the remote access card tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}
