// The tests of people and what their agents may do here: machine invites, refused and ignored
// peers, the allowlist and its grants, the names shown, and the reviews and approvals done for
// others.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

async fn invite_page(profile: &Profile) -> ChatPage {
    let mut config = AgentConfig::new(&profile.name, profile.identity().unwrap());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.owner = profile.config.owner.clone();
    let (agent, events, activity) = if config.owner.is_none() {
        let (acceptor, activity) = invite::Acceptor::new(profile.clone());
        let (agent, events) = Agent::bind_with_invites(config, acceptor).await.unwrap();
        (agent, events, Some(activity))
    } else {
        let (agent, events) = Agent::bind(config).await.unwrap();
        (agent, events, None)
    };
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
    let server = ui::start_with_invites(
        agent.clone(),
        events,
        info,
        None,
        "127.0.0.1:0".parse().unwrap(),
        activity,
    )
    .await
    .unwrap();
    let (address, token) = server.url.split_once("/#t=").unwrap();
    let port = address.rsplit_once(':').unwrap().1;
    ChatPage {
        agent,
        port: port.parse().unwrap(),
        host: format!("127.0.0.1:{port}"),
        token: token.to_owned(),
    }
}

async fn redeem_machine_invite(endpoint: &Endpoint, invite: &Invite) -> Vec<u8> {
    tokio::time::timeout(wait(), async {
        let conn = endpoint
            .connect(invite.boss.addr.clone(), invite::ALPN)
            .await
            .unwrap();
        let (mut send, mut recv) = conn.open_bi().await.unwrap();
        send.write_all(invite.secret()).await.unwrap();
        send.finish().unwrap();
        let reply = recv.read_to_end(1).await.unwrap();
        let _ = conn.closed().await;
        reply
    })
    .await
    .expect("invite exchange completed")
}

async fn open_machine_invites(port: u16, token: &str) -> Value {
    let open = call_ui(port, Some(token), "GET", "/api/invites", Value::Null).await;
    assert_eq!(open.status, 200, "{}", open.body);
    open.json()
}

#[tokio::test]
async fn a_machine_invite_code_is_returned_once_and_never_in_state_or_activity() {
    // The CLI fixture keeps the signing key in its temporary profile.
    let fixture = TrackerFixture::new();
    let (mut child, port, auth) = fixture.start_ui("0").await;
    let call = |method, path, body| call_ui(port, Some(&auth), method, path, body);
    let mut events = ui_events(port, "/api/events", &auth).await;
    let setup = json!({
        "name": "laptop", "shares": ["shop=acme/shop", "notes"],
        "checks": ["test=npm test", "smoke=echo status=ready"],
        "model": "gpt-5.4", "effort": "high", "expires": "30m"
    });
    let issued_at = Utc::now().timestamp();
    let created = call("POST", "/api/invites", setup.clone()).await;
    assert_eq!(created.status, 200, "{}", created.body);
    assert!(created.headers.contains("cache-control: no-store"));
    let body = created.json();
    let code = body["code"].as_str().unwrap();
    let invite = Invite::parse(code).unwrap();
    assert_eq!(invite.boss.name, fixture.profile.name);
    assert_eq!(invite.name, "laptop");
    let valid_until = issued_at + 1800..=Utc::now().timestamp() + 1800;
    assert!(valid_until.contains(&invite.expires_at));
    assert_eq!(
        serde_json::to_value(&invite.setup).unwrap(),
        json!({
            "shares": [{ "name": "shop", "repo": "acme/shop" }, { "name": "notes", "repo": null }],
            "checks": { "test": "npm test", "smoke": "echo status=ready" },
            "model": "gpt-5.4", "effort": "high"
        })
    );
    assert_eq!(
        open_machine_invites(port, &auth).await,
        json!([{ "name": "laptop", "expires_at": invite.expires_at }])
    );
    let duplicate = call("POST", "/api/invites", setup).await;
    assert_eq!(duplicate.status, 400);
    assert!(
        duplicate.json()["error"]
            .as_str()
            .unwrap()
            .contains("pending invite")
    );
    assert!(!duplicate.body.contains(code));
    let state = call("GET", "/api/state", Value::Null).await;
    let snapshot = state.json();
    assert_eq!(snapshot["me"]["id"], invite.boss.addr.id.to_string());
    assert_eq!(snapshot["me"]["can_invite"], true);
    assert!(
        !state.body.contains(code),
        "state exposed a pending invite code"
    );

    // The address in the code actually works on a LAN, and joining reports only the name.
    let endpoint = Endpoint::builder(presets::Minimal).bind().await.unwrap();
    assert_eq!(
        redeem_machine_invite(&endpoint, &invite).await,
        [invite::ACCEPTED]
    );
    tokio::time::timeout(wait(), async {
        loop {
            let event = next_chat_event(&mut events, false).await;
            assert!(
                !event.to_string().contains(code),
                "a live event exposed the invite code"
            );
            if event["type"] == "feed" && event["item"]["text"] == "laptop joined with an invite" {
                break;
            }
        }
    })
    .await
    .expect("the activity feed reported the join");
    let state = call("GET", "/api/state", Value::Null).await;
    assert!(
        !state.body.contains(code),
        "state exposed a used invite code"
    );
    let snapshot = state.json();
    assert!(
        snapshot["feed"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["text"] == "laptop joined with an invite")
    );
    assert_eq!(open_machine_invites(port, &auth).await, json!([]));
    endpoint.close().await;
    child.kill().await.unwrap();
}

#[tokio::test]
async fn the_open_invite_list_omits_revoked_and_expired_invites() {
    let fixture = TrackerFixture::new();
    let (mut child, port, auth) = fixture.start_ui("0").await;
    let call = |method, path, body| call_ui(port, Some(&auth), method, path, body);
    let created = call("POST", "/api/invites", json!({})).await;
    assert_eq!(created.status, 200, "{}", created.body);
    let invite = Invite::parse(created.json()["code"].as_str().unwrap()).unwrap();
    assert!(invite.name.starts_with("worker-"));
    let path = format!("/api/invites/{}", invite.name);
    let revoked = call("DELETE", &path, Value::Null).await;
    assert_eq!(revoked.status, 200);
    assert_eq!(revoked.json(), json!({ "ok": true }));
    assert_eq!(open_machine_invites(port, &auth).await, json!([]));
    let endpoint = Endpoint::builder(presets::Minimal).bind().await.unwrap();
    assert_eq!(redeem_machine_invite(&endpoint, &invite).await, [0]);
    endpoint.close().await;

    let created = call(
        "POST",
        "/api/invites",
        json!({ "name": "brief", "expires": "1s" }),
    )
    .await;
    assert_eq!(created.status, 200, "{}", created.body);
    // Allow a little slack for the 1 s expiry without masking a late expiry.
    tokio::time::timeout(Duration::from_secs(5), async {
        while open_machine_invites(port, &auth).await != json!([]) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the invite closed at its expiry");
    child.kill().await.unwrap();
}

#[tokio::test]
async fn machine_invite_routes_require_the_ui_token_and_a_boss_and_validate_setup() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let page = invite_page(&profile).await;
    let mut worker = Profile::open_in(home.path(), "worker").unwrap();
    worker.config.owner = Some(profile.name.clone());
    std::fs::create_dir_all(&worker.dir).unwrap();
    let worker_page = invite_page(&worker).await;
    let state = worker_page.call("GET", "/api/state", None).await.json();
    assert_eq!(state["me"]["can_invite"], false);

    for (method, path, body) in [
        ("GET", "/api/invites", None),
        ("POST", "/api/invites", Some(json!({ "name": "laptop" }))),
        ("DELETE", "/api/invites/laptop", None),
    ] {
        let input = body.as_ref().map(Value::to_string);
        let denied = request(page.port, method, path, &page.host, None, input.as_deref()).await;
        assert_eq!(denied.status, 401, "{method} {path}");
        let denied = worker_page.call(method, path, body).await;
        assert_eq!(denied.status, 400, "{method} {path}");
        assert_eq!(
            denied.json()["error"],
            "This agent can't invite other machines."
        );
    }
    for (body, message) in [
        (json!({ "expires": "8d" }), "give an expiry"),
        (json!({ "shares": ["work=repo"] }), "OWNER/REPO"),
    ] {
        let denied = page.call("POST", "/api/invites", Some(body)).await;
        assert_eq!(denied.status, 400);
        assert!(denied.json()["error"].as_str().unwrap().contains(message));
    }
    assert_eq!(
        open_machine_invites(page.port, &page.token).await,
        json!([])
    );
    worker_page.agent.shutdown().await;
    page.agent.shutdown().await;
    worker.delete_identity().unwrap();
    profile.delete_identity().unwrap();
}

#[tokio::test]
async fn refused_peer_notices_are_counted_hourly_and_ignore_stops_them() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, token) = ui_of(home.path(), "boss").await;
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let endpoint = Endpoint::builder(presets::Minimal)
        .clear_ip_transports()
        .bind_addr("127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap())
        .unwrap()
        .bind()
        .await
        .unwrap();
    let id = endpoint.id();
    let refuse = || async {
        tokio::time::timeout(wait(), async {
            if let Ok(conn) = endpoint
                .connect(agent.addr(), proofkin::protocol::ALPN)
                .await
            {
                let why = conn.closed().await;
                assert!(why.to_string().contains("not on allowlist"), "{why}");
            }
        })
        .await
        .expect("the peer's connection was refused");
    };
    let get = || async {
        call_ui(port, Some(&token), "GET", "/api/state", Value::Null)
            .await
            .json()
    };
    let feed = || async {
        get().await["feed"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["peer"] == id.to_string())
            .cloned()
            .collect::<Vec<_>>()
    };
    let at_least = |count| async move {
        tokio::time::timeout(wait(), async {
            loop {
                let notices = feed().await;
                if notices.len() >= count {
                    break notices;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("the refusal appeared in the feed")
    };
    let advance = |secs| async move {
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(secs)).await;
        tokio::time::resume();
    };

    for _ in 0..5 {
        refuse().await;
    }
    let short = id.fmt_short();
    let notices = at_least(1).await;
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0]["level"], "warn");
    assert_eq!(
        notices[0]["text"],
        format!("Refused a connection from {short} (not on the allowlist)")
    );
    advance(59 * 60).await;
    assert_eq!(feed().await.len(), 1);
    advance(2 * 60).await;
    let notices = at_least(2).await;
    assert_eq!(notices.len(), 2, "{notices:?}");
    assert_eq!(
        notices[1]["text"],
        format!("Refused 4 connections from {short} in the last hour (not on the allowlist)")
    );
    assert_eq!(notices[1]["level"], "warn");

    // Ignoring also silences a count already waiting to be reported.
    refuse().await;
    let path = format!("/api/trust/{id}/ignore");
    let response = call_ui(port, Some(&token), "POST", &path, Value::Null).await;
    assert_eq!(response.status, 200, "{}", response.body);
    assert!(profile.trust().unwrap().ignored.contains(&id));
    assert_eq!(get().await["ignored"], json!([id.to_string()]));
    assert!(
        feed().await.is_empty(),
        "ignoring hides notices already in the feed"
    );
    refuse().await;
    advance(61 * 60).await;
    assert!(feed().await.is_empty(), "ignoring stops later notices too");
    assert!(agent.peers().is_empty());

    let response = call_ui(
        port,
        Some(&token),
        "POST",
        "/api/trust",
        json!({"ticket": id.to_string(), "name": "worker"}),
    )
    .await;
    assert_eq!(response.status, 200, "{}", response.body);
    assert!(profile.trust().unwrap().ignored.is_empty());
    let state = get().await;
    assert_eq!(state["ignored"], json!([]));
    assert_eq!(state["trusted"][0]["id"], id.to_string());
    assert!(feed().await.is_empty(), "the removed notices do not return");
    endpoint.close().await;
    agent.shutdown().await;
}

#[test]
fn the_cli_saves_lists_and_clears_ignored_peers() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(&home.path().join("profiles"), "boss").unwrap();
    let key = SecretKey::generate().public();
    let id = key.to_string();
    let peers = |args: &[&str]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
            .arg("peers")
            .args(args)
            .args(["--profile", "boss"])
            .envs([("PROOFKIN_HOME", home.path())])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    peers(&["ignore", &id]);
    let saved = profile.trust().unwrap();
    assert!(saved.ignored.contains(&key));
    assert!(saved.get(&key).is_none());
    let listed = peers(&["list"]);
    assert!(
        listed
            .lines()
            .any(|line| line.split_whitespace().eq(["ignored", id.as_str()]))
    );
    peers(&["allow", &id, "--name", "worker"]);
    let saved = profile.trust().unwrap();
    assert!(saved.ignored.is_empty());
    assert!(saved.get(&key).is_some());
    assert!(!peers(&["list"]).contains("ignored"));
}

