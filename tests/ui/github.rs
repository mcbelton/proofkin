// The tests of GitHub: its state and accounts, the sign-in page, `proofkin pr`, merging after a
// review, and the cards of a failing main.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

/// Runs one part of tests/fix_main_cards.test.cjs (#1879) in node.
fn fix_main_cards_case(part: &str) {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fix_main_cards.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(part)
        .output()
        .expect("node must be installed to run the Fix main first card tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #1879: the Health card says "main is failing (#7): plan 41, 2 pull requests held" for
/// a repository whose main is failing and "flaky: #8" for a flaky issue, first, each with a
/// link to its issue; nothing when no main is failing.
#[test]
fn the_health_card_says_which_main_is_failing_and_which_issue_is_flaky() {
    fix_main_cards_case("health");
}

/// Issue #1879: a held pull request's card says "held: main is failing (#7)" and offers its
/// owner Merge anyway…, which asks first, says "Releasing…" while it releases only that pull
/// request, then that it was released; a refusal shows in the agent's words. A pull request
/// that isn't held, a peer's, or one whose plan doesn't run has none.
#[test]
fn a_held_pull_requests_card_says_main_is_failing_and_offers_merge_anyway() {
    fix_main_cards_case("held");
}

/// Issue #1879: a plan the boss drafted from a P0 issue links that issue on its card first, as
/// P0 issue #N, and not again as its step's issue.
#[test]
fn a_plan_drafted_from_a_p0_issue_links_it_on_its_card() {
    fix_main_cards_case("plan");
}

/// `GET /api/github` answers within 100 ms while its refresh runs a GitHub CLI that takes 2 s:
/// with the profile's account at once, and the GitHub CLI's accounts and the task branches from
/// what the last refresh found, with when. Once that has gone stale a request starts one refresh
/// in the background, and what it finds, such as a scope granted and the task branch of a
/// repository linked since, replaces the old state (#3180).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_github_state_answers_at_once_from_its_last_state_and_refreshes_it_in_the_background() {
    use proofkin::github::{Repo, RepoStore};

    let _timed = TIMED.lock().await;
    let fixture = TrackerFixture::new();
    let hosts = |scopes: &str| {
        json!({ "hosts": { "github.com": [
            { "state": "success", "login": "alice", "active": true, "scopes": scopes },
        ] } })
        .to_string()
    };
    let hosts_file = fixture.home.path().join("hosts.json");
    std::fs::write(&hosts_file, hosts("repo")).unwrap();
    let (mut child, port, auth, _) = fixture
        .start_ui_with(&[
            ("PROOFKIN_TRACKER_SETTLE_SECS", "0"),
            ("PROOFKIN_TEST_STATE_MAX_AGE_MS", TRACKER_STATE_MAX_AGE_MS),
        ])
        .await;
    let warm = call_ui(port, Some(&auth), "GET", "/api/inbox", Value::Null).await;
    assert_eq!(warm.status, 200, "{}", warm.body);
    fixture.slow_gh(2000);
    let status = "auth status --json hosts";
    let scopes = |state: &Value| state["accounts"][0]["scopes"].clone();

    for _ in 0..5 {
        let first = fast_answer(port, &auth, "/api/github").await;
        assert_eq!(first["account"]["user"], "alice", "{first:#}");
        assert_eq!(first["accounts"], json!([]), "no state yet: {first:#}");
        assert_eq!(first["state_at_ms"], Value::Null);
        assert_eq!(first["state_refreshing"], true);
    }
    let found = answer_until(port, &auth, "/api/github", "the slow refresh", |s| {
        !s["state_at_ms"].is_null()
    })
    .await;
    assert_eq!(found["accounts"][0]["login"], "alice", "{found:#}");
    assert_eq!(scopes(&found), json!(["repo"]));
    assert_eq!(found["repos"], json!([]));
    assert_eq!(found["state_refreshing"], false);
    assert_eq!(fixture.gh_calls(status), 1);
    let at = found["state_at_ms"].as_u64().unwrap();

    std::fs::write(&hosts_file, hosts("repo,project")).unwrap();
    let clone = git_repo();
    git(clone.path(), &["branch", "p2p/boss/1-1"]);
    RepoStore {
        repos: vec![Repo {
            name: "app".into(),
            path: clone.path().to_path_buf(),
            slug: "acme/app".into(),
            host: "github.com".into(),
            branch: "main".into(),
        }],
    }
    .save(&fixture.profile.repos_path())
    .unwrap();
    let max_age: u64 = TRACKER_STATE_MAX_AGE_MS.parse().unwrap();
    tokio::time::sleep(Duration::from_millis(max_age + 100)).await;
    for _ in 0..5 {
        let stale = fast_answer(port, &auth, "/api/github").await;
        assert_eq!(scopes(&stale), json!(["repo"]), "the last state: {stale:#}");
        assert_eq!(stale["repos"][0]["name"], "app", "linked shows at once");
        assert_eq!(stale["repos"][0]["branches"], json!([]));
        assert_eq!(stale["state_at_ms"], at);
        assert_eq!(stale["state_refreshing"], true);
    }
    let refreshed = answer_until(port, &auth, "/api/github", "the scope and branch", |s| {
        s["repos"][0]["branches"][0]["name"] == "p2p/boss/1-1"
    })
    .await;
    assert_eq!(scopes(&refreshed), json!(["repo", "project"]));
    assert!(
        refreshed["state_at_ms"].as_u64().unwrap() > at,
        "{refreshed:#}"
    );
    assert_eq!(refreshed["state_refreshing"], false);
    assert_eq!(fixture.gh_calls(status), 2, "one refresh at a time");
    child.kill().await.unwrap();
}

/// `proofkin pr merge <number|url> --profile boss` asks the profile's running web UI, where
/// its plans run, to try again a merge the boss left to its owner (#1132); with none running
/// it fails and says how to start one.
#[test]
fn proofkin_pr_merge_needs_the_running_web_ui_of_the_profile() {
    let home = tempfile::tempdir().unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
        .args(["pr", "merge", "7", "--profile", "boss"])
        .env("PROOFKIN_HOME", home.path())
        .env("PROOFKIN_SECRET_STORE", "file")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(
        stderr.contains("no web UI of 'boss' is running")
            && stderr.contains("to ask the boss to try a merge again"),
        "{stderr}"
    );
}

/// `proofkin pr approvals <number|url> --profile boss` asks the profile's running web UI,
/// where its plans run, what a pull request still needs approved (#1126); with none running
/// it fails and says how to start one.
#[test]
fn proofkin_pr_approvals_needs_the_running_web_ui_of_the_profile() {
    let home = tempfile::tempdir().unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
        .args(["pr", "approvals", "7", "--profile", "boss"])
        .env("PROOFKIN_HOME", home.path())
        .env("PROOFKIN_SECRET_STORE", "file")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(
        stderr.contains("no web UI of 'boss' is running")
            && stderr.contains("to show a pull request's approvals"),
        "{stderr}"
    );
}

/// The page at a host that needs a GitHub sign-in: why it asks, the code with the link to
/// github.com/login/device, what happens next, Cancel, the agent's refusals in its words, and
/// focus where the next step is (tests/github_sign_in.test.cjs, run in node).
#[test]
fn the_github_sign_in_page_shows_the_code_where_to_enter_it_and_why() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("github_sign_in.test.cjs"))
        .arg(root.join("ui").join("app.js"))
        .output()
        .expect("node must be installed to run the GitHub sign-in page tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The GitHub CLI accounts in `GET /api/start`'s answer, by login.
fn start_logins(start: &Value) -> Vec<&str> {
    start["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["login"].as_str().unwrap())
        .collect()
}

/// `gh auth status --json hosts` as the fake GitHub CLI answers it: each of `logins` signed in
/// at github.com.
fn auth_status(logins: &[&str]) -> String {
    let accounts: Vec<Value> = logins
        .iter()
        .enumerate()
        .map(|(i, login)| {
            json!({
                "state": "success",
                "login": login,
                "active": i == 0,
                "scopes": "repo, read:org, project",
            })
        })
        .collect();
    json!({ "hosts": { "github.com": accounts } }).to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repo_accounts_answers_from_its_last_state_while_the_cli_is_blocked() {
    let _timed = TIMED.lock().await;
    let fixture = TrackerFixture::new();
    let home = fixture.home.path();
    let status = home.join("auth-status.json");
    std::fs::write(&status, auth_status(&["alice"])).unwrap();
    let (mut child, port, token, _) = fixture
        .start_ui_with(&[("PROOFKIN_TEST_STATE_MAX_AGE_MS", "3600000")])
        .await;
    let path = "/api/repo-accounts";
    let mut events = ui_events(port, "/api/events", &token).await;
    assert_eq!(
        fast_answer(port, &token, path).await,
        json!({
            "default": null, "hosts": [], "repos": [], "trackers": [], "events": [],
            "state_at_ms": null, "state_refreshing": true,
        })
    );
    let mut last = settled_state(port, &token, path).await;
    let first = event_where(&mut events, |e| e["type"] == "repo-accounts").await;
    assert_eq!(first["accounts"], last);
    assert_eq!(last["default"]["user"], "alice");
    assert_eq!(last["hosts"][0]["accounts"][0]["signed_in"], true);
    assert_eq!(last["hosts"][0]["accounts"].as_array().unwrap().len(), 1);

    let gate = home.join("block-auth-status");
    std::fs::write(&gate, "").unwrap();
    std::fs::write(&status, auth_status(&["alice", "bob"])).unwrap();
    last["state_refreshing"] = json!(true);
    assert_eq!(
        fast_answer(port, &token, "/api/repo-accounts?refresh=1").await,
        last
    );
    wait_until("the account refresh reached gh auth status", || {
        home.join("auth-status-blocked").exists()
    })
    .await;
    // The CLI cannot finish until every read has answered within its own 100 ms budget.
    for _ in 0..10 {
        assert_eq!(fast_answer(port, &token, path).await, last);
    }
    std::fs::remove_file(gate).unwrap();
    let refreshed = settled_state(port, &token, path).await;
    let changed = event_where(&mut events, |e| e["type"] == "repo-accounts").await;
    assert_eq!(changed["accounts"], refreshed);
    assert_eq!(refreshed["hosts"][0]["accounts"][1]["login"], "bob");
    assert_eq!(fixture.gh_calls("auth status --json hosts"), 2);
    child.kill().await.unwrap();
}

/// Issue #4770: merging only after a worker reviewed the head is off, with a limit of 60 minutes,
/// until the owner changes either with the command or the web UI, which show the same, for that
/// linked repository alone. The repositories that Settings reads say it too, and again once it
/// was changed there.
#[tokio::test]
async fn merging_after_a_review_round_trips_between_the_web_ui_and_the_cli() {
    let fixture = release_fixture();
    let cli = async |args: &[&str]| {
        fixture
            .command(&["repo", "merge-after-review", "--repo", "app"])
            .args(["--profile", "boss"])
            .args(args)
            .output()
            .await
            .unwrap()
    };
    let home = fixture.home.path().join("profiles");
    let (agent, port, token) = ui_of(&home, "boss").await;
    let path = "/api/repos/app/merge-after-review";
    let call = |method, path, body| call_ui(port, Some(&token), method, path, body);
    let settings = |on: bool, minutes: u32| json!({"merge_after_peer_review": on, "peer_review_limit_minutes": minutes});
    let read = call("GET", path, Value::Null).await;
    assert_eq!(read.status, 200, "{}", read.body);
    assert_eq!(read.json(), settings(false, 60));

    let on = cli(&["on"]).await;
    assert!(on.status.success(), "{on:?}");
    let read = call("GET", path, Value::Null).await;
    assert_eq!(read.json(), settings(true, 60));
    let limit = cli(&["--limit", "15"]).await;
    assert!(limit.status.success(), "{limit:?}");
    let read = call("GET", path, Value::Null).await;
    assert_eq!(read.json(), settings(true, 15));
    let shown = async || {
        let state = settled_state(port, &token, "/api/repo-accounts").await;
        let repos = state["repos"].as_array().unwrap().clone();
        ["app", "web"].map(|folder| {
            let row = repos.iter().find(|row| row["folder"] == folder).unwrap();
            assert_eq!(row["repo"], format!("github.com/acme/{folder}"));
            json!({
                "merge_after_peer_review": row["merge_after_peer_review"],
                "peer_review_limit_minutes": row["peer_review_limit_minutes"],
            })
        })
    };
    assert_eq!(shown().await, [settings(true, 15), settings(false, 60)]);

    let body = json!({"peer_review_limit_minutes": 90});
    let denied = call_ui(port, None, "PUT", path, body.clone()).await;
    assert_eq!(denied.status, 401);
    let saved = call("PUT", path, body).await;
    assert_eq!(saved.status, 200, "{}", saved.body);
    assert_eq!(saved.json(), settings(true, 90));
    assert_eq!(shown().await, [settings(true, 90), settings(false, 60)]);
    let shown = cli(&[]).await;
    let said = String::from_utf8(shown.stdout).unwrap();
    assert!(said.contains("90"), "{said}");
    for body in [
        json!({}),
        json!({"peer_review_limit_minutes": 0}),
        json!({"merge_after_peer_review": null}),
        json!({"merge_after_review": true}),
    ] {
        let bad = call("PUT", path, body).await;
        assert_eq!(bad.status, 400, "{}", bad.body);
        assert!(bad.json()["error"].is_string());
    }
    assert!(!cli(&["--limit", "0"]).await.status.success());
    let off = call("PUT", path, json!({"merge_after_peer_review": false})).await;
    assert_eq!(off.json(), settings(false, 90));

    let other = call("GET", "/api/repos/web/merge-after-review", Value::Null).await;
    assert_eq!(other.json(), settings(false, 60));
    let unknown = call("GET", "/api/repos/nope/merge-after-review", Value::Null).await;
    assert_eq!(unknown.status, 404);
    agent.shutdown().await;
}
