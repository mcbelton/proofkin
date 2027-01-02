// The tests of trackers: linking GitHub and Azure Boards, their state and sync, the backlog, and
// the board's items with Plan it and suggestions.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

/// Runs one section of tests/tracker_boards.test.cjs (#1891) in node.
fn tracker_boards_case(section: &str) {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/tracker_boards.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the Azure Boards tracker tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert_eq!(stdout.trim(), format!("ok: {section}"));
}

/// Issue #1891: the tracker link in Settings takes an Azure DevOps project
/// (`ado:<organization>/<project>`) as well as a GitHub repository, without a GitHub sign-in:
/// the dialog asks the type of its runs' work items instead of a board and says the repository
/// account reaches its Azure Boards with Work Items (Read & write); the card shows the project,
/// that type and that account, and why it can't reach them; the agent's refusal shows inline.
#[test]
fn the_tracker_link_in_settings_takes_an_azure_devops_project_with_its_work_item_type() {
    tracker_boards_case("settings");
}

/// Issue #1891: a run tracked in Azure Boards links its work item and its steps' Tasks where a
/// run tracked on GitHub links its issue and their sub-issues: the evidence run's dialog and
/// its graph, a step's card and its plan's card.
#[test]
fn a_run_tracked_in_azure_boards_links_its_work_item_and_its_steps_tasks() {
    tracker_boards_case("links");
}

/// Issue #1891: the Plans view's card names a plan's work item in Azure Boards, and a wait on
/// a GitHub issue never takes a work item of the same number for it.
#[test]
fn the_plans_view_names_a_work_item_and_never_takes_it_for_a_waited_github_issue() {
    tracker_boards_case("plans");
}

/// Issue #1891: a plan's tracking choice says what running it makes in Azure Boards, looks
/// nothing up on GitHub, and says such a run works on no GitHub issue but on a work item of the
/// project, by its number; the Kind note, about GitHub's labels and issue types, isn't shown for
/// it.
#[test]
fn the_plans_tracking_choice_says_what_a_run_tracked_in_azure_boards_gets() {
    tracker_boards_case("composer");
}

/// Issue #1891: Plan › Draft with a model… takes an existing work item in Azure Boards
/// (`ado:<organization>/<project>#N`) where it takes a GitHub issue, without a GitHub sign-in:
/// its hint says what the model gets of it and what reading it needs, what isn't one is refused
/// on the field before anything is sent, and one the agent can't read is said by the field, why
/// in the agent's words, keeping what was typed.
#[test]
fn plan_draft_takes_a_work_item_and_says_by_its_field_why_it_cant_be_read() {
    tracker_boards_case("draft");
}

/// Issue #1891: the tracking choice of a plan that works on a work item, as Plan › Draft writes
/// it, shows the work item as it shows an issue, linked, in its project's Azure Boards even
/// without a GitHub sign-in or a tracker link, and keeps the run in that project when another
/// choice is made.
#[test]
fn a_drafted_plans_work_item_shows_in_its_tracking_choice_as_an_issue_does() {
    tracker_boards_case("workitem");
}

/// Issue #2814: Add existing issues asks what to add (the open issues not on the board by
/// default, issue numbers or everything), counts it before adding anything, and starts it in
/// the agent; the Tracker card shows how far it is with Stop, after a refresh too, and keeps
/// what it did once it ended.
#[test]
fn add_existing_issues_counts_the_choice_first_and_shows_its_progress_and_result_on_the_card() {
    tracker_boards_case("add");
}