/// Issue #1209: `share reviews --approve auto` for another person's agent (including a peer
/// whose GitHub login is unset) needs `--confirm-person` with that login; with no login set,
/// auto stays refused until it can name the person; `--comment-only` goes only with auto;
/// `share approve-auto forbidden` turns every `auto` into `ask`, printing each change, and
/// refuses auto after; the enterprise's `PROOFKIN_APPROVE_AUTO` or managed settings file
/// refuses it though the profile allows it, and a managed settings file that can't be read
/// refuses it too.
#[test]
fn the_cli_forbids_auto_approvals_and_confirms_another_persons_agent() {
    use proofkin::pulls::peer_approve::ApproveMode;
    use std::ffi::OsStr;
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(&home.path().join("profiles"), "boss").unwrap();
    let id = SecretKey::generate().public().to_string();
    // A command line, its words split at spaces, with the environment `env`.
    let run = |line: &str, env: &[(&str, &OsStr)]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
            .args(line.split(' '))
            .args(["--profile", "boss"])
            .env("PROOFKIN_HOME", home.path())
            .env_remove("PROOFKIN_APPROVE_AUTO")
            .env_remove("P2PAGENTS_APPROVE_AUTO")
            .env_remove("PROOFKIN_MANAGED_SETTINGS")
            .env_remove("P2PAGENTS_MANAGED_SETTINGS")
            .envs(env.iter().copied())
            .output()
            .unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    let ok = |line: &str| {
        let (success, stdout, stderr) = run(line, &[]);
        assert!(success, "{line}: {stderr}");
        stdout
    };
    let refused = |line: &str, env: &[(&str, &OsStr)]| {
        let (success, _, stderr) = run(line, env);
        assert!(!success, "{line} isn't refused");
        stderr
    };
    let policy = |name: &str| {
        profile.shares().unwrap().reviews[0]
            .approve_for(name)
            .cloned()
            .unwrap()
    };
    ok(&format!("peers allow {id} --name bob"));
    let auto = "share reviews acme/app on --for bob --approve auto";
    let confirmed = format!("{auto} --confirm-person bob-gh");

    // No GitHub login still means another person: auto is refused even if the peer's local
    // name is supplied as a confirmation, because it doesn't name that person.
    for line in [auto.to_owned(), format!("{auto} --confirm-person bob")] {
        let error = refused(&line, &[]);
        assert!(error.contains("has no GitHub login"), "{error}");
        assert!(
            error.contains("proofkin peers github bob <LOGIN>"),
            "{error}"
        );
    }
    assert!(profile.shares().unwrap().reviews.is_empty());
    ok("peers github bob bob-gh");

    // bob is @bob-gh's agent: auto needs that person's login, and nothing is saved before.
    for line in [auto.to_owned(), format!("{auto} --confirm-person eve")] {
        let error = refused(&line, &[]);
        assert!(error.contains("bob is @bob-gh's agent"), "{error}");
        assert!(error.contains("--confirm-person bob-gh"), "{error}");
    }
    assert!(profile.shares().unwrap().reviews.is_empty());
    let saved = ok(&confirmed);
    let said = "for bob, it approves automatically";
    assert!(saved.contains(said), "{saved}");
    assert_eq!(policy("bob").mode, ApproveMode::Auto);

    // Comment-only goes only with auto; with it, its decisions are comments.
    let ask = "share reviews acme/app on --for bob --approve ask";
    let error = refused(&format!("{ask} --comment-only"), &[]);
    let said = "--comment-only goes with --approve auto";
    assert!(error.contains(said), "{error}");
    let saved = ok(&format!("{auto} --comment-only"));
    assert!(
        saved.contains("for bob, it comments automatically, never approving (comment-only)"),
        "{saved}"
    );
    assert!(policy("bob").comment_only);

    // Forbidden: auto becomes ask, each change printed, and auto is refused after.
    let forbidden = ok("share approve-auto forbidden");
    assert!(
        forbidden.contains("automatic approvals are forbidden by this profile's setting"),
        "{forbidden}"
    );
    assert!(
        forbidden.contains(
            "approving bob's pull requests in acme/app asks you now, instead of approving \
             automatically"
        ),
        "{forbidden}"
    );
    let now = policy("bob");
    assert_eq!(now.mode, ApproveMode::Ask);
    assert!(!now.comment_only);
    let error = refused(&confirmed, &[]);
    assert!(
        error.contains("automatic approvals are forbidden by this profile's setting"),
        "{error}"
    );
    assert_eq!(policy("bob").mode, ApproveMode::Ask);

    // Allowed by the profile, the enterprise still forbids it: by its environment variable,
    // by its managed settings file, and by a managed settings file that can't be read.
    let allowed = ok("share approve-auto allowed");
    let said = "automatic approvals are allowed";
    assert!(allowed.contains(said), "{allowed}");
    let error = refused(
        &confirmed,
        &[("PROOFKIN_APPROVE_AUTO", OsStr::new("forbidden"))],
    );
    assert!(
        error.contains("automatic approvals are forbidden by PROOFKIN_APPROVE_AUTO"),
        "{error}"
    );
    let managed = home.path().join("managed-settings.json");
    let managed_env = [("PROOFKIN_MANAGED_SETTINGS", managed.as_os_str())];
    std::fs::write(&managed, r#"{"approve_auto": "forbidden"}"#).unwrap();
    let error = refused(&confirmed, &managed_env);
    assert!(
        error.contains(&format!(
            "automatic approvals are forbidden by the managed settings file {}",
            managed.display()
        )),
        "{error}"
    );
    let (success, shown, stderr) = run("share approve-auto", &managed_env);
    assert!(success, "{stderr}");
    assert!(
        shown.contains("automatic approvals are forbidden by the managed settings file"),
        "{shown}"
    );
    std::fs::write(&managed, "approve_auto = forbidden").unwrap();
    let error = refused(&confirmed, &managed_env);
    assert!(error.contains("which can't be read"), "{error}");
    assert_eq!(policy("bob").mode, ApproveMode::Ask);

    // Without them, auto can be turned on again, confirming that person once more.
    ok(&confirmed);
    assert_eq!(policy("bob").mode, ApproveMode::Auto);
}

#[tokio::test]
async fn choosing_default_clears_the_saved_review_model_without_changing_other_peers() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    profile.save().unwrap();
    let (page, _server) = signoff_page(profile.clone(), None).await;
    let save = |body: Value| page.call("POST", "/api/reviews", Some(body));
    let body = json!({
        "repo": "acme/app", "on": true, "requesters": ["bob"], "model": "retired",
        "engine": "skill:code-review", "approve": "ask",
    });
    let saved = save(body).await;
    assert_eq!(saved.status, 200, "{}", saved.body);
    let mut body = json!({ "repo": "acme/app", "on": true, "requesters": ["carol"] });
    let added = save(body.clone()).await;
    assert_eq!(added.json()["offers"][0]["model"], "retired");
    body["model"] = json!("");
    let cleared = save(body).await;
    assert_eq!(cleared.status, 200, "{}", cleared.body);
    let offer = &cleared.json()["offers"][0];
    assert_eq!(offer["model"], Value::Null);
    assert_eq!(offer["requesters"], json!(["bob", "carol"]));
    assert_eq!(offer["approve"]["bob"]["mode"], "ask");
    assert_eq!(profile.shares().unwrap().reviews[0].model, None);
}

