// The tests of Get started: its steps, when it shows and reads them, and Set up more.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

/// Runs one section of tests/start_steps.test.cjs in node: Get started's steps 3 and 4 as the
/// page draws them with the peers it knows (#1395).
fn start_steps_cases(section: &str) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("start_steps.test.cjs"))
        .arg(section)
        .output()
        .expect("node must be installed to run Get started's steps tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Get started's step 3 counts the checks where they run, on the workers' folders of the
/// folder's name or repository too, and names them by place; a folder with no checks here or
/// on a worker is missing them, and the step says where to add them (#1395).
#[test]
fn get_starteds_step_3_counts_the_checks_on_the_workers_folders() {
    start_steps_cases("checks");
}

/// Get started's step 4 lists only the connected coding peers as workers, names the offline
/// ones apart, and doesn't list the Microsoft 365 digital workers (#1395).
#[test]
fn get_starteds_step_4_lists_connected_coding_peers_and_offline_ones_apart() {
    start_steps_cases("workers");
}

/// Get started's Peer approvals opens the Pull request reviews card by its own link (#4552), the
/// card that has the controls its guided steps go to.
#[test]
fn get_starteds_peer_approvals_opens_the_pull_request_reviews_card() {
    start_steps_cases("approvals");
}

/// Runs one section of tests/start_more.test.cjs in node: a capability of Get started's Set up
/// more, as the page reads it from the agent's own settings, and its guided steps on its
/// settings page.
fn start_more_cases(section: &str) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("start_more.test.cjs"))
        .arg(section)
        .output()
        .expect("node must be installed to run Set up more's tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Set up more says whether Work IQ is signed in (the agent's own account or its owner's) and
/// what it needs, and its guided steps click the Work IQ card's own Sign in….
#[test]
fn set_up_more_says_whether_work_iq_is_signed_in_and_guides_through_its_card() {
    start_more_cases("workiq");
}

/// Set up more says whether the stand-in is on with topics, and needs a Work IQ sign-in, a
/// topic and turning it on; its guided steps open the Stand-in card's own Set up….
#[test]
fn set_up_more_says_whether_the_stand_in_answers_and_guides_through_its_card() {
    start_more_cases("standin");
}

/// Set up more names the owner's digital workers, or says one is needed (or that a digital
/// worker can't own any); its guided steps open the card's own New worker dialog.
#[test]
fn set_up_more_says_whether_digital_workers_exist_and_guides_to_new_worker() {
    start_more_cases("workers");
}

/// Set up more names the MCP servers the shared folders offer, or what offering one needs; its
/// guided steps open Plugins & tools at its MCP servers.
#[test]
fn set_up_more_says_which_mcp_servers_are_offered_and_guides_to_plugins_and_tools() {
    start_more_cases("mcp");
}

/// Set up more says whether the Dev Tunnel runs, or needs the devtunnel CLI, a tunnel or
/// starting it; its guided steps click the Remote access card's own Set up and Start.
#[test]
fn set_up_more_says_whether_remote_access_runs_and_guides_through_the_tunnel_card() {
    start_more_cases("access");
}

/// Set up more says whether this agent approves peers' pull requests, and what it needs (serving,
/// a GitHub sign-in, a peer, Approve chosen); its guided steps go through the allowlist's Add peer
/// and the Pull request reviews form's own fields.
#[test]
fn set_up_more_says_whether_peer_approvals_are_on_and_guides_through_the_reviews_form() {
    start_more_cases("approvals");
}

/// Set up more names the active schedules, or says they're paused or none; its guided steps
/// click Plan mode and the plan's own Schedule….
#[test]
fn set_up_more_says_whether_schedules_run_and_guides_to_schedule() {
    start_more_cases("schedules");
}

/// Set up more says whether a linked repository keeps plan conventions, has none or a file left
/// out; its guided steps click GitHub's own Link repo and link how to write them.
#[test]
fn set_up_more_says_whether_plan_conventions_are_kept_and_guides_through_the_folders() {
    start_more_cases("conventions");
}

/// #1151: Get started shows for an agent without folders, with its five steps (the repository
/// one missing), and hides once a repository is linked, whose step then names it with its
/// checks; choosing this machine marks where work runs as done. The page has it, opened from
/// the header.
#[tokio::test]
async fn get_started_shows_without_folders_and_hides_once_a_repository_is_linked() {
    let home = tempfile::tempdir().unwrap();
    // Profiles one level down, so the linked clone stays in `home` (beside the profiles).
    let root = home.path().join("profiles");
    std::fs::create_dir_all(&root).unwrap();
    let (agent, port, token) = ui_of(&root, "solo").await;
    let host = format!("127.0.0.1:{port}");
    // Worked out again for each call: the repository below is linked behind the web UI's back.
    let start = async || fresh_state(port, &token, "/api/start").await;
    let step = |state: &Value, id: &str| {
        state["steps"]
            .as_array()
            .unwrap()
            .iter()
            .find(|step| step["id"] == id)
            .unwrap_or_else(|| panic!("{id} in {state}"))
            .clone()
    };
    let page = request(port, "GET", "/", &host, None, None).await.body;
    assert!(page.contains(
        r#"<section class="start-page" id="start" aria-labelledby="start-title" hidden>"#
    ));
    assert!(page.contains(r##"id="start-open" href="#start""##));

    let new = start().await;
    assert_eq!(new["show"], true, "{new}");
    let ids: Vec<&str> = new["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|step| step["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        ["provider", "github", "repository", "machines", "build"]
    );
    let repository = step(&new, "repository");
    assert_eq!(repository["done"], false);
    assert!(
        repository["detail"]
            .as_str()
            .unwrap()
            .starts_with("No repository linked and no folder shared"),
        "{repository}"
    );

    let origin = git_repo();
    let profile = Profile::open_in(&root, "solo").unwrap();
    let creds = proofkin::github::GithubCredentials {
        user: "solo".into(),
        host: "github.com".into(),
        token: "t0k3n".into(),
    };
    proofkin::github::link_url(
        &profile,
        &creds,
        &origin.path().to_string_lossy(),
        "github.com",
        "acme/app",
        None,
        Access::WorkspaceWrite,
        [("test".to_owned(), "git status".to_owned())].into(),
    )
    .await
    .unwrap();
    let linked = start().await;
    assert_eq!(linked["show"], false, "{linked}");
    let repository = step(&linked, "repository");
    assert_eq!(repository["done"], true);
    assert_eq!(
        repository["detail"],
        "acme/app as folder app, checked with test"
    );
    assert_eq!(
        step(&linked, "build")["detail"],
        "Say what you want to build: Lead opens on app with your text"
    );
    assert_eq!(step(&linked, "machines")["done"], false);

    let chosen = request(
        port,
        "PUT",
        "/api/start/machine",
        &host,
        Some(&token),
        Some(r#"{"here":true}"#),
    )
    .await;
    assert_eq!(chosen.status, 200, "{}", chosen.body);
    let machines = step(&chosen.json(), "machines");
    assert_eq!(machines["done"], true);
    assert!(
        machines["detail"]
            .as_str()
            .unwrap()
            .starts_with("This machine ("),
        "{machines}"
    );
    agent.shutdown().await;
}

/// #3180: sharing a folder from Get started tells every open page that its steps changed, with
/// a live `start` event, so a shown Get started reads them again without polling.
#[tokio::test]
async fn sharing_a_folder_tells_open_pages_that_get_starteds_steps_changed() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, token) = solo_ui(home.path()).await;
    let folder = home.path().join("notes");
    std::fs::create_dir_all(&folder).unwrap();
    let mut events = ui_events(port, "/api/events", &token).await;
    let shared = call_ui(
        port,
        Some(&token),
        "POST",
        "/api/start/folder",
        json!({ "name": "notes", "path": folder.to_string_lossy() }),
    )
    .await;
    assert_eq!(shared.status, 200, "{}", shared.body);
    tokio::time::timeout(wait(), async {
        loop {
            let line = events.next_line().await.unwrap().expect("stream closed");
            let Some(data) = line.strip_prefix("data: ") else {
                continue;
            };
            if serde_json::from_str::<Value>(data).is_ok_and(|event| event["type"] == "start") {
                break;
            }
        }
    })
    .await
    .expect("a start event after sharing a folder");
    agent.shutdown().await;
}

/// #3180: Get started (ui/start.js) reads `/api/start` only while it is shown and the tab is
/// visible: on opening, on the live events that change its steps (one read for a burst), and
/// every 30 s otherwise; never on another view's change, on other events, or once closed.
#[test]
fn get_started_reads_its_steps_only_while_shown_on_events_and_every_30_seconds() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("start_refresh.test.cjs"))
        .output()
        .expect("node must be installed to run Get started's tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}