#[tokio::test]
async fn backlog_routes_keep_repository_settings_and_report_github_blockers_to_the_cli() {
    use serde_json::json;

    let fixture = TrackerFixture::new();
    fixture.tracker(&["link", "acme/backlog"]).await;
    let (mut child, port, auth) = fixture.start_ui("0").await;
    let call = |method, path, body| call_ui(port, Some(&auth), method, path, body);
    let path = "/api/tracker/backlog";
    let set = |body| call("PUT", path, body);
    let status = || call("GET", path, Value::Null);
    let first = set(json!({"enabled": true})).await.json();
    assert_eq!(first["settings"]["set_size"], 5);
    assert_eq!(first["settings"]["gap_secs"], 60);
    assert_eq!(first["settings"]["wait_for_release"], false);
    assert_eq!(first["settings"]["grace_secs"], 2700);
    assert_eq!(first["settings"]["auto_draft"], true);
    for bad in [
        json!({"set_size": 0}),
        json!({"set_size": 11}),
        json!({"next": [0]}),
        json!({"order": "unknown"}),
    ] {
        let refused = set(bad).await;
        assert_eq!(refused.status, 400, "{}", refused.body);
        assert!(refused.json()["error"].is_string());
    }
    let changed = set(json!({
        "order": "manual", "manual": [7, 8], "next": [8], "set_size": 1,
        "gap_secs": 15, "grace_secs": 0, "wait_for_release": true, "auto_draft": false
    }))
    .await
    .json();
    assert_eq!(changed["settings"]["enabled"], true);
    let other = call("GET", "/api/tracker/backlog?repo=acme%2Fother", Value::Null)
        .await
        .json();
    assert_eq!(other["settings"]["enabled"], false);
    let waiting = status().await.json();
    assert_eq!(waiting["current"], json!([]));
    assert_eq!(waiting["waiting"][0]["number"], 8);
    assert_eq!(waiting["waiting"][0]["reason"], "person");
    assert_eq!(waiting["waiting"][0]["until_unix"], Value::Null);
    assert_eq!(waiting["waiting"][1]["reason"], "set");
    assert_eq!(set(json!({"paused": true})).await.status, 200);
    assert_eq!(status().await.json()["waiting"][0]["reason"], "paused");
    let resumed = set(json!({"paused": false, "auto_draft": true, "grace_secs": 2700}))
        .await
        .json();
    assert_eq!(resumed["settings"]["next"], json!([8]));
    let block = |blocked: bool| {
        call(
            "PUT",
            "/api/tracker/backlog/8/blocked-by",
            json!({
                "blocker": {"repo": "acme/lib", "number": 8}, "blocked": blocked,
            }),
        )
    };
    assert_eq!(block(true).await.status, 200);
    let blocked = status().await.json();
    assert_eq!(blocked["waiting"][0]["reason"], "blocked_by");
    assert_eq!(blocked["waiting"][0]["issues"][0]["repo"], "acme/lib");
    assert_eq!(blocked["waiting"][1]["number"], 7);
    assert_eq!(blocked["waiting"][1]["reason"], "person");
    let cli = fixture.tracker(&["backlog", "status"]).await;
    assert!(
        cli.contains("blocked by acme/lib#8") && cli.contains("waiting for a plan until"),
        "{cli}"
    );
    assert_eq!(block(false).await.status, 200);
    let free = status().await.json();
    assert_eq!(free["waiting"][0]["number"], 8);
    assert_eq!(free["waiting"][0]["reason"], "person");
    assert_eq!(set(json!({"enabled": false})).await.status, 200);
    assert_eq!(status().await.json()["waiting"][0]["reason"], "off");
    child.kill().await.unwrap();
}