/// Issue #4263: `me.shares` is empty while the agent doesn't serve, so the reviews name the
/// linked folders and their access themselves.
#[tokio::test]
async fn the_reviews_list_linked_folders_with_their_access_without_serving() {
    use proofkin::github::{Repo, RepoStore};
    let home = tempfile::tempdir().unwrap();
    let (linked, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    profile.save().unwrap();
    let ((), shares) = profile
        .update_shares(|shares| {
            shares.add("app", linked.path(), Access::WorkspaceWrite)?;
            shares.add("notes", other.path(), Access::Full)?;
            Ok(())
        })
        .unwrap();
    RepoStore {
        repos: vec![Repo {
            name: "app".into(),
            slug: "acme/app".into(),
            host: "github.com".into(),
            path: linked.path().to_path_buf(),
            branch: "main".into(),
        }],
    }
    .save(&profile.repos_path())
    .unwrap();
    let (page, _server) =
        signoff_page_with_config(profile, None, None, |config| config.shares = shares).await;
    let state = page.call("GET", "/api/state", None).await.json();
    assert_eq!(state["me"]["serving"], false);
    assert_eq!(state["me"]["shares"], json!([]));
    let info = page.call("GET", "/api/reviews", None).await.json();
    assert_eq!(info["folders"], json!(["app"]));
    assert_eq!(info["folder_access"], json!({ "app": "workspace-write" }));
}

/// Issue #1209: while this profile forbids automatic approvals, `POST /api/reviews` refuses
/// `auto`, saying by what, and `GET /api/reviews` says so (ask is still allowed); comment-only
/// goes only with auto; turning auto on for another person's agent needs that person's GitHub
/// login in `confirm_person`; and forbidding them turns every `auto` into `ask`, with a
/// warning in the feed.
#[tokio::test]
async fn the_api_refuses_forbidden_auto_and_confirms_another_persons_agent() {
    use proofkin::pulls::peer_approve::{ApproveMode, AutoApprove};
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    profile.save().unwrap();
    let mut bob = signoff_peer_with("bob", SecretKey::generate().public(), Access::ReadOnly);
    bob.github = Some("bob-gh".into());
    profile
        .update_trust(|trust| {
            trust.allow(bob);
            Ok(())
        })
        .unwrap();
    let (page, _server) = signoff_page(profile.clone(), None).await;
    let reviews = |body: Value| page.call("POST", "/api/reviews", Some(body));
    let auto = json!({
        "repo": "acme/app",
        "on": true,
        "requesters": ["bob"],
        "approve": "auto",
        "confirm_person": ["bob-gh"],
    });

    // Forbidden by this profile: auto is refused, saying by what; ask isn't.
    profile.set_approve_auto(AutoApprove::Forbidden).unwrap();
    let info = page.call("GET", "/api/reviews", None).await.json();
    assert_eq!(info["auto_forbidden_by"], "this profile's setting");
    assert_eq!(info["people"], json!({ "bob": "bob-gh" }));
    let refused = reviews(auto.clone()).await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert_eq!(
        refused.json()["error"],
        "automatic approvals are forbidden by this profile's setting: choose ask or off"
    );
    assert!(page.agent.shares().reviews.is_empty());
    let ask = json!({ "repo": "acme/app", "on": true, "requesters": ["bob"], "approve": "ask" });
    let asked = reviews(ask.clone()).await;
    assert_eq!(asked.status, 200, "{}", asked.body);
    let mut comment_only = ask;
    comment_only["comment_only"] = json!(true);
    let refused = reviews(comment_only).await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(
        refused
            .body
            .contains("comment-only is for automatic approvals"),
        "{}",
        refused.body
    );

    // Allowed: bob is @bob-gh's agent, so auto needs that person's login.
    profile.set_approve_auto(AutoApprove::Allowed).unwrap();
    let info = page.call("GET", "/api/reviews", None).await.json();
    assert_eq!(info["auto_forbidden_by"], Value::Null);
    let mut unconfirmed = auto.clone();
    unconfirmed["confirm_person"] = json!(["eve"]);
    let refused = reviews(unconfirmed).await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    let error = refused.json()["error"].as_str().unwrap().to_owned();
    assert!(error.starts_with("bob is @bob-gh's agent"), "{error}");
    assert!(
        error.ends_with(r#"Confirm that with confirm_person ["bob-gh"]"#),
        "{error}"
    );
    let mut confirmed = auto;
    confirmed["comment_only"] = json!(true);
    let saved = reviews(confirmed).await;
    assert_eq!(saved.status, 200, "{}", saved.body);
    let saved = saved.json();
    let approve = &saved["offers"][0]["approve"]["bob"];
    assert_eq!(approve["mode"], "auto");
    assert_eq!(approve["comment_only"], true);

    // Forbidden again: every auto becomes ask, with a warning in the feed.
    profile.set_approve_auto(AutoApprove::Forbidden).unwrap();
    let changed = page
        .agent
        .forbid_auto_approvals(&profile.reload().unwrap())
        .unwrap();
    let change = "approving bob's pull requests in acme/app asks you now, instead of approving \
                  automatically";
    assert_eq!(changed, [change]);
    let policy = page.agent.shares().reviews[0]
        .approve_for("bob")
        .cloned()
        .unwrap();
    assert_eq!(policy.mode, ApproveMode::Ask);
    assert!(!policy.comment_only);
    assert_eq!(
        profile.shares().unwrap().reviews[0].approve_for("bob"),
        Some(&policy)
    );
    let warning = format!("Automatic approvals are forbidden by this profile's setting: {change}");
    let item = tokio::time::timeout(wait(), async {
        loop {
            let state = page.call("GET", "/api/state", None).await.json();
            let item = state["feed"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["text"] == warning.as_str())
                .cloned();
            if let Some(item) = item {
                return item;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the feed says automatic approvals became asking");
    assert_eq!(item["level"], "warn");
    let again = page
        .agent
        .forbid_auto_approvals(&profile.reload().unwrap())
        .unwrap();
    assert!(again.is_empty());
    page.agent.shutdown().await;
}

#[tokio::test]
async fn cli_ignore_removes_refusals_from_state_and_updates_open_pages() {
    let home = tempfile::tempdir().unwrap();
    let [boss] = chat_pages(home.path(), ["boss"], None).await;
    let mut updates = boss.events("/api/events").await;
    let endpoint = Endpoint::builder(presets::Minimal)
        .clear_ip_transports()
        .bind_addr("127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap())
        .unwrap()
        .bind()
        .await
        .unwrap();
    let peer = endpoint.id();
    let id = peer.to_string();
    let _ = endpoint
        .connect(boss.agent.addr(), proofkin::protocol::ALPN)
        .await;
    tokio::time::timeout(wait(), async {
        loop {
            let event = next_chat_event(&mut updates, false).await;
            if event["type"] == "feed" && event["item"]["peer"] == id {
                break;
            }
        }
    })
    .await
    .expect("the open page received the refusal");
    let response = boss
        .call(
            "POST",
            "/api/chat",
            Some(json!({ "text": "Keep this chat" })),
        )
        .await;
    assert_eq!(response.status, 200, "{}", response.body);

    // As `proofkin peers ignore` does, edit the saved profile and leave the agent running.
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    profile
        .update_trust(|trust| {
            trust.ignore(peer);
            Ok(())
        })
        .unwrap();

    let snapshot = boss.call("GET", "/api/state", None).await.json();
    assert_eq!(snapshot["ignored"], json!([id]));
    let feed = snapshot["feed"].as_array().unwrap();
    assert!(feed.iter().all(|item| item["peer"] != id), "{feed:?}");
    assert!(feed.iter().any(|item| item["text"] == "Keep this chat"));
    tokio::time::timeout(wait(), async {
        loop {
            let event = next_chat_event(&mut updates, false).await;
            if event["type"] == "peers" && event["ignored"] == json!([id]) {
                assert_eq!(event["peers"], json!([]));
                break;
            }
        }
    })
    .await
    .expect("an open page learns about the CLI ignore even with no peers connected");
    endpoint.close().await;
    boss.agent.shutdown().await;
}

#[tokio::test]
async fn delegate_only_agents_allowlist_chat_peers_from_the_ui() {
    let home = tempfile::tempdir().unwrap();
    // The models it sets are what its digital workers run; the page selects them.
    let mut profile = Profile::open_in(home.path(), "boss").unwrap();
    proofkin::models::set_default(
        &mut profile.config.models,
        Provider::Copilot,
        Some("claude-opus-5.5"),
    )
    .unwrap();
    proofkin::models::set_effort(&mut profile.config.models, Provider::Copilot, Some("max"))
        .unwrap();
    profile.save().unwrap();
    let mut config = AgentConfig::new("boss", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.shares = ShareStore::with_data(home.path().join("data"));
    // As an agent starts: with its profile's models.
    config.models = profile.models();
    let (agent, events) = Agent::bind(config).await.unwrap();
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
    let peer = SecretKey::generate().public();

    // A peer that isn't on the allowlist is refused, and the page learns its endpoint
    // id, to offer to allowlist it (a teammate who allowlisted this agent first).
    let mut stranger = AgentConfig::new("stranger", SecretKey::generate());
    stranger.network = Network::Local;
    stranger.bind = Some("127.0.0.1:0".parse().unwrap());
    // It allowlisted this agent (it only dials keys it allowlisted); not the other way.
    stranger.trust.allow(TrustedPeer {
        name: "boss".into(),
        id: agent.id(),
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
    });
    let (stranger, _stranger_events) = Agent::bind(stranger).await.unwrap();
    let _ = stranger.connect(agent.addr()).await;
    let refused = tokio::time::timeout(wait(), async {
        loop {
            let state = request(port, "GET", "/api/state", &host, Some(token), None)
                .await
                .json();
            let item = state["feed"]
                .as_array()
                .unwrap()
                .iter()
                .find(|i| i["peer"].is_string())
                .cloned();
            if let Some(item) = item {
                return item;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the refused connection is reported");
    assert_eq!(refused["peer"], stranger.id().to_string());
    assert_eq!(refused["level"], "warn");
    assert!(agent.peers().is_empty());
    stranger.shutdown().await;

    let chat = format!(r#"{{"ticket":"{peer}","name":"pal"}}"#);
    let me = request(port, "GET", "/api/state", &host, Some(token), None)
        .await
        .json();
    assert_eq!(
        me["me"]["models"]["copilot"],
        serde_json::json!({ "default": "claude-opus-5.5", "effort": "max" })
    );
    let added = request(port, "POST", "/api/trust", &host, Some(token), Some(&chat)).await;
    assert_eq!(added.status, 200, "{}", added.body);
    assert!(agent.trusted().get(&peer).is_some_and(|p| !p.can_delegate));

    let delegate =
        format!(r#"{{"ticket":"{peer}","name":"pal","delegate":true,"shares":["nope"]}}"#);
    let refused = request(
        port,
        "POST",
        "/api/trust",
        &host,
        Some(token),
        Some(&delegate),
    )
    .await;
    assert_eq!(refused.status, 400);
    assert!(
        refused.body.contains("no folder named 'nope'"),
        "{}",
        refused.body
    );

    // Change… lets pal delegate without removing it: its name stays, and it is saved.
    let put = |id: String, body: &'static str| {
        let (host, token) = (host.clone(), token.to_owned());
        async move {
            let path = format!("/api/trust/{id}");
            request(port, "PUT", &path, &host, Some(&token), Some(body)).await
        }
    };
    let grant =
        r#"{"delegate":true,"tasks_per_hour":5,"access":"workspace-write","shares":["data"]}"#;
    let changed = put(peer.to_string(), grant).await;
    assert_eq!(changed.status, 200, "{}", changed.body);
    let pal = agent.trusted().get(&peer).cloned().unwrap();
    assert_eq!(
        (
            pal.name.as_str(),
            pal.can_delegate,
            pal.tasks_per_hour,
            pal.access,
            pal.shares.as_slice()
        ),
        (
            "pal",
            true,
            5,
            Access::WorkspaceWrite,
            ["data".to_owned()].as_slice()
        )
    );
    let saved = Profile::open_in(home.path(), "boss")
        .unwrap()
        .trust()
        .unwrap();
    assert!(
        saved
            .get(&peer)
            .is_some_and(|p| p.can_delegate && p.tasks_per_hour == 5)
    );
    // Back to chat only; a folder this agent doesn't share, or a peer that isn't on the
    // allowlist, is refused.
    assert_eq!(
        put(peer.to_string(), r#"{"delegate":false}"#).await.status,
        200
    );
    assert!(
        agent
            .trusted()
            .get(&peer)
            .is_some_and(|p| !p.can_delegate && p.access == Access::ReadOnly)
    );
    let bad = put(peer.to_string(), r#"{"delegate":true,"shares":["nope"]}"#).await;
    assert_eq!(bad.status, 400, "{}", bad.body);
    let unknown = SecretKey::generate().public().to_string();
    assert_eq!(put(unknown, r#"{"delegate":false}"#).await.status, 404);
    assert_eq!(
        put(peer.to_string(), r#"{"delegate":false,"own":true}"#)
            .await
            .status,
        200
    );
    assert!(agent.trusted().get(&peer).unwrap().own);
    assert_eq!(
        put(peer.to_string(), r#"{"delegate":false,"own":false}"#)
            .await
            .status,
        200
    );
    assert!(!agent.trusted().get(&peer).unwrap().own);

    // Change… also sets the GitHub login typed for it (only shown: pull request steps ask
    // the account it proves); without one given, it is kept, also when pal is allowlisted
    // again; empty forgets it.
    let github = |id: &iroh::EndpointId| agent.trusted().get(id).and_then(|p| p.github.clone());
    let set = put(
        peer.to_string(),
        r#"{"delegate":false,"github":"@octo-cat"}"#,
    )
    .await;
    assert_eq!(set.status, 200, "{}", set.body);
    assert_eq!(github(&peer).as_deref(), Some("octo-cat"));
    assert_eq!(
        put(peer.to_string(), r#"{"delegate":false}"#).await.status,
        200
    );
    let again = request(port, "POST", "/api/trust", &host, Some(token), Some(&chat)).await;
    assert_eq!(again.status, 200, "{}", again.body);
    assert_eq!(github(&peer).as_deref(), Some("octo-cat"));
    let state = request(port, "GET", "/api/state", &host, Some(token), None)
        .await
        .json();
    assert_eq!(state["trusted"][0]["github"], "octo-cat", "{state}");
    let bad = put(
        peer.to_string(),
        r#"{"delegate":false,"github":"no such login"}"#,
    )
    .await;
    assert_eq!(bad.status, 400, "{}", bad.body);
    assert!(bad.body.contains("isn't a GitHub login"), "{}", bad.body);
    assert_eq!(
        put(peer.to_string(), r#"{"delegate":false,"github":""}"#)
            .await
            .status,
        200
    );
    assert_eq!(github(&peer), None);

    agent.shutdown().await;
}

/// A new allowlist entry for another person's peer gets least privilege by default (#1211):
/// edit-files access, 5 tasks an hour and no upgrades or control, where the owner's own peer
/// keeps today's defaults. Full access for another person's peer needs the explicit choice
/// that allows shell commands: without it, adding or changing the peer is refused with a
/// 400 and changes nothing.
#[tokio::test]
async fn another_persons_peer_gets_least_privilege_and_full_access_only_by_explicit_choice() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, token) = ui_of(home.path(), "boss").await;
    let call = |method: &'static str, path: &str, body: Value| {
        let (token, path) = (token.clone(), path.to_owned());
        async move { call_ui(port, Some(&token), method, &path, body).await }
    };
    let carol = SecretKey::generate().public();
    let laptop = SecretKey::generate().public();
    let add = |id: iroh::EndpointId, name: &str| json!({ "ticket": id.to_string(), "name": name, "delegate": true, "shares": [] });
    let mut other = add(carol, "carol");
    other["other_person"] = json!(true);
    for body in [other, add(laptop, "laptop")] {
        let added = call("POST", "/api/trust", body).await;
        assert_eq!(added.status, 200, "{}", added.body);
    }
    let grant = |id: &iroh::EndpointId| {
        let peer = agent.trusted().get(id).cloned().unwrap();
        (
            peer.access,
            peer.tasks_per_hour,
            peer.can_upgrade,
            peer.can_control,
        )
    };
    assert_eq!(grant(&carol), (Access::WorkspaceWrite, 5, false, false));
    assert_eq!(grant(&laptop), (Access::ReadOnly, 20, false, false));
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let saved = profile.trust().unwrap();
    assert!(saved.is_other_person(&carol) && !saved.is_other_person(&laptop));
    let state = call("GET", "/api/state", Value::Null).await.json();
    let marked: Vec<&str> = state["trusted"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["other_person"] == true)
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert_eq!(marked, ["carol"]);

    // Full access for carol needs the choice that allows shell commands, adding or changing.
    let before = std::fs::read_to_string(profile.trust_path()).unwrap();
    let mut full = add(carol, "carol");
    full["access"] = json!("full");
    let change = format!("/api/trust/{carol}");
    let full_change = json!({ "delegate": true, "shares": [], "access": "full" });
    for (method, path, body) in [
        ("POST", "/api/trust", full),
        ("PUT", change.as_str(), full_change.clone()),
    ] {
        let refused = call(method, path, body).await;
        assert_eq!(refused.status, 400, "{method}: {}", refused.body);
        assert_eq!(refused.json()["error"], proofkin::trust::SHELL_CONSENT);
    }
    assert_eq!(
        std::fs::read_to_string(profile.trust_path()).unwrap(),
        before
    );
    assert_eq!(grant(&carol), (Access::WorkspaceWrite, 5, false, false));
    let mut chosen = full_change.clone();
    chosen["allow_shell"] = json!(true);
    let changed = call("PUT", &change, chosen).await;
    assert_eq!(changed.status, 200, "{}", changed.body);
    assert_eq!(grant(&carol), (Access::Full, 5, false, false));
    // The owner's own peer needs no such choice.
    let mine = call("PUT", &format!("/api/trust/{laptop}"), full_change).await;
    assert_eq!(mine.status, 200, "{}", mine.body);
    assert_eq!(grant(&laptop).0, Access::Full);
    agent.shutdown().await;
}

/// Each allowlisted peer says whether it is the owner's own by the one rule (#1325), which its
/// avatar's mark goes by (#1816): one marked as the owner's own is; one marked as another
/// person's isn't; and one with neither mark and no account of the owner's proven isn't either,
/// though no mark says so.
#[tokio::test]
async fn the_allowlist_says_which_peers_are_the_owners_own_by_the_one_rule() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, token) = ui_of(home.path(), "boss").await;
    for (name, mark) in [
        ("laptop", Some("own")),
        ("carol", Some("other_person")),
        ("stranger", None),
    ] {
        let id = SecretKey::generate().public().to_string();
        let mut body = json!({ "ticket": id, "name": name, "shares": [] });
        if let Some(mark) = mark {
            body[mark] = json!(true);
        }
        let added = call_ui(port, Some(&token), "POST", "/api/trust", body).await;
        assert_eq!(added.status, 200, "{}", added.body);
    }
    let state = call_ui(port, Some(&token), "GET", "/api/state", Value::Null)
        .await
        .json();
    let mut listed: Vec<(String, bool, bool)> = state["trusted"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            let name = t["name"].as_str().unwrap().to_owned();
            (name, t["own_peer"] == true, t["other_person"] == true)
        })
        .collect();
    listed.sort();
    assert_eq!(
        listed,
        [
            ("carol".to_owned(), false, true),
            ("laptop".to_owned(), true, false),
            ("stranger".to_owned(), false, false),
        ]
    );
    agent.shutdown().await;
}

/// The page names people and peers as the owner chose (#1890, tests/peer_names.test.cjs, run
/// in node on ui/index.html's header, peers card, allowlist, conversation and Rename dialog):
/// the header shows the owner's display name, else the profile's name; a peer shown by another
/// name shows it on its card, its allowlist entry, its lines in the conversation, a message's
/// mention chip, a task's title and Move to…, with its real name in its tooltip and accessible
/// description, Move to… sending
/// the real name; Rename… says nothing changes on the peer, shows a refusal in the server's
/// words keeping what was typed, and once the name is cleared the real one shows again; and the
/// display name a peer sends for its owner shows on its card and its lines.
#[test]
fn the_page_shows_display_names_and_a_peers_shown_as_name_with_its_real_name() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("peer_names.test.cjs"))
        .output()
        .expect("node must be installed to run the peer names tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Runs one part of the peer review cases (tests/peer-reviews.test.cjs) in node, on
/// ui/app.js's own functions.
fn peer_review_ui_cases(part: &str) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("peer-reviews.test.cjs"))
        .arg(part)
        .output()
        .expect("node must be installed to run the peer review tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A running pull request step's card has a line per peer reviewing it (#1127):
/// "belton-devbox reviewing (claude-opus-5.5, code-review), 3 min", then what it posted
/// (comments or changes requested, never an approval) with a link to its review, a
/// re-review's round, or why it couldn't.
#[test]
fn the_pull_request_card_shows_its_peer_reviewer_and_the_reviews_state() {
    peer_review_ui_cases("card");
}

/// The Peers card badges a peer that reviews pull requests for this agent (#1127), with the
/// repositories, engine, model and GitHub login in its title; other peers have no badge.
#[test]
fn the_peers_card_badges_peers_that_review_pull_requests() {
    peer_review_ui_cases("badge");
}

#[test]
fn pull_request_reviews_offer_local_models_and_keep_a_saved_model_no_longer_offered() {
    peer_review_ui_cases("models");
}

#[test]
fn review_for_groups_peers_by_connection_and_keeps_choices_and_focus_on_updates() {
    peer_review_ui_cases("requesters");
}

#[test]
fn review_repositories_support_keyboard_selection_and_save_once_per_repository() {
    peer_review_ui_cases("repositories");
}

#[test]
fn partial_review_saves_report_each_outcome_and_retry_only_failed_repositories() {
    peer_review_ui_cases("retry");
}

#[test]
fn existing_reviews_can_only_be_edited_one_repository_at_a_time() {
    peer_review_ui_cases("edit");
}

/// The reviewing peer's audit log shows each review it did for a peer (#1127), in words,
/// with a link to the review when one was posted.
#[test]
fn the_audit_log_shows_each_review_done_for_a_peer() {
    peer_review_ui_cases("audit");
}

/// This agent › Pull request reviews (#1128) adds approving per repository and peer, off by
/// default: ask or auto, with never-approve paths and limits shown only then and wrong limits
/// named inline; the list says how it approves for whom, and Stop approving asks first, then
/// turns approving off while it goes on reviewing.
#[test]
fn the_pull_request_reviews_setting_sets_approving_per_repository_and_peer() {
    settings_cases("approve");
}

/// Issue #1209: in This agent › Pull request reviews, while automatic approvals are forbidden
/// the auto choice is disabled and the form says by what (the agent's refusal shows inline);
/// "Post a comment, not an approval" shows only with auto and is sent as `comment_only`; turning
/// auto on for another person's agent asks first, naming that person's GitHub login (Cancel sends
/// nothing), and sends the confirmation; the list says it comments, never approving.
#[test]
fn the_reviews_form_refuses_forbidden_auto_offers_comment_only_and_confirms_other_people() {
    settings_cases("approve-policy");
}

/// Runs one part of the peer approval cases (tests/peer-approvals.test.cjs) in node, on
/// ui/app.js's own functions.
fn peer_approval_ui_cases(part: &str) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("peer-approvals.test.cjs"))
        .arg(part)
        .output()
        .expect("node must be installed to run the peer approval tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A running pull request step's card has a line per approval asked of a peer (#1128):
/// "src/: belton-devbox approves automatically: reviewing, 2 min", then approved with a link,
/// or declined or timed out with the reason, as a warning.
#[test]
fn the_pull_request_card_says_who_approves_what_and_the_state() {
    peer_approval_ui_cases("card");
}

/// The Peers card badges a peer that approves pull requests for this agent (#1128):
/// "approves PRs" automatically, "approves if asked" when its owner decides; a peer that only
/// reviews has none.
#[test]
fn the_peers_card_badges_peers_that_approve_automatically_or_by_asking() {
    peer_approval_ui_cases("badge");
}

/// A peer's request to approve a pull request waits in the owner's Approvals (#1128) with
/// what code checked and a link to it, answered with Approve or Decline, a note optional. An
/// answer the agent refuses because it restarts in a moment shows as a notice (#1800). What
/// the peer wrote is drawn as text from outside (#2624).
#[test]
fn approval_requests_from_peers_wait_in_approvals_for_approve_or_decline() {
    peer_approval_ui_cases("approvals");
}

/// The approving peer's audit log shows each approval and decline (#1128), in words, with a
/// link to the approving review.
#[test]
fn the_audit_log_shows_each_approval_and_decline_for_a_peer() {
    peer_approval_ui_cases("audit");
}

/// The Allowlist dialog's two toggles say what a control grant covers (availability, limits
/// or both) and send it; an existing grant has both.
#[test]
fn the_allowlist_dialog_scopes_a_control_grant_to_availability_or_limits() {
    capacity_cases("grant");
}

/// The Allowlist dialog's Change… shows and saves each peer permission, and whether chat
/// follow-ups carry the peer's turns (#2061), sending only what changed; Add peer grants no
/// permission, and leaves follow-ups out while ticked so a peer added again keeps its choice
/// (tests/peer-permissions.test.cjs, run in node).
#[test]
fn the_allowlist_dialog_only_offers_peer_permissions_in_change_mode() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("peer-permissions.test.cjs"))
        .arg(root.join("ui"))
        .output()
        .expect("node must be installed to run the peer permissions dialog tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Settings' allowlist as compact rows (#4448, tests/peers_rows.test.cjs, run in node on the
/// whole page): each machine named once over its peers, what differs from a peer's defaults with
/// its Reset, Details built only once opened, and each action of More… by its full name.
#[test]
fn the_allowlist_shows_a_row_per_peer_by_machine_with_details_and_more_actions() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/peers_rows.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the allowlist rows test");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The toolbar over Settings' allowlist (#4448, tests/peers_toolbar.test.cjs, run in node on the
/// whole page): each chip and its count, the filter by name, both together, the total, each sort,
/// no match, and a live redraw, which keeps them all and the focus.
#[test]
fn the_allowlist_toolbar_filters_counts_and_sorts_the_peers_and_a_redraw_keeps_it() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/peers_toolbar.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the allowlist toolbar test");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Calls the web UI, which must answer 200, then reads the Microsoft 365 grant of the
/// allowlist's first peer as the page shows it (checking that `peers.json` keeps the same),
/// and the activity's last line.
async fn m365_after(
    port: u16,
    token: &str,
    peers_file: &std::path::Path,
    method: &str,
    path: &str,
    body: Value,
) -> (Value, String) {
    let res = call_ui(port, Some(token), method, path, body).await;
    assert_eq!(res.status, 200, "{method} {path}: {}", res.body);
    let state = call_ui(port, Some(token), "GET", "/api/state", Value::Null)
        .await
        .json();
    let shown = state["trusted"][0]["m365"].clone();
    let text = std::fs::read_to_string(peers_file).unwrap();
    let saved: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(saved["peers"][0]["m365"], shown, "peers.json: {saved}");
    let said = state["feed"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|i| i["kind"] == "system")
        .and_then(|i| i["text"].as_str())
        .unwrap_or_default()
        .to_owned();
    (shown, said)
}

/// The allowlist sets, changes and removes a peer's Microsoft 365 grant as `peers allow
/// --m365 <labels> [--m365-tools]` does, and the page, `peers.json` and the activity say
/// it: adding or changing the peer without `m365` keeps its grant, another grant replaces
/// it (each label once, whatever its case), and null removes it.
#[tokio::test]
async fn the_allowlist_sets_changes_and_removes_a_peers_microsoft_365_grant() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, token) = ui_of(home.path(), "boss").await;
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let file = profile.trust_path();
    let after = |method: &'static str, path: &str, body: Value| {
        let (token, file, path) = (token.clone(), file.clone(), path.to_owned());
        async move { m365_after(port, &token, &file, method, &path, body).await }
    };
    let peer = SecretKey::generate().public();
    let change = format!("/api/trust/{peer}");
    // Adding pal, with `m365` when given (null too). pal names no GitHub account, so it is
    // another person's peer: the owner confirms what it gets as them (#1210).
    let add = |m365: Option<Value>| {
        let mut body =
            serde_json::json!({ "ticket": peer.to_string(), "name": "pal", "confirm": true });
        if let Some(m365) = m365 {
            body["m365"] = m365;
        }
        body
    };
    let chat = "Changed what pal may do: chat only (it may not delegate tasks)";

    // Added with a grant: the page shows it, peers.json keeps it and the activity says it.
    let general = serde_json::json!({ "labels": ["General", "Public"], "tools": true });
    let words = "Microsoft 365: General, Public (and its tasks may use Work IQ)";
    let added = (general.clone(), format!("Allowlisted pal ({words})"));
    let first = after("POST", "/api/trust", add(Some(general.clone()))).await;
    assert_eq!(first, added);
    // Added again, or changed, without one: it keeps its grant.
    assert_eq!(after("POST", "/api/trust", add(None)).await, added);
    let kept = after("PUT", &change, serde_json::json!({ "delegate": false })).await;
    assert_eq!(kept, (general, format!("{chat}; {words}")));

    // Another grant replaces it, each label once whatever its case.
    let labels = ["Confidential", " confidential ", "unlabeled", ""];
    let body = serde_json::json!({ "m365": { "labels": labels }, "confirm": true });
    let other = after("PUT", &change, body).await;
    let once = serde_json::json!({ "labels": ["Confidential", "unlabeled"], "tools": false });
    let said = format!("{chat}; Microsoft 365: Confidential, unlabeled");
    assert_eq!(other, (once, said));

    // Null removes it, from peers.json too; so does adding pal again with null.
    let removed = after("PUT", &change, serde_json::json!({ "m365": null })).await;
    assert_eq!(removed, (Value::Null, chat.to_owned()));
    assert!(!std::fs::read_to_string(&file).unwrap().contains("m365"));
    let public = serde_json::json!({ "labels": ["Public"] });
    let again = after("POST", "/api/trust", add(Some(public))).await;
    let granted = serde_json::json!({ "labels": ["Public"], "tools": false });
    let said = "Allowlisted pal (Microsoft 365: Public)".to_owned();
    assert_eq!(again, (granted, said));
    let off = after("POST", "/api/trust", add(Some(Value::Null))).await;
    assert_eq!(off, (Value::Null, "Allowlisted pal".to_owned()));
    agent.shutdown().await;
}

/// Issue #1210: what reaches another person's peer as the owner (a Microsoft 365 grant, an
/// MCP server) waits for a confirmation that names the peer, its account and what it gets.
/// Without `confirm` the web UI answers 409 with those words and changes nothing; with it,
/// the change is saved. Nothing new for another person needs no confirmation.
#[tokio::test]
async fn granting_another_persons_peer_microsoft_365_or_an_mcp_server_needs_a_confirmation() {
    let home = tempfile::tempdir().unwrap();
    let app = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let mut shares = profile.shares().unwrap();
    shares.add("app", app.path(), Access::Full).unwrap();
    shares.save(&profile.shares_path()).unwrap();
    let (agent, port, token) = ui_of(home.path(), "boss").await;
    let call = |method: &'static str, path: String, body: Value| {
        let token = token.clone();
        async move { call_ui(port, Some(&token), method, &path, body).await }
    };
    let peer = SecretKey::generate().public();
    let change = format!("/api/trust/{peer}");
    let general = json!({ "labels": ["General"], "tools": true });
    let add = |confirm: bool| {
        json!({ "ticket": peer.to_string(), "name": "pal", "github": "bob-gh",
                "m365": general, "confirm": confirm })
    };
    let m365_said = "pal (bob-gh) can receive your Microsoft 365 content labeled General, and \
                     use Work IQ as you";

    // Adding Bob's peer with a grant: asked first, in words, and nothing is saved.
    let asked = call("POST", "/api/trust".into(), add(false)).await;
    assert_eq!(asked.status, 409, "{}", asked.body);
    assert_eq!(asked.json()["confirm"], json!([m365_said]));
    assert!(asked.json()["error"].as_str().unwrap().contains(m365_said));
    assert!(!profile.trust_path().exists() || profile.trust().unwrap().peers.is_empty());
    let added = call("POST", "/api/trust".into(), add(true)).await;
    assert_eq!(added.status, 200, "{}", added.body);
    // The same grant again asks nothing; other labels do.
    let same = json!({ "m365": general });
    assert_eq!(call("PUT", change.clone(), same).await.status, 200);
    let public = json!({ "m365": { "labels": ["Public"] } });
    let asked = call("PUT", change.clone(), public.clone()).await;
    assert_eq!(asked.status, 409, "{}", asked.body);
    assert_eq!(
        asked.json()["confirm"],
        json!(["pal (bob-gh) can receive your Microsoft 365 content labeled Public"])
    );
    let mut confirmed = public;
    confirmed["confirm"] = json!(true);
    assert_eq!(call("PUT", change, confirmed).await.status, 200);

    // An MCP server naming Bob's peer: asked first, then offered to it.
    let offer = |confirm: bool| {
        json!({ "share": "app", "name": "tickets", "url": "https://t.example/mcp",
                "access": "read-only", "peers": ["pal"], "confirm": confirm })
    };
    let asked = call("POST", "/api/mcp".into(), offer(false)).await;
    assert_eq!(asked.status, 409, "{}", asked.body);
    assert_eq!(
        asked.json()["confirm"],
        json!(["pal (bob-gh) can use tickets as you"])
    );
    assert!(profile.shares().unwrap().get("app").unwrap().mcp.is_empty());
    let offered = call("POST", "/api/mcp".into(), offer(true)).await;
    assert_eq!(offered.status, 200, "{}", offered.body);
    assert_eq!(offered.json()["server"]["peers"], json!(["pal"]));
    // Changing who may use it: a name that isn't a peer is refused, fewer names ask nothing.
    let server = "/api/mcp/app/tickets".to_owned();
    let unknown = call("PATCH", server.clone(), json!({ "peers": ["nobody"] })).await;
    assert_eq!(unknown.status, 400, "{}", unknown.body);
    assert!(
        unknown.body.contains("no peer named 'nobody'"),
        "{}",
        unknown.body
    );
    let none = call("PATCH", server.clone(), json!({ "peers": [] })).await;
    assert_eq!(none.status, 200, "{}", none.body);
    assert_eq!(none.json()["server"]["peers"], json!([]));
    let asked = call("PATCH", server.clone(), json!({ "peers": ["pal"] })).await;
    assert_eq!(asked.status, 409, "{}", asked.body);
    let named = call(
        "PATCH",
        server,
        json!({ "peers": ["pal"], "confirm": true }),
    )
    .await;
    assert_eq!(named.json()["server"]["peers"], json!(["pal"]));
    let saved = profile.shares().unwrap();
    assert_eq!(saved.get("app").unwrap().mcp["tickets"].peers, ["pal"]);
    agent.shutdown().await;
}

/// Issue #1210: after the upgrade, accountless peers that already used account-backed access
/// are explicitly marked as the owner's once and named in the feed. Existing MCP offers stop
/// for other people's peers, once, and the activity says how to name them again.
#[tokio::test]
async fn after_the_upgrade_existing_mcp_offers_stop_for_other_peoples_peers_with_a_feed_item() {
    let home = tempfile::tempdir().unwrap();
    let app = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let mut shares = profile.shares().unwrap();
    shares.add("app", app.path(), Access::Full).unwrap();
    let mut tickets = proofkin::mcp::McpServer::remote("https://t.example/mcp", false);
    tickets.access = Access::ReadOnly;
    shares.add_mcp("app", "tickets", tickets).unwrap();
    shares.save(&profile.shares_path()).unwrap();
    assert!(
        !std::fs::read_to_string(profile.shares_path())
            .unwrap()
            .contains("mcp_per_peer")
    );
    let peer = |name: &str, github: Option<&str>| TrustedPeer {
        name: name.into(),
        id: SecretKey::generate().public(),
        addrs: Default::default(),
        can_delegate: true,
        can_upgrade: false,
        can_control: false,
        paused: false,
        tasks_per_hour: 10,
        access: Access::ReadOnly,
        shares: vec!["app".into()],
        m365: None,
        own: false,
        github: github.map(str::to_owned),
        agents: Vec::new(),
    };
    profile
        .update_trust(|trust| {
            trust.allow(peer("laptop", None));
            trust.allow(peer("pal", Some("bob-gh")));
            trust.peer_owners_migrated = None;
            Ok(())
        })
        .unwrap();

    let feed = |port: u16, token: String| async move {
        let state = call_ui(port, Some(&token), "GET", "/api/state", Value::Null)
            .await
            .json();
        state["feed"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|item| item["text"].as_str().map(str::to_owned))
            .filter(|text| text.contains("MCP servers run with your accounts"))
            .collect::<Vec<_>>()
    };
    let (agent, port, token) = ui_of(home.path(), "boss").await;
    let said = feed(port, token.clone()).await;
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains("These stopped for other people's peers: app/tickets: pal (bob-gh)."),
        "{}",
        said[0]
    );
    assert!(
        said[0].contains("proofkin mcp peers <folder> <server> <peer> --add --profile boss"),
        "{}",
        said[0]
    );
    let state = call_ui(port, Some(&token), "GET", "/api/state", Value::Null)
        .await
        .json();
    let ownership: Vec<&str> = state["feed"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["text"].as_str())
        .filter(|text| text.contains("are marked as your own"))
        .collect();
    assert_eq!(ownership.len(), 1, "{ownership:?}");
    assert!(ownership[0].contains("laptop"), "{}", ownership[0]);
    agent.shutdown().await;
    let migrated = profile.trust().unwrap();
    assert!(migrated.get_by_name("laptop").unwrap().own);
    assert!(!migrated.get_by_name("pal").unwrap().own);
    assert_eq!(
        proofkin::trust::upgrade_profile_peer_owners(&profile).unwrap(),
        None
    );
    // Said once: the shares remember it, and the next start says nothing more.
    assert!(profile.shares().unwrap().mcp_per_peer);
    assert_eq!(
        proofkin::shares::upgrade_profile_mcp_offers(&profile).unwrap(),
        None
    );
}

/// The allowlist shows what a peer's tasks used of this agent's accounts, with the caps set
/// on it, and **Caps…** in its More… sets them (`PUT /api/trust/{id}/caps`): they replace its caps
/// in the usage file, where the agent reads them for its next task, and the activity says
/// so. No caps removes them, and a peer that isn't on the allowlist is refused (#1212).
#[tokio::test]
async fn the_allowlist_shows_a_peers_usage_and_sets_its_caps() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, token) = ui_of(home.path(), "boss").await;
    let call = |method: &'static str, path: &str, body: Value| {
        let (token, path) = (token.clone(), path.to_owned());
        async move { call_ui(port, Some(&token), method, &path, body).await }
    };
    // The allowlist's peer's usage as the page shows it, and the activity's last line.
    let shown = |state: Value| {
        let said = state["feed"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|i| i["kind"] == "system")
            .and_then(|i| i["text"].as_str())
            .unwrap_or_default()
            .to_owned();
        (state["trusted"][0]["usage"].clone(), said)
    };
    let bob = SecretKey::generate().public();
    let allow = json!({ "ticket": bob.to_string(), "name": "bob" });
    let added = call("POST", "/api/trust", allow).await;
    assert_eq!(added.status, 200, "{}", added.body);

    // What bob's tasks used, as the agent records them.
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    std::fs::create_dir_all(&profile.dir).unwrap();
    let path = profile.peer_usage_path();
    let book = Arc::new(proofkin::peer_usage::UsageBook::new(path));
    let today = proofkin::peer_usage::today();
    let admitted = book.admit(&bob, "bob", today).unwrap().unwrap();
    admitted.finish(None, 40_000).unwrap();
    let used = "1 task · 40 seconds";
    let (usage, _) = shown(fresh_state(port, &token, "/api/state").await);
    assert_eq!(usage["week"], used, "{usage}");
    assert_eq!(usage["caps_text"], "none", "{usage}");

    // Caps… sets them: the usage file keeps them, the peer's Details show them and the
    // activity says so.
    let caps = format!("/api/trust/{bob}/caps");
    let set = json!({ "tasks_per_day": 20, "requests_per_month": 300 });
    let saved = call("PUT", &caps, set.clone()).await;
    assert_eq!(saved.status, 200, "{}", saved.body);
    let answer = json!({ "name": "bob", "caps": set.clone() });
    assert_eq!(saved.json(), answer);
    let words = "20 tasks a day, 300 premium requests a month";
    let (usage, said) = shown(call("GET", "/api/state", Value::Null).await.json());
    assert_eq!(usage["caps"], set, "{usage}");
    assert_eq!(usage["caps_text"], words, "{usage}");
    assert_eq!(usage["week"], used, "{usage}");
    let capped = "Capped what bob's tasks may use of your accounts";
    assert_eq!(said, format!("{capped}: {words}"));
    let kept = book.read().unwrap().requester(&bob).unwrap().caps;
    assert_eq!(
        (kept.tasks_per_day, kept.requests_per_month),
        (Some(20), Some(300))
    );

    // No caps removes them.
    let off = call("PUT", &caps, json!({})).await;
    assert_eq!(off.status, 200, "{}", off.body);
    let (usage, said) = shown(call("GET", "/api/state", Value::Null).await.json());
    assert_eq!(usage["caps_text"], "none", "{usage}");
    assert_eq!(said, "bob's tasks may use your accounts without caps");

    // A peer that isn't on the allowlist is refused, in the dialog's words.
    let stranger = SecretKey::generate().public();
    let unknown = format!("/api/trust/{stranger}/caps");
    let refused = call("PUT", &unknown, json!({})).await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    let error = refused.json()["error"].clone();
    assert_eq!(error, "that peer is not on the allowlist");
    agent.shutdown().await;
}

/// #2622: each allowlist entry says where each of its grants comes from: the default for its
/// kind of peer until Change… sets it otherwise, then set for that peer and modified, with
/// the default its Reset gives it. Reset (`POST /api/trust/{id}/reset`) gives one grant its
/// default and leaves the others; the activity says so, and an unknown peer or setting is
/// refused.
#[tokio::test]
async fn an_allowlist_entry_says_where_its_grants_come_from_and_reset_gives_one_its_default() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, token) = ui_of(home.path(), "boss").await;
    let call = |method: &'static str, path: &str, body: Value| {
        let (token, path) = (token.clone(), path.to_owned());
        async move { call_ui(port, Some(&token), method, &path, body).await }
    };
    let bob = SecretKey::generate().public();
    let allow = json!({ "ticket": bob.to_string(), "name": "bob" });
    let added = call("POST", "/api/trust", allow).await;
    assert_eq!(added.status, 200, "{}", added.body);
    let entry = || async {
        let state = call("GET", "/api/state", Value::Null).await.json();
        state["trusted"][0].clone()
    };
    let fresh = entry().await;
    let origins = &fresh["origins"];
    for setting in [
        "tasks_per_hour",
        "access",
        "shares",
        "can_upgrade",
        "can_control",
    ] {
        let origin = &origins[setting];
        assert_eq!(origin["source"], "default", "{setting}: {origins}");
        assert_eq!(origin["modified"], false, "{setting}");
        assert_eq!(origin["value"], origin["fallback"], "{setting}");
    }
    let default_tasks = origins["tasks_per_hour"]["fallback"].clone();

    // Change… sets its tasks an hour and folders: those are set for bob, the rest aren't.
    let change = json!({ "delegate": true, "shares": [], "access": "read-only",
                         "tasks_per_hour": 1 });
    let changed = call("PUT", &format!("/api/trust/{bob}"), change).await;
    assert_eq!(changed.status, 200, "{}", changed.body);
    let origins = entry().await["origins"].clone();
    for setting in ["tasks_per_hour", "shares"] {
        let origin = &origins[setting];
        assert_eq!(
            (&origin["source"], &origin["level"], &origin["modified"]),
            (&json!("set"), &json!("peer"), &json!(true)),
            "{setting}: {origins}"
        );
        assert_eq!(origin["shown"], "Set for this peer");
    }
    assert_eq!(origins["shares"]["fallback"], json!(["data"]));
    assert_eq!(origins["access"]["source"], "default");

    // Reset gives the tasks an hour its default, and leaves the folders.
    let reset = format!("/api/trust/{bob}/reset");
    let back = call("POST", &reset, json!({ "setting": "tasks_per_hour" })).await;
    assert_eq!(back.status, 200, "{}", back.body);
    let answer = back.json();
    assert_eq!(answer["name"], "bob");
    assert_eq!(answer["origins"]["tasks_per_hour"]["source"], "default");
    let now = entry().await;
    assert_eq!(now["tasks_per_hour"], default_tasks);
    assert_eq!(now["origins"]["shares"]["source"], "set");
    assert_eq!(now["shares"], json!([]));
    let state = call("GET", "/api/state", Value::Null).await.json();
    let said = state["feed"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|i| i["kind"] == "system")
        .and_then(|i| i["text"].as_str())
        .unwrap_or_default()
        .to_owned();
    assert!(
        said.starts_with("Reset tasks_per_hour for bob to its default"),
        "{said}"
    );
    let back = call("POST", &reset, json!({ "setting": "shares" })).await;
    assert_eq!(back.status, 200, "{}", back.body);
    assert_eq!(entry().await["shares"], json!(["data"]));

    // An unknown setting or peer is refused, and changes nothing.
    let wrong = call("POST", &reset, json!({ "setting": "name" })).await;
    assert_eq!(wrong.status, 400, "{}", wrong.body);
    assert!(wrong.json()["error"].is_string());
    let stranger = SecretKey::generate().public();
    let unknown = format!("/api/trust/{stranger}/reset");
    let refused = call("POST", &unknown, json!({ "setting": "access" })).await;
    assert_eq!(refused.status, 404, "{}", refused.body);
    assert_eq!(refused.json()["error"], "not on the allowlist");
    agent.shutdown().await;
}

/// The allowlist holds a Microsoft 365 grant to the CLI's rules but says what is wrong in the
/// dialog's words, without the CLI's flags: it takes label names only, so `unknown` (content
/// with no label information), `off` (which isn't read as `--m365 off`, alone or among other
/// labels, with Work IQ tools or without) and a grant without labels are refused with a 400,
/// whether adding or changing the peer, which keeps the grant it had, in `peers.json` too.
#[tokio::test]
async fn microsoft_365_grants_with_unknown_or_without_labels_are_refused() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, token) = ui_of(home.path(), "boss").await;
    let call = |method: &'static str, path: &str, body: Value| {
        let (token, path) = (token.clone(), path.to_owned());
        async move { call_ui(port, Some(&token), method, &path, body).await }
    };
    let peer = SecretKey::generate().public();
    let (ticket, change) = (peer.to_string(), format!("/api/trust/{peer}"));
    let grant = serde_json::json!({ "labels": ["Public"], "tools": false });
    let body = serde_json::json!({ "ticket": ticket, "name": "pal", "m365": grant });
    let asked = call("POST", "/api/trust", body.clone()).await;
    assert_eq!(asked.status, 409, "{}", asked.body);
    assert_eq!(
        asked.json()["confirm"],
        json!(["pal can receive your Microsoft 365 content labeled Public"])
    );
    let added = call(
        "POST",
        "/api/trust",
        json!({ "own": true, "ticket": ticket, "name": "pal", "m365": grant }),
    )
    .await;
    assert_eq!(added.status, 200, "{}", added.body);
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let before = std::fs::read_to_string(profile.trust_path()).unwrap();
    let unknown = |label: &str| {
        format!(
            "The labels can't include '{label}': it stands for content with no label \
             information, whose sensitivity isn't known, so no peer gets it"
        )
    };
    let off = |label: &str| {
        format!(
            "The labels can't include '{label}': it isn't a label name; to give no \
             Microsoft 365 content, remove the grant"
        )
    };
    let none = "Give at least one label name, e.g. General, Public, unlabeled";
    let cases: [(&[&str], bool, String); 7] = [
        (&["General", "unknown"], true, unknown("unknown")),
        (&["Unknown"], false, unknown("Unknown")),
        (&["off"], false, off("off")),
        (&[" Off "], true, off("Off")),
        (&["General", "OFF"], false, off("OFF")),
        (&[], true, none.to_owned()),
        (&[" ", ""], false, none.to_owned()),
    ];
    for (labels, tools, words) in cases {
        let m365 = serde_json::json!({ "labels": labels, "tools": tools });
        let add_body =
            serde_json::json!({ "ticket": ticket, "name": "pal", "own": true, "m365": m365 });
        let change_body = serde_json::json!({ "m365": m365, "own": true });
        for (method, path, body) in [
            ("POST", "/api/trust", add_body),
            ("PUT", change.as_str(), change_body),
        ] {
            let refused = call(method, path, body).await;
            assert_eq!(refused.status, 400, "{labels:?}: {}", refused.body);
            assert_eq!(refused.json()["error"], words, "{method} {labels:?}");
        }
    }
    let state = call("GET", "/api/state", Value::Null).await.json();
    assert_eq!(state["trusted"][0]["m365"], grant);
    assert_eq!(state["trusted"][0]["own"], true);
    let after = std::fs::read_to_string(profile.trust_path()).unwrap();
    assert_eq!(after, before);
    agent.shutdown().await;
}

/// A fake GitHub that says every account may do the same in every repository.
struct FixedGithub(Mutex<RepoPermission>);

#[async_trait]
impl Permissions for FixedGithub {
    async fn permission(&self, _: &str, _: &str, _: &str) -> anyhow::Result<RepoPermission> {
        Ok(*self.0.lock().unwrap())
    }
}

/// Allowlisting a peer with a linked repository's folder through the web UI's API, or
/// changing a peer's folders to include one, needs the GitHub account the peer proved to
/// read the repository, as a fake GitHub says: otherwise it is refused with why and the
/// allowlist stays as it was. The owner's own peers aren't checked, and a peer whose
/// account can only read gets the folder read-only, as the activity says. Reset of a peer's
/// folders (#2622) is checked the same way.
#[tokio::test]
async fn the_api_shares_a_linked_repository_only_with_peers_whose_github_account_can_read_it() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "alice").unwrap();
    let mut shares = ShareStore::with_data(home.path().join("data"));
    let data = shares.get("data").unwrap().path.clone();
    std::fs::create_dir(home.path().join("app")).unwrap();
    let path = shares
        .add("app", &home.path().join("app"), Access::Full)
        .unwrap()
        .path
        .clone();
    let repo = proofkin::github::Repo {
        name: "app".into(),
        slug: "acme/app".into(),
        host: "github.com".into(),
        path,
        branch: "main".into(),
    };
    proofkin::github::RepoStore { repos: vec![repo] }
        .save(&profile.repos_path())
        .unwrap();
    let [bob, carol, laptop] = [(); 3].map(|_| SecretKey::generate().public().to_string());
    profile
        .update_trust(|trust| {
            // Bob, allowlisted for chat only, proved bob-gh when it connected (#1204).
            trust.allow(serde_json::from_value(json!({ "name": "bob", "id": bob }))?);
            let bob_gh = GithubAccount::parse("bob-gh").unwrap();
            assert!(trust.prove(&bob.parse::<proofkin::EndpointId>()?, &bob_gh, 1));
            // A machine of the owner's own, as `proofkin join` records it.
            trust.allow(serde_json::from_value(json!({
                "name": "laptop", "id": laptop, "own": true,
            }))?);
            Ok(())
        })
        .unwrap();
    let github = Arc::new(FixedGithub(Mutex::new(RepoPermission::None)));
    let mut config = AgentConfig::new("alice", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.shares = shares;
    config.repos_path = Some(profile.repos_path());
    config.repo_access = Some(Arc::new(RepoAccess::new(
        profile.repo_access_path(),
        github.clone(),
        Own::default(),
    )));
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        workspace: home.path().to_path_buf(),
        profile: profile.clone(),
        network: Network::Local,
        serving: true,
        access: Access::ReadOnly,
        providers: vec![Provider::Copilot],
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
    let call = |method: &'static str, path: String, body: Value| {
        let token = token.to_owned();
        async move { call_ui(port, Some(&token), method, &path, body).await }
    };
    let grant = |names: &[&str]| json!({ "delegate": true, "access": "full", "shares": names });
    let allow = |id: &str, name: &str, folders: &[&str]| {
        let mut body = grant(folders);
        body["ticket"] = json!(id);
        body["name"] = json!(name);
        call("POST", "/api/trust".to_owned(), body)
    };

    // Bob's account can't read acme/app; Carol proved no account.
    let refused = allow(&bob, "bob", &["app"]).await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert_eq!(
        refused.json()["error"],
        "bob's GitHub account bob-gh can't read acme/app, so it can't have folder app"
    );
    let no_account = "carol has proven no GitHub account to read acme/app with, so it can't \
                      have folder app";
    let refused = allow(&carol, "carol", &["data", "app"]).await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert_eq!(refused.json()["error"], no_account);
    let trust = profile.trust().unwrap();
    let names: Vec<&str> = trust.peers.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["bob", "laptop"], "the allowlist stays as it was");
    assert!(!trust.get_by_name("bob").unwrap().can_delegate);

    // A folder that holds no linked repository isn't checked; changing Carol's folders to
    // add one is refused the same way.
    let added = allow(&carol, "carol", &["data"]).await;
    assert_eq!(added.status, 200, "{}", added.body);
    let change = call(
        "PUT",
        format!("/api/trust/{carol}"),
        grant(&["data", "app"]),
    )
    .await;
    assert_eq!(change.status, 400, "{}", change.body);
    assert_eq!(change.json()["error"], no_account);
    let trust = profile.trust().unwrap();
    assert_eq!(trust.get_by_name("carol").unwrap().shares, ["data"]);

    // The owner's own machine isn't checked.
    let own = allow(&laptop, "laptop", &["app"]).await;
    assert_eq!(own.status, 200, "{}", own.body);

    // An account that can only read gets the folder read-only, as the activity says.
    *github.0.lock().unwrap() = RepoPermission::Read;
    let added = allow(&bob, "bob", &["app"]).await;
    assert_eq!(added.status, 200, "{}", added.body);
    let state = call("GET", "/api/state".to_owned(), Value::Null)
        .await
        .json();
    let said = state["feed"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["text"].as_str())
        .find(|text| text.starts_with("Allowlisted bob ("))
        .unwrap_or_default()
        .to_owned();
    assert!(
        said.ends_with(
            "; bob's GitHub account bob-gh can only read acme/app, so it gets folder app \
             read-only, without pull request steps)"
        ),
        "{said}"
    );

    // Reset of a peer's folders gives it the data folder, checked the same way once that
    // folder holds a linked repository, and a refusal keeps the folders it had.
    let none = call("PUT", format!("/api/trust/{carol}"), grant(&[])).await;
    assert_eq!(none.status, 200, "{}", none.body);
    let mut repos = proofkin::github::RepoStore::load(&profile.repos_path()).unwrap();
    repos.repos.push(proofkin::github::Repo {
        name: "notes".into(),
        slug: "acme/notes".into(),
        host: "github.com".into(),
        path: data.join("notes"),
        branch: "main".into(),
    });
    repos.save(&profile.repos_path()).unwrap();
    let reset = json!({ "setting": "shares" });
    let refused = call("POST", format!("/api/trust/{carol}/reset"), reset).await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert_eq!(
        refused.json()["error"],
        "carol has proven no GitHub account to read acme/notes with, so it can't have folder \
         data"
    );
    let trust = profile.trust().unwrap();
    assert!(trust.get_by_name("carol").unwrap().shares.is_empty());
    agent.shutdown().await;
}

/// The web UI's switch for a peer (#1308), "This is one of my own machines or agents" in its
/// Change…, marks it as the owner's own through the API: it gets a linked repository's folder
/// without a GitHub check, also after a check refused it, and is no longer another person's.
/// Switched off, it is checked again. A change that marks a peer both as the owner's own and
/// as another person's is refused.
#[tokio::test]
async fn the_web_uis_own_switch_marks_a_peer_as_the_owners_own_and_back() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "alice").unwrap();
    let mut shares = ShareStore::with_data(home.path().join("data"));
    std::fs::create_dir(home.path().join("app")).unwrap();
    let path = shares
        .add("app", &home.path().join("app"), Access::Full)
        .unwrap()
        .path
        .clone();
    let repo = proofkin::github::Repo {
        name: "app".into(),
        slug: "acme/app".into(),
        host: "github.com".into(),
        path,
        branch: "main".into(),
    };
    proofkin::github::RepoStore {
        repos: vec![repo.clone()],
    }
    .save(&profile.repos_path())
    .unwrap();
    let github = Arc::new(FixedGithub(Mutex::new(RepoPermission::None)));
    let mut config = AgentConfig::new("alice", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.shares = shares;
    config.repos_path = Some(profile.repos_path());
    let access = Arc::new(RepoAccess::new(
        profile.repo_access_path(),
        github,
        Own::default(),
    ));
    config.repo_access = Some(access.clone());
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        workspace: home.path().to_path_buf(),
        profile: profile.clone(),
        network: Network::Local,
        serving: true,
        access: Access::ReadOnly,
        providers: vec![Provider::Copilot],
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
    let call = |method: &'static str, path: String, body: Value| {
        let token = token.to_owned();
        async move { call_ui(port, Some(&token), method, &path, body).await }
    };
    let boss = SecretKey::generate().public();
    let added = call(
        "POST",
        "/api/trust".to_owned(),
        json!({
            "ticket": boss.to_string(),
            "name": "boss",
            "delegate": true,
            "access": "workspace-write",
            "shares": ["data"],
            "other_person": true,
        }),
    )
    .await;
    assert_eq!(added.status, 200, "{}", added.body);
    let change = |own: Option<bool>, other: Option<bool>| {
        let mut body = json!({
            "delegate": true,
            "access": "workspace-write",
            "shares": ["data", "app"],
        });
        if let Some(own) = own {
            body["own"] = json!(own);
        }
        if let Some(other) = other {
            body["other_person"] = json!(other);
        }
        call("PUT", format!("/api/trust/{boss}"), body)
    };
    let no_account = "boss has proven no GitHub account to read acme/app with, so it can't \
                      have folder app";
    let refused = change(None, None).await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert_eq!(refused.json()["error"], no_account);
    let both = change(Some(true), Some(true)).await;
    assert_eq!(both.status, 400, "{}", both.body);
    assert_eq!(
        both.json()["error"],
        "a peer can't be both one of your own and another person's: untick one"
    );

    // Switched on: the owner's own, with the folder, and its pull request steps pass.
    let marked = change(Some(true), None).await;
    assert_eq!(marked.status, 200, "{}", marked.body);
    let saved = profile.trust().unwrap();
    let entry = saved.get(&boss).unwrap();
    assert!(entry.own && entry.shares.contains(&"app".to_owned()));
    assert!(!saved.is_other_person(&boss));
    let live = agent.trusted();
    assert!(live.get(&boss).unwrap().own && !live.is_other_person(&boss));
    let app = agent.shares().get("app").cloned().unwrap();
    let repos = [repo];
    access.gate(&live, &boss, &app, &repos, true).await.unwrap();
    let state = call("GET", "/api/state".to_owned(), Value::Null)
        .await
        .json();
    let listed = state["trusted"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "boss")
        .unwrap()
        .clone();
    assert_eq!(listed["own"], true, "{listed}");

    // Switched off, it is checked again: without an account it can't keep the folder.
    let unmarked = change(Some(false), None).await;
    assert_eq!(unmarked.status, 400, "{}", unmarked.body);
    assert_eq!(unmarked.json()["error"], no_account);
    let data_only = json!({
        "delegate": true,
        "access": "workspace-write",
        "shares": ["data"],
        "own": false,
    });
    let data_only = call("PUT", format!("/api/trust/{boss}"), data_only).await;
    assert_eq!(data_only.status, 200, "{}", data_only.body);
    assert!(!profile.trust().unwrap().get(&boss).unwrap().own);
    assert!(!agent.trusted().get(&boss).unwrap().own);
    agent.shutdown().await;
}