#[tokio::test]
async fn backlog_plan_routes_check_edits_and_only_approve_the_reviewed_text() {
    use serde_json::json;

    let fixture = TrackerFixture::new();
    let (mut child, port, auth) = fixture.start_ui("0").await;
    let call = |method, path, body| call_ui(port, Some(&auth), method, path, body);
    let path = "/api/tracker/backlog/7/plan?repo=acme%2Fbacklog";
    let approve = |text: &str| {
        call(
            "POST",
            "/api/tracker/backlog/7/plan/approve?repo=acme%2Fbacklog",
            json!({"text": text}),
        )
    };
    let save = |text: &str| call("PUT", path, json!({"text": text}));
    assert_eq!(
        call("GET", path, Value::Null).await.json()["plan"],
        Value::Null
    );
    let valid = "track: off\r\nretro: off\r\nreview approve @me Read the brief  \r\n";
    let unverified = "claim: C-1 x\nreview approve @me Read the brief";
    let bad = call(
        "PUT",
        path,
        json!({"text": unverified, "approved": true, "check": []}),
    )
    .await;
    assert_eq!(bad.status, 400);
    let saved = save(unverified).await.json();
    assert_eq!(saved["plan"]["approved"], false);
    assert!(
        saved["plan"]["check"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["code"] == "unproven-claim")
    );
    let refused = approve(unverified).await;
    assert_eq!(refused.status, 400);
    assert!(
        refused.body.contains("will end unverified"),
        "{}",
        refused.body
    );
    assert_eq!(save(valid).await.json()["plan"]["text"], valid);
    let approved = approve(valid).await;
    assert_eq!(approved.status, 200, "{}", approved.body);
    assert_eq!(approved.json()["plan"]["approved"], true);
    fixture
        .tracker(&["backlog", "on", "--repo", "acme/backlog"])
        .await;
    let going = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            if let Some(plan) =
                proofkin::ui::plans_going(&fixture.profile.runs_in_progress_dir()).pop()
            {
                return plan;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the backlog started the local approval step");
    assert_eq!(going.text, valid);
    let status = call(
        "GET",
        "/api/tracker/backlog?repo=acme%2Fbacklog",
        Value::Null,
    )
    .await
    .json();
    assert_eq!(status["current"], json!([7]));
    let edit = "review approve @me Read the revised brief";
    std::fs::write(fixture.home.path().join("edit.plan"), edit).unwrap();
    fixture
        .tracker(&[
            "backlog",
            "plan",
            "7",
            "edit.plan",
            "--repo",
            "acme/backlog",
        ])
        .await;
    let kept = call("GET", path, Value::Null).await.json();
    assert_eq!(kept["plan"]["approved"], false);
    assert_eq!(kept["plan"]["text"], edit);
    let stale = approve(valid).await;
    assert_eq!(stale.status, 400);
    assert!(stale.body.contains("plan changed"));
    let broken = "not a valid step";
    let checked = save(broken).await.json();
    assert_eq!(checked["plan"]["check"][0]["error"], true);
    assert_eq!(approve(broken).await.status, 400);
    child.kill().await.unwrap();
}

#[tokio::test]
async fn backlog_plans_are_saved_and_approved_by_a_peers_real_name_when_shown_by_another() {
    use serde_json::json;

    let fixture = TrackerFixture::new();
    fixture.tracker(&["link", "acme/backlog"]).await;
    let peer = signoff_peer("devbox-office2", iroh::SecretKey::generate().public());
    proofkin::trust::TrustStore::update(&fixture.profile.trust_path(), |trust| {
        trust.allow(peer);
        Ok(())
    })
    .unwrap();
    let allowed = ["devbox-office2".to_owned()];
    fixture
        .profile
        .set_peer_name("devbox-office2", "Office 2", &allowed)
        .unwrap();
    let shown = "review @Office 2 Read the brief";
    let real = "review @devbox-office2 Read the brief";
    std::fs::write(fixture.home.path().join("shown.plan"), shown).unwrap();
    fixture
        .tracker(&["backlog", "plan", "7", "shown.plan"])
        .await;
    fixture
        .tracker(&["backlog", "approve", "7", "shown.plan"])
        .await;
    let printed = fixture.tracker(&["backlog", "plan", "7"]).await;
    assert!(
        printed.contains(real) && printed.contains("Approved"),
        "{printed}"
    );

    let (mut child, port, auth) = fixture.start_ui("0").await;
    let call = |method, path, body| call_ui(port, Some(&auth), method, path, body);
    let path = "/api/tracker/backlog/8/plan";
    let saved = call("PUT", path, json!({"text": shown})).await;
    assert_eq!(saved.status, 200, "{}", saved.body);
    assert_eq!(saved.json()["plan"]["text"], real);
    let approve = "/api/tracker/backlog/8/plan/approve";
    for text in [shown, real] {
        let approved = call("POST", approve, json!({"text": text})).await;
        assert_eq!(approved.status, 200, "{}", approved.body);
        assert_eq!(approved.json()["plan"]["text"], real);
    }
    child.kill().await.unwrap();
}

#[tokio::test]
async fn backlog_status_leaves_out_plans_that_run_for_another_hosts_repository_of_that_name() {
    use serde_json::json;

    let fixture = TrackerFixture::new();
    fixture.tracker(&["link", "acme/backlog"]).await;
    let (mut child, port, auth) = fixture.start_ui("0").await;
    let call = |method, path, body| call_ui(port, Some(&auth), method, path, body);
    let text = "tracker: git.example.org/acme/backlog\ntrack: acme/backlog#7\n\
                review approve @me Read it";
    let started = call("POST", "/api/plans", json!({"text": text})).await;
    assert_eq!(started.status, 200, "{}", started.body);
    let going = || !proofkin::ui::plans_going(&fixture.profile.runs_in_progress_dir()).is_empty();
    tokio::time::timeout(Duration::from_secs(60), async {
        while !going() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the plan runs until its sign-off");
    let status = call("GET", "/api/tracker/backlog", Value::Null)
        .await
        .json();
    assert!(going(), "the plan still runs");
    let waiting = status["waiting"].as_array().unwrap();
    assert!(waiting.iter().any(|item| item["number"] == 7), "{status}");
    child.kill().await.unwrap();
}

#[tokio::test]
async fn backlog_cli_controls_and_checks_plans_without_a_running_ui_and_reports_empty_status() {
    let fixture = TrackerFixture::new();
    fixture.tracker(&["link", "acme/backlog"]).await;
    let empty = fixture
        .tracker(&["backlog", "status", "--repo", "acme/empty"])
        .await;
    assert!(
        empty.lines().any(|s| s == "No backlog items to show."),
        "{empty}"
    );
    let bad = fixture
        .command(&[
            "tracker",
            "backlog",
            "on",
            "--set-size",
            "11",
            "--profile",
            "boss",
        ])
        .output()
        .await
        .unwrap();
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("between 1 and 10"));
    fixture
        .tracker(&[
            "backlog",
            "on",
            "--order",
            "manual",
            "--manual",
            "8,7",
            "--next",
            "7",
            "--set-size",
            "10",
            "--gap-secs",
            "20",
            "--grace-secs",
            "0",
            "--wait-for-release",
            "on",
            "--auto-draft",
            "off",
        ])
        .await;
    fixture.tracker(&["backlog", "pause"]).await;
    let paused = fixture.tracker(&["backlog", "status"]).await;
    assert!(paused.contains("issue 7: paused"), "{paused}");
    fixture.tracker(&["backlog", "resume"]).await;
    fixture.tracker(&["backlog", "blocked-by", "7", "#8"]).await;
    let blocked = fixture.tracker(&["backlog", "status"]).await;
    for expected in [
        "blocked by #8",
        "automatic drafting off",
        "set size 10",
        "gap 20s",
        "wait for release on",
        "grace 0s",
        "Hand order: #8, #7",
        "Next list: #7",
    ] {
        assert!(blocked.contains(expected), "{blocked}");
    }
    fixture
        .tracker(&["backlog", "blocked-by", "7", "8", "--remove"])
        .await;
    let file = fixture.home.path().join("ready.plan");
    let text = "track: #7\nreview approve @me Accept the brief";
    std::fs::write(&file, text).unwrap();
    fixture
        .tracker(&["backlog", "plan", "7", "ready.plan"])
        .await;
    fixture
        .tracker(&["backlog", "approve", "7", "ready.plan"])
        .await;
    let shown = fixture.tracker(&["backlog", "plan", "7"]).await;
    assert!(
        shown.contains(text) && shown.contains("Approved"),
        "{shown}"
    );
    let ready = fixture.tracker(&["backlog", "status"]).await;
    assert!(ready.contains("Next: start #7"), "{ready}");
    std::fs::write(file, "claim: C-1 x\nreview approve @me Accept the brief").unwrap();
    let edited = fixture
        .tracker(&["backlog", "plan", "7", "ready.plan"])
        .await;
    assert!(
        edited.contains("Not approved") && edited.contains("will end unverified"),
        "{edited}"
    );
    let refused = fixture
        .command(&[
            "tracker",
            "backlog",
            "approve",
            "7",
            "ready.plan",
            "--profile",
            "boss",
        ])
        .output()
        .await
        .unwrap();
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("will end unverified"));
    fixture.tracker(&["backlog", "off"]).await;
    let off = fixture.tracker(&["backlog", "status"]).await;
    assert!(off.contains("issue 7: backlog off"), "{off}");
}

#[tokio::test]
async fn tasks_tracker_cli_links_reports_and_unlinks_its_own_repository() {
    let fixture = TrackerFixture::new();
    fixture.tracker(&["link", "acme/app"]).await;
    let link = fixture
        .tracker(&[
            "link",
            "acme/tasks",
            "--project",
            "alice/9",
            "--for",
            "tasks",
        ])
        .await;
    assert!(
        link.contains("Board 9") && link.contains("private"),
        "{link}"
    );
    let status = fixture.tracker(&["status", "--for", "tasks"]).await;
    assert!(
        status.contains("acme/tasks") && !status.contains("acme/app"),
        "{status}"
    );
    let unlinked = fixture.tracker(&["unlink", "--for", "tasks"]).await;
    assert!(
        unlinked.contains("unlinked its tasks tracker"),
        "{unlinked}"
    );
    assert!(
        fixture.profile.tracker_path().is_file() && !fixture.profile.tasks_tracker_path().is_file()
    );
}

#[tokio::test]
async fn tasks_tracker_settings_and_plan_checks_use_the_matching_repository() {
    use serde_json::json;

    let fixture = TrackerFixture::new();
    fixture.tracker(&["link", "acme/app"]).await;
    let (mut child, port, auth) = fixture.start_ui("600").await;
    let call = |method, path, body| call_ui(port, Some(&auth), method, path, body);
    let task = "kind: task\nreview approve @me Accept the brief";
    let check = call("POST", "/api/plans/check", json!({"text": task}))
        .await
        .json();
    assert_eq!(check["ok"], true);
    assert_eq!(check["problems"][0]["error"], false);
    assert_eq!(
        check["problems"][0]["message"],
        "this task's issues would be public in acme/app: name a private repository with tracker: owner/repo, link one for tasks (proofkin tracker link <owner/repo> --for tasks), or add track: off"
    );
    let off = call(
        "POST",
        "/api/plans/check",
        json!({"text": format!("track: off\n{task}")}),
    )
    .await
    .json();
    assert_eq!(off["problems"], json!([]));

    let linked = call(
        "PUT",
        "/api/tracker",
        json!({"tasks": {"repo": "acme/tasks", "project": "alice/9"}}),
    )
    .await;
    assert_eq!(linked.status, 200, "{}", linked.body);
    assert_eq!(linked.json()["tasks"]["board"]["title"], "Board 9");
    let state = call("GET", "/api/tracker", Value::Null).await.json();
    assert_eq!(state["tracker"]["repo"], "acme/app");
    assert_eq!(state["tasks"]["repo"], "acme/tasks");
    assert_eq!(state["tasks"]["visibility"], "private");
    assert_eq!(state["tasks"]["board"]["title"], "Board 9");
    let check = call("POST", "/api/plans/check", json!({"text": task}))
        .await
        .json();
    assert_eq!(check["ok"], true);
    assert_eq!(check["problems"], json!([]));
    for (path, title) in [
        ("/api/tracker/issues/12", "acme/app issue 12"),
        ("/api/tracker/issues/12?for=tasks", "acme/tasks issue 12"),
    ] {
        let issue = call("GET", path, Value::Null).await.json();
        assert_eq!(issue["issue"]["title"], title);
    }

    let removed = call("DELETE", "/api/tracker?for=tasks", Value::Null).await;
    assert_eq!(removed.status, 200, "{}", removed.body);
    let state = call("GET", "/api/tracker", Value::Null).await.json();
    assert_eq!(state["tracker"]["repo"], "acme/app");
    assert!(state["tasks"].is_null());
    child.kill().await.unwrap();
}

#[tokio::test]
async fn tracker_status_and_sync_follow_open_runs_without_a_linked_tracker() {
    let fixture = TrackerFixture::new();
    fixture.seed_unlinked_run();
    let status = fixture.tracker(&["status"]).await;
    assert!(
        status.contains("left open until their sub-issues close:"),
        "{status}"
    );
    assert!(
        status.contains("acme/docs#30 acme/docs issue 30: 1 of 1 sub-issues closed"),
        "{status}"
    );
    let sync = fixture.tracker(&["sync"]).await;
    assert!(sync.contains("closed run issue acme/docs#30"), "{sync}");
    assert!(fixture.unlinked_run_settled());
    assert!(!fixture.profile.tracker_path().exists());
}

#[tokio::test]
async fn the_tracker_card_lists_and_checks_runs_without_a_linked_tracker() {
    let fixture = TrackerFixture::new();
    fixture.seed_unlinked_run();
    let (mut child, port, auth) = fixture.start_ui("0").await;
    let call = |method, path| call_ui(port, Some(&auth), method, path, Value::Null);
    let state = answer_until(port, &auth, "/api/tracker", "the trackers read", |s| {
        !s["state_at_ms"].is_null()
    })
    .await;
    assert_eq!(state["linked"], false);
    assert_eq!(state["other"][0]["repo"], "acme/docs");
    let waiting = &state["other"][0]["waiting"][0];
    assert_eq!(waiting["number"], 30);
    assert_eq!(waiting["sub_issues"][0]["open"], false);
    let synced = call("POST", "/api/tracker/sync").await.json();
    assert_eq!(synced["other"][0]["repo"], "acme/docs");
    assert_eq!(synced["other"][0]["closed"], serde_json::json!([30]));
    assert!(fixture.unlinked_run_settled());
    // The sync worked the card's state out again: no run is left open.
    let after = call("GET", "/api/tracker").await.json();
    assert_eq!(after["other"], json!([]), "{after:#}");
    child.kill().await.unwrap();
}

/// How long a [`TrackerFixture`]'s agent answers what a slow endpoint found before a request
/// refreshes it, in ms, when a test sets it.
const TRACKER_STATE_MAX_AGE_MS: &str = "500";

/// `GET /api/tracker` answers within 100 ms while its refresh runs a GitHub CLI that takes 2 s
/// a call: before the first refresh ends it says it has nothing yet, then it answers from what
/// the last one found, with when. Once that has gone stale a request starts one refresh in the
/// background, and what it finds, such as a run opened since, replaces the old state (#3180).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_tracker_state_answers_at_once_from_its_last_state_and_refreshes_it_in_the_background()
{
    let _timed = TIMED.lock().await;
    let fixture = TrackerFixture::new();
    fixture.seed_unlinked_run();
    let (mut child, port, auth, _) = fixture
        .start_ui_with(&[
            ("PROOFKIN_TRACKER_SETTLE_SECS", "0"),
            ("PROOFKIN_TEST_STATE_MAX_AGE_MS", TRACKER_STATE_MAX_AGE_MS),
        ])
        .await;
    let warm = call_ui(port, Some(&auth), "GET", "/api/inbox", Value::Null).await;
    assert_eq!(warm.status, 200, "{}", warm.body);
    fixture.slow_gh(2000);
    let runs = |state: &Value| -> Vec<u64> {
        let mut numbers: Vec<u64> = state["other"][0]["waiting"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|run| run["number"].as_u64().unwrap())
            .collect();
        numbers.sort();
        numbers
    };

    for _ in 0..5 {
        let first = fast_answer(port, &auth, "/api/tracker").await;
        assert_eq!(first["state_at_ms"], Value::Null, "no state yet: {first:#}");
        assert_eq!(first["state_refreshing"], true);
        assert_eq!(first["linked"], false);
        assert_eq!(first["other"], json!([]));
        assert!(first.get("board_add").is_some(), "{first:#}");
    }
    let found = answer_until(port, &auth, "/api/tracker", "the slow refresh", |s| {
        !s["state_at_ms"].is_null()
    })
    .await;
    assert_eq!(found["state_refreshing"], false);
    assert_eq!(found["signed_in"], true);
    assert_eq!(found["other"][0]["repo"], "acme/docs");
    assert_eq!(runs(&found), [30]);
    let at = found["state_at_ms"].as_u64().unwrap();

    std::fs::write(
        fixture.profile.tracker_runs_path(),
        r#"[{"repo":"acme/docs","host":"github.com","open_runs":[30,40]}]"#,
    )
    .unwrap();
    let max_age: u64 = TRACKER_STATE_MAX_AGE_MS.parse().unwrap();
    tokio::time::sleep(Duration::from_millis(max_age + 100)).await;
    for _ in 0..5 {
        let stale = fast_answer(port, &auth, "/api/tracker").await;
        assert_eq!(runs(&stale), [30], "the last state: {stale:#}");
        assert_eq!(stale["state_at_ms"], at);
        assert_eq!(stale["state_refreshing"], true);
    }
    let refreshed = answer_until(port, &auth, "/api/tracker", "the run opened since", |s| {
        runs(s) == [30, 40]
    })
    .await;
    assert!(
        refreshed["state_at_ms"].as_u64().unwrap() > at,
        "{refreshed:#}"
    );
    assert_eq!(refreshed["state_refreshing"], false);
    child.kill().await.unwrap();
}

#[tokio::test]
async fn tracker_sync_closes_runs_on_both_trackers() {
    let fixture = TrackerFixture::new();
    fixture.seed_open_runs();
    let sync = fixture.tracker(&["sync"]).await;
    assert!(
        sync.contains("closed run issue #10") && sync.contains("closed run issue #20"),
        "{sync}"
    );
    assert!(fixture.all_runs_settled());
}

#[tokio::test]
async fn periodic_settle_closes_runs_on_both_trackers_and_in_unlinked_repositories() {
    let fixture = TrackerFixture::new();
    fixture.seed_open_runs();
    fixture.seed_unlinked_run();
    let (mut child, _, _) = fixture.start_ui("1").await;
    tokio::time::timeout(wait(), async {
        while !(fixture.all_runs_settled() && fixture.unlinked_run_settled()) {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the agent settles issues in linked and unlinked repositories");
    child.kill().await.unwrap();
}

/// Plan it on an issue in folder app, whose repository acme/app keeps plan conventions (squad
/// devboxes, `checks: ci`, `verify: fmt, clippy`, `pr_labels: windows`), applies them as it
/// writes the plan (#2890). In Board items (tests/board_items.test.cjs, on the fake page, its
/// request sent to this agent's POST /api/plans/conventions) the plan it puts in the composer
/// runs its step on #devboxes:app with `verify=fmt,clippy` under `checks: ci`, ends with one
/// pull request step on the squad, after it, with the windows label, and passes the plan
/// check with no plan conventions warning: the plan the check's Apply the conventions gives
/// for the plan Plan it wrote before. In a folder without conventions the agent gives
/// Plan it's plan back as it is.
#[tokio::test]
async fn plan_it_applies_the_folders_plan_conventions_as_it_writes_the_plan() {
    use proofkin::github::{Repo, RepoStore};
    use proofkin::plan::{Plan, Target};

    let home = tempfile::tempdir().unwrap();
    // w1 is on the boss's allowlist, so the squad can have it.
    let [boss, _w1] = chat_pages(home.path(), ["boss", "w1"], None).await;
    let clone = tempfile::tempdir().unwrap();
    std::fs::create_dir(clone.path().join(".proofkin")).unwrap();
    std::fs::write(
        clone.path().join(".proofkin").join("plan-conventions.md"),
        "---\nsquad: devboxes\nchecks: ci\nverify: fmt, clippy\npr_labels: windows\n---\n",
    )
    .unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    RepoStore {
        repos: vec![Repo {
            name: "app".into(),
            slug: "acme/app".into(),
            host: "github.com".into(),
            path: clone.path().to_path_buf(),
            branch: "main".into(),
        }],
    }
    .save(&profile.repos_path())
    .unwrap();
    let squad = boss
        .call(
            "POST",
            "/api/squads",
            Some(json!({ "name": "devboxes", "members": ["w1"] })),
        )
        .await;
    assert_eq!(squad.status, 200, "{}", squad.body);

    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/board_items.test.cjs");
    // tokio's Command: the agent answers node's request on this test's one thread meanwhile.
    let out = tokio::process::Command::new("node")
        .arg(&cases)
        .arg("conventions")
        .arg(format!("http://{}", boss.host))
        .arg(&boss.token)
        .output()
        .await
        .expect("node must be installed to run Board items' tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(
        stdout.lines().last().is_some_and(|l| l.starts_with("ok: ")),
        "{stdout}"
    );
    let printed: Value = serde_json::from_str(stdout.lines().next().unwrap()).unwrap();
    let text = printed["plan"].as_str().unwrap();

    // The plan check's Apply the conventions on the plan Plan it wrote before gives this plan.
    let before =
        "// 1 wave: #2890\nkind: bug\ndo #any:app issue=#2890 Plan it ignores the conventions";
    let checked = boss
        .call("POST", "/api/plans/check", Some(json!({ "text": before })))
        .await;
    assert_eq!(checked.status, 200, "{}", checked.body);
    let check = checked.json();
    let fixes: Vec<&Value> = check["problems"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|p| p["fixes"].as_array().into_iter().flatten())
        .filter(|f| f["label"] == "Apply the conventions")
        .collect();
    assert!(!fixes.is_empty(), "{check:#}");
    for fix in fixes {
        assert_eq!(
            fix["edits"],
            json!([{ "do": "set_text", "from": before, "text": text }]),
            "{check:#}"
        );
    }
    let plan = Plan::parse(text).unwrap();
    assert_eq!(
        plan.checks,
        Some(proofkin::profile::PlanChecks::Ci),
        "{text}"
    );
    let squad = Target::Squad("devboxes".into());
    let [work, ship] = plan.steps.as_slice() else {
        panic!("{text}");
    };
    assert_eq!(
        (&work.target, work.share.as_deref(), &work.checks),
        (
            &squad,
            Some("app"),
            &vec!["fmt".to_owned(), "clippy".to_owned()]
        ),
        "{text}"
    );
    assert!(ship.pr, "{text}");
    assert_eq!(
        (
            &ship.target,
            ship.share.as_deref(),
            &ship.after,
            &ship.labels
        ),
        (
            &squad,
            Some("app"),
            &vec![work.id.clone()],
            &vec!["windows".to_owned()]
        ),
        "{text}"
    );
    let checked = boss
        .call("POST", "/api/plans/check", Some(json!({ "text": text })))
        .await;
    assert_eq!(checked.status, 200, "{}", checked.body);
    let check = checked.json();
    let problems = check["problems"].as_array().unwrap();
    assert_eq!(
        problems_coded(problems, "plan_conventions").len(),
        0,
        "{problems:#?}"
    );

    // A folder without conventions: the plan as Plan it writes it.
    let plain = "// 1 wave: #7\nkind: bug\ndo #any:docs issue=#7 Crash on start";
    let applied = boss
        .call(
            "POST",
            "/api/plans/conventions",
            Some(json!({ "text": plain })),
        )
        .await;
    assert_eq!(applied.status, 200, "{}", applied.body);
    assert_eq!(applied.json(), json!({ "text": plain, "notes": [] }));
}

/// Runs one section of Plan it's cases (tests/plan_tree.test.cjs) in node, which loads
/// ui/plan-tree.js as the page does and gives it board items as GET /api/tracker/items
/// answers them.
fn plan_tree_cases(section: &str) {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plan_tree.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run Plan it's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Plan it on a board item makes a step for each open issue at the bottom of its open
/// sub-issue tree (an issue with open sub-issues is worked through them; closed ones are
/// left out), each with `issue=` on `#any:<folder>`, and `after` the steps for the issues
/// it needs (blocked-by or "Needs #N", its own or an ancestor's), so siblings that need
/// nothing of each other run in parallel.
#[test]
fn plan_it_makes_a_step_per_open_leaf_issue_after_the_steps_for_what_it_needs() {
    plan_tree_cases("steps");
}

/// Plan it's plan starts with a comment that says its waves ("3 waves: #836, #837 → #838
/// → #839, #840") and the needs that point outside the plan and are still open; closed and
/// merged ones aren't said.
#[test]
fn plan_it_says_its_waves_and_the_open_needs_outside_the_plan() {
    plan_tree_cases("notes");
}

/// Plan it refuses a cycle of needs, naming its issues and what each needs; it reads at
/// most three levels of sub-issues and makes at most 20 steps (those that run first),
/// and says in the plan what it left out.
#[test]
fn plan_it_refuses_a_cycle_and_stops_at_three_levels_and_twenty_steps() {
    plan_tree_cases("limits");
}

/// Draft with a model… from a board item gets the item's tree and needs as text: each
/// issue, its state, what it needs, and what Plan it would make of them.
#[test]
fn draft_with_a_model_from_a_board_item_gets_its_tree_and_needs() {
    plan_tree_cases("draft");
}

/// An issue's open sub-issues split into units of work by what they need: one sub-issue is
/// one unit, sub-issues that need nothing of each other are several, and a chain through a
/// third sub-issue (or through the issues under them) is one. What a running plan works on
/// or a run made for its step is left out (a failed plan's issue isn't), and Plan it says so.
#[test]
fn plan_it_splits_open_sub_issues_into_units_by_what_they_need() {
    plan_tree_cases("units");
}

/// Runs one section of Board items' cases (tests/board_items.test.cjs) in node, on a fake
/// board that GET /api/tracker/items answers.
fn board_items_cases(section: &str) {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/board_items.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the Board items tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

#[test]
fn board_backlog_controls_show_waits_change_blockers_and_approve_checked_plans() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/board_backlog.test.cjs");
    let out = std::process::Command::new("node")
        .arg(cases)
        .output()
        .expect("node must be installed to run the Board backlog tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Board items shows each item on one line on a fake board, with its open sub-issues in
/// nested lists three levels down (a closed one only above an open one, and "N closed
/// sub-issues hidden"), each a link (reached by Tab in tree order) with its board status and
/// open needs; Show closed sub-issues shows them all and is remembered; items with every
/// sub-issue done go last; the filter keeps matching items and sub-issues and the counts
/// follow it; a tree with more than 5 open sub-issues starts closed and opens with its
/// toggle. Plan it and Draft with a model… on the item's line work on the tree; a cycle
/// shows in its row and an error over the list read last, which stays.
#[test]
fn board_items_show_each_issues_sub_issue_tree_with_statuses_and_needs() {
    board_items_cases("shown");
}

/// Each open sub-issue in Board items has its own Plan… menu button, named for it, with
/// Plan it and Draft with a model…, which plan just its open tree and what it needs.
#[test]
fn board_items_plan_each_open_sub_issue_on_its_own() {
    board_items_cases("subs");
}

/// A parent in Board items has Plan it only when its open sub-issues are one unit of work;
/// otherwise its line says they are separate pieces of work, and those that need one
/// another show together with one Plan it that plans just them.
#[test]
fn board_items_plan_a_parent_only_when_its_open_sub_issues_are_one_unit() {
    board_items_cases("units");
}

/// In Board items, an issue a running plan works on and a run's step issue have no Plan it,
/// say which plan has them with a link to its card, and are left out of their parent's
/// plan; one whose plan failed or was cancelled can be planned again and says so.
#[test]
fn board_items_never_plan_work_a_plan_has_again() {
    board_items_cases("claims");
}

/// On a first load with nothing kept, Board items shows the first page's items as soon as
/// the agent answers that more are coming, says so, and asks again until the last page is
/// read; closing the dialog stops asking.
#[test]
fn board_items_first_load_shows_items_before_the_last_page_arrives() {
    board_items_cases("pages");
}

/// A second open of Board items shows the list kept from the last at once, with when it was
/// read ("Updated 3 minutes ago · refreshing…", its time in the tooltip), keeps asking while
/// the agent refreshes, then swaps in the new list, keeping what had focus.
#[test]
fn board_items_second_open_shows_the_last_list_at_once_then_swaps_in_the_new_one() {
    board_items_cases("kept");
}

/// Neither Board items nor the page behind it blanks while loading: a first load says it is
/// loading, the list stays while the switch or a refresh asks again, and errors show above
/// it in the agent's words.
#[test]
fn board_items_never_blank_the_dialog_or_the_page_while_loading() {
    board_items_cases("blank");
}

/// Board items' filter works on the items shown, at once and asking nothing, while pages
/// still arrive; the items that come later are filtered the same.
#[test]
fn board_items_filter_what_is_shown_at_once() {
    board_items_cases("filter");
}

/// Board items reads one level of sub-issues, and an item's tree past it only when it opens
/// (its toggle or Show N more sub-issues), its sub-issues' status from their board items;
/// Plan it on such an item reads its whole tree first.
#[test]
fn board_items_read_a_sub_issue_tree_past_the_first_level_when_it_opens() {
    board_items_cases("trees");
}

/// Board items asks for closed sub-issues, in its list and in the trees it reads, only while
/// Show closed sub-issues is on.
#[test]
fn board_items_ask_for_closed_sub_issues_only_when_the_switch_is_on() {
    board_items_cases("closed");
}

/// Board items' text flows (#2022): every fact on a card's line and a sub-issue's line is set
/// apart with " · " (status, needs, the plan that works on it, and progress that says what
/// it counts: "0 of 8 closed · plan 1396: 6 of 8 steps done"); facts sit with the title, so
/// they wrap under it where it starts, and no rule cuts a title or a fact; sub-issues show in
/// the order their needs set, else by labels and number; and an item in a listed item's tree
/// shows only there, while one whose parent isn't listed says what it is part of, with a link.
#[test]
fn board_items_set_facts_apart_wrap_them_whole_order_sub_issues_by_needs_and_list_each_once() {
    board_items_cases("flow");
}

/// Board items shows each issue's labels as chips after its facts (#2812), priority, severity
/// and kind first, each saying what it is in words; orders items and sub-issues by priority,
/// severity, kind, then the oldest; its filter matches labels; an item whose sub-issues are
/// all done has Close… (confirmed, refusals shown in its row) in place of Plan it; and one
/// whose sub-issues plans cover names the plan.
#[test]
fn board_items_show_labels_order_by_priority_filter_by_label_and_close_done_items() {
    board_items_cases("labels");
}

/// Runs one section of Board items' Suggest next cases (tests/board_suggest.test.cjs) in node,
/// on a fake board and a fake /api/tracker/suggest.
fn board_suggest_cases(section: &str) {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/board_suggest.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the Suggest next tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #2812: Board items' Suggest next asks POST /api/tracker/suggest once, busy and saying
/// so in its live status, and shows the model's suggestions ranked, each marked as the model's,
/// with why now and its target (where, effort, items to plan together) as bullets; an empty
/// answer and an error each say so, and a reopened dialog or a late answer shows none.
#[test]
fn board_items_suggest_next_shows_ranked_suggestions_with_reasons_and_targets() {
    board_suggest_cases("shown");
}

/// Issue #3613: the POST shows the last suggestions and their age. GET polls update them
/// in place, keep them on error and stop when Board items closes.
#[test]
fn board_items_suggest_next_refreshes_the_last_suggestions_in_place() {
    board_suggest_cases("refresh");
}

/// Issue #2812: all the model wrote in a suggestion stays text: markup, links and images show
/// as written and make no element, hidden characters show as markers, and a target Proofkin
/// doesn't know goes into no draft.
#[test]
fn board_items_suggest_next_keeps_the_models_markup_inert() {
    board_suggest_cases("inert");
}

/// Issue #2812: a suggestion's Draft with a model… opens Describe filled in with its item and
/// target (where, effort, items to plan together), with the item's tree when the board lists
/// it, names one in another repository as owner/name#N, and sends nothing.
#[test]
fn board_items_suggestions_draft_with_a_model_opens_filled_in_and_submits_nothing() {
    board_suggest_cases("draft");
}