/// The allowlist dialog offers a peer's Microsoft 365 grant after its folders: receiving
/// Microsoft 365 content, the sensitivity labels it may receive (what `unlabeled` means, and
/// that content without label information never goes to a peer) and Work IQ tools; each of
/// those fields app.js looks up is there.
#[tokio::test]
async fn the_allowlist_dialog_offers_the_microsoft_365_grant_after_the_folders() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, _token) = solo_ui(home.path()).await;
    let host = format!("127.0.0.1:{port}");
    let page = request(port, "GET", "/", &host, None, None).await.body;
    let at = |needle: &str| page.find(needle).expect(needle);
    let folders = at(r#"id="shares-field""#);
    let grant = at(r#"<fieldset class="field m365-grant" id="m365-field">"#);
    let error = at(r#"id="add-error""#);
    assert!(at(r#"<dialog id="add-dialog""#) < folders);
    assert!(folders < grant && grant < error);
    assert!(
        page.contains(r#"id="add-own""#)
            && page.contains("This is one of my own machines or agents"),
        "the dialog must let the owner distinguish an accountless peer"
    );
    let fieldset = &page[grant..grant + page[grant..].find("</fieldset>").unwrap()];
    for words in [
        "Let this peer receive Microsoft 365 content (Work IQ)",
        "<span>Sensitivity labels it may receive</span>",
        r#"placeholder="General, Public, unlabeled…""#,
        r#"<span class="mono">unlabeled</span> allows content with no label"#,
        "content without label information never goes to a peer",
        "Its tasks may also use this agent's Work IQ (read only)",
    ] {
        assert!(fieldset.contains(words), "{words}: {fieldset}");
    }
    // An element app.js looks up that isn't on the page stops it starting.
    let app = request(port, "GET", "/app.js", &host, None, None)
        .await
        .body;
    let ids = regex::Regex::new(r##""#((?:add-)?m365[\w-]*)""##)
        .unwrap()
        .captures_iter(&app)
        .map(|c| c[1].to_owned())
        .collect::<std::collections::BTreeSet<_>>();
    assert!(ids.len() >= 4, "{ids:?}");
    for id in &ids {
        assert!(
            fieldset.contains(&format!(r#"id="{id}""#)),
            "#{id} isn't in the grant's fields"
        );
    }
    agent.shutdown().await;
}
