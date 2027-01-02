// The tests of performance budgets: the first view's load and elements, redraws at ten times
// today's volume, and how fast the API answers.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

/// #3180: with 1,000 kept runs, `GET /api/runs?limit=20` answers the newest 20 within 100 ms,
/// from the runs' index rather than a read of every record, with the total of them all, as the
/// rows the list shows (#3182); and without a limit it still answers every run, whole, newest
/// first. A run saved after the server started is listed too.
#[tokio::test]
async fn the_runs_list_answers_20_of_1000_kept_runs_within_100_ms() {
    use proofkin::plan::{Plan, StepState};
    use proofkin::runs::RunRecord;
    let _timed = TIMED.lock().await;
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("profiles");
    let runs = Profile::open_in(&root, "boss").unwrap().runs_dir();
    let text = "work @worker Do it";
    let plan = Plan::parse(text).unwrap();
    let states = std::collections::BTreeMap::from([("work".to_owned(), StepState::Waiting)]);
    let save = |n: u64| {
        let mut run = RunRecord::new("boss", "id", text, &plan, &states, n);
        run.id = format!("run-{n:04}");
        run.plan = Some(n);
        run.save(&runs).unwrap();
    };
    for n in 1..=1000 {
        save(n);
    }

    let (agent, port, token) = ui_of(&root, "boss").await;
    let host = format!("127.0.0.1:{port}");
    let get = |path: &'static str| {
        let (host, token) = (host.clone(), token.clone());
        async move {
            let started = std::time::Instant::now();
            let answer = request(port, "GET", path, &host, Some(&token), None).await;
            assert_eq!(answer.status, 200, "{path}: {}", answer.body);
            (answer.json(), started.elapsed())
        }
    };
    // The first answer waits for the index to be read once.
    let (first, _) = get("/api/runs?limit=20").await;
    let ids = |page: &Value| -> Vec<String> {
        page["runs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|run| run["id"].as_str().unwrap().to_owned())
            .collect()
    };
    let newest: Vec<String> = (981..=1000).rev().map(|n| format!("run-{n:04}")).collect();
    assert_eq!(ids(&first), newest);
    assert_eq!(
        (first["total"].clone(), first["next"].clone()),
        (json!(1000), json!("run-0981"))
    );
    // #3182: a page asked for with a limit has the rows the list shows, and the index's version.
    assert!(first["version"].is_u64(), "{first}");
    assert_eq!(first["limit"], 20);
    assert!(first["runs"][0].get("state").is_none(), "{first}");
    assert!(first.get("run_links").is_none(), "{first}");
    let (refresh, _) = get("/api/runs?limit=20&lists=true").await;
    assert_eq!(refresh["runs"], first["runs"]);
    assert_eq!(refresh["next"], first["next"]);
    assert!(refresh["run_links"].is_array() && refresh["resuming"].is_array());
    // `cursor`, as every paged list names it, pages as `before` does.
    let (by_cursor, _) = get("/api/runs?limit=20&cursor=run-0981").await;
    let (by_before, _) = get("/api/runs?limit=20&before=run-0981").await;
    assert_eq!(ids(&by_cursor), ids(&by_before));
    assert_eq!(ids(&by_cursor)[0], "run-0980");
    // The fastest of a few, so a busy test machine's pause alone doesn't fail it.
    let mut fastest = Duration::MAX;
    for _ in 0..5 {
        let (page, took) = get("/api/runs?limit=20").await;
        assert_eq!(page["runs"], first["runs"]);
        fastest = fastest.min(took);
    }
    assert!(fastest < Duration::from_millis(100), "took {fastest:?}");

    save(1001);
    let (all, _) = get("/api/runs").await;
    let listed = ids(&all);
    assert_eq!(listed.len(), 1001);
    assert_eq!(
        (listed[0].as_str(), listed[1000].as_str()),
        ("run-1001", "run-0001")
    );
    assert_eq!(all["next"], Value::Null);
    // Without a limit, the answer is as it was: whole runs, and the run lists.
    assert!(all["runs"][0].get("state").is_some(), "{}", all["runs"][0]);
    assert!(all.get("run_links").is_some());
    agent.shutdown().await;
}

#[tokio::test]
async fn every_factory_get_route_has_p95_under_two_seconds_on_a_populated_store() {
    use std::collections::BTreeSet;
    use std::time::Instant;

    use proofkin::factory::blueprint::{Catalog, from_value};
    use proofkin::factory::release::{Asked, ReleaseState};
    use proofkin::factory::store::{Draft, Provenance};
    use proofkin::factory::{FactoryStore, build, release, templates};

    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("boss");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("profile.json"), r#"{"codex":{"source":"login"}}"#).unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let store = FactoryStore::of(&profile);
    let key = SecretKey::generate();
    let names = ["review-a", "review-b", "review-c", "review-d"];
    let catalog = Catalog {
        providers: [Provider::Codex].into(),
        ..Catalog::default()
    };
    let mut latest = Vec::new();
    for name in names {
        let mut blueprint = templates::instantiate("code-reviewer", name, &catalog).unwrap();
        blueprint["approvers"] = json!([]);
        for revision in 0..2 {
            blueprint["instructions"] = json!(format!(
                "Review the change and cite lines. Revision {revision}."
            ));
            let draft = Draft {
                blueprint: blueprint.clone(),
                provenance: Provenance {
                    source: "template".into(),
                    template: Some("code-reviewer".into()),
                    at: "2026-11-24T09:00:00Z".into(),
                    ..Provenance::default()
                },
                tries: 0,
            };
            store.save_draft(name, &draft, "boss", "drafted").unwrap();
            let bp = from_value(&blueprint).unwrap();
            let build = build::build(&bp, &profile.skills()).unwrap();
            store.save_build(&build).unwrap();
            let evaluation = factory_fixture::passed(&store, &bp, &build.hash, &key, revision);
            let release = release::request(
                &store,
                "boss",
                &key,
                name,
                &Asked {
                    evaluation: evaluation.id.clone(),
                    version: Some(format!("1.0.{revision}")),
                    note: None,
                    by: "boss".into(),
                    dir: None,
                    commit: None,
                },
            )
            .unwrap();
            assert_eq!(release.state, ReleaseState::Released);
            if revision == 1 {
                latest.push(evaluation.id);
            }
        }
    }

    let (agent, port, token) = ui_of(home.path(), "boss").await;
    let host = format!("127.0.0.1:{port}");
    let routes = [
        "/api/factory/templates",
        "/api/factory/drafts/{name}",
        "/api/factory/agents",
        "/api/factory/agents/{name}",
        "/api/factory/agents/{name}/improvements",
        "/api/factory/evaluations/{id}",
        "/api/factory/agents/{name}/releases/{version}",
        "/api/factory/agents/{name}/releases/{version}/work",
        "/api/factory/agents/{name}/releases/{version}/baselines",
        "/api/factory/agents/{name}/comparable",
        "/api/factory/agents/{name}/metrics",
        "/api/factory/catalog",
    ];
    let spec = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("docs/agent-factory/spec/openapi.json");
    let contract: Value = serde_json::from_slice(&std::fs::read(spec).unwrap()).unwrap();
    let gets: BTreeSet<_> = contract["paths"]
        .as_object()
        .unwrap()
        .iter()
        .filter(|(_, methods)| methods.get("get").is_some())
        .map(|(path, _)| path.as_str())
        .collect();
    assert_eq!(BTreeSet::from(routes), gets, "time every factory GET");

    // Warm up each route once, then take 40 sequential samples per route on loopback.
    // Fixture setup and JSON assertions are outside the measured interval.
    const SAMPLES: usize = 40;
    for route in routes {
        let mut samples = Vec::with_capacity(SAMPLES);
        for i in 0..=SAMPLES {
            let index = i % names.len();
            let path = route
                .replace("{name}", names[index])
                .replace("{version}", "1.0.1")
                .replace("{id}", &latest[index]);
            let start = Instant::now();
            let response = tokio::time::timeout(
                Duration::from_secs(10),
                request(port, "GET", &path, &host, Some(&token), None),
            )
            .await
            .unwrap_or_else(|_| panic!("GET {path} timed out"));
            let elapsed = start.elapsed();
            assert_eq!(response.status, 200, "GET {path}: {}", response.body);
            if i == 0 {
                let result = response.json();
                match route {
                    "/api/factory/templates" => assert_eq!(
                        result["templates"].as_array().unwrap().len(),
                        templates::names().len()
                    ),
                    "/api/factory/drafts/{name}" => {
                        assert_eq!(result["blueprint"]["name"], names[index]);
                    }
                    "/api/factory/agents" => {
                        assert_eq!(result["agents"].as_array().unwrap().len(), names.len());
                    }
                    "/api/factory/agents/{name}" => {
                        assert_eq!(result["releases"].as_array().unwrap().len(), 2);
                        assert_eq!(result["evaluations"].as_array().unwrap().len(), 2);
                        assert_eq!(result["releases"][0]["state"], "released");
                    }
                    "/api/factory/evaluations/{id}" => assert_eq!(result["verified"], true),
                    "/api/factory/agents/{name}/improvements" => {
                        assert_eq!(result["state"], "idle")
                    }
                    "/api/factory/agents/{name}/releases/{version}" => {
                        assert_eq!(result["version"], "1.0.1");
                        assert_eq!(result["state"], "released");
                    }
                    "/api/factory/agents/{name}/releases/{version}/work" => {
                        assert_eq!(result["release"]["agent"], names[index]);
                        assert_eq!(result["release"]["version"], "1.0.1");
                        assert_eq!(result["activity"], "unused");
                    }
                    "/api/factory/agents/{name}/releases/{version}/baselines" => {
                        assert_eq!(result["release"]["agent"], names[index]);
                        assert_eq!(result["release"]["version"], "1.0.1");
                        assert!(result["baseline"].is_null());
                        assert_eq!(result["skills"], json!({}));
                    }
                    "/api/factory/agents/{name}/comparable" => {
                        assert!(result["tasks"].is_array());
                    }
                    "/api/factory/agents/{name}/metrics" => {
                        assert_eq!(result["agent"], names[index]);
                    }
                    "/api/factory/catalog" => assert!(result["entries"].is_array()),
                    _ => unreachable!("unaccounted route: {route}"),
                }
            } else {
                samples.push(elapsed);
            }
        }
        samples.sort_unstable();
        let p95 = samples[(samples.len() * 95).div_ceil(100) - 1];
        assert!(
            p95 < Duration::from_secs(2),
            "GET {route}: p95 {p95:?} (budget: under 2s)"
        );
    }
    agent.shutdown().await;
}

/// The web UI performance check's budgets and report (e2e/perf/report.mjs and measure.mjs,
/// tests/perf_budgets.test.cjs, #3185): a budget is missed only past its limit plus its margin,
/// or when it wasn't measured; the report's command exits 1 only when a budget whose mode is fail
/// is missed, and with --annotate warns of each missed warn budget, naming it and by how much; a
/// page that reads the whole task list again every 20 s with nothing new misses the
/// idle data budget, which names the endpoint and its data a minute; a long task is named by
/// the page's functions that ran it, by the whole heaviest path of them, with its script and
/// layout time; a trace that measured no task leaves the long task budgets unmeasured, missed as
/// their mode says; and a missed long task budget names each kind of long task before a second
/// of one kind. Cold tasks over 200 ms fail on both fixtures. API answers over 100 ms fail
/// on 1x but warn on 10x; one that failed or never finished fails on both. On 10x the
/// report separates change-refresh waits from the steady-state budget (#4152), and a read that
/// never waited for a change's refresh doesn't pass that wait's budget.
#[test]
fn the_perf_checks_budgets_miss_only_past_their_margin_and_name_what_is_behind_them() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/perf_budgets.test.cjs");
    let out = std::process::Command::new("node")
        .args(["--test", "--test-reporter=tap"])
        .arg(&cases)
        .output()
        .expect("node must be installed to run the performance check's budget tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(
        stdout.lines().any(|line| line.trim() == "# pass 16"),
        "all sixteen cases must run and pass: {stdout}"
    );
}

/// While `GET /api/tunnel`'s refresh runs a devtunnel CLI that takes 2 s, the page's other
/// requests don't wait for it: 50 sent at once each answer within 100 ms, and the refresh
/// still runs once they all have (#3180).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fifty_requests_answer_within_100_ms_while_the_tunnel_refresh_runs_a_slow_cli() {
    let _timed = TIMED.lock().await;
    let fixture = TunnelFixture::new().await;
    std::fs::write(fixture.dir.join("slow-user-show"), "2000").unwrap();
    let mut ui = fixture.start(None).await;
    let warm = ui.call("GET", "/api/inbox").await;
    assert_eq!(warm.status, 200, "{}", warm.body);
    let user_show: Vec<String> = ["user", "show"].map(String::from).to_vec();
    assert!(
        !fixture.calls().contains(&user_show),
        "nothing asks it before a page does"
    );

    let asked = std::time::Instant::now();
    let first = ui.tunnel("GET", "/api/tunnel").await;
    assert!(asked.elapsed() < FAST_ANSWER, "{:?}", asked.elapsed());
    assert_eq!(first["ready"], "checking", "no state yet: {first:#}");
    assert_eq!(first["state_at_ms"], Value::Null);
    assert_eq!(first["state_refreshing"], true);
    let deadline = std::time::Instant::now() + wait();
    while !fixture.calls().contains(&user_show) {
        assert!(
            std::time::Instant::now() < deadline,
            "the refresh ran no CLI"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let timed = (0..50).map(|_| async {
        let sent = std::time::Instant::now();
        let res = ui.call("GET", "/api/inbox").await;
        (res.status, sent.elapsed())
    });
    let answers = futures_util::future::join_all(timed).await;
    for (status, took) in &answers {
        assert_eq!(*status, 200);
        assert!(*took < FAST_ANSWER, "an answer took {took:?}: {answers:?}");
    }
    let during = ui.tunnel("GET", "/api/tunnel").await;
    assert_eq!(
        (&during["state_at_ms"], &during["state_refreshing"]),
        (&Value::Null, &json!(true)),
        "the refresh ran all along: {during:#}"
    );
    let done = ui
        .status_until("the slow refresh", |s| !s["state_at_ms"].is_null())
        .await;
    assert_eq!(done["ready"], "ready", "{done:#}");
    assert_eq!(done["login"], "alice");
    ui.child.kill().await.unwrap();
}

/// `GET /api/start` answers within 100 ms from Get started's last steps while sharing a folder
/// (a change to the checklist) starts a refresh whose `gh auth status` takes 2 s, without
/// waiting for the steps to go stale; the refresh's steps then replace them, with the folder
/// and the GitHub CLI's new account, and `?refresh=1` reads the CLI again at once (#3180).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn get_started_answers_within_100_ms_from_its_last_steps_while_a_slow_gh_refresh_runs() {
    let _timed = TIMED.lock().await;
    let fixture = TrackerFixture::new();
    let home = fixture.home.path();
    std::fs::write(home.join("auth-status.json"), auth_status(&["alice"])).unwrap();
    let folder = home.join("project");
    std::fs::create_dir_all(&folder).unwrap();
    let (mut child, port, token, _) = fixture
        .start_ui_with(&[("PROOFKIN_TEST_STATE_MAX_AGE_MS", "3600000")])
        .await;
    let warm = call_ui(port, Some(&token), "GET", "/api/inbox", Value::Null).await;
    assert_eq!(warm.status, 200, "{}", warm.body);
    let none = call_ui(port, Some(&token), "GET", "/api/start", Value::Null)
        .await
        .json();
    let first = settled_state(port, &token, "/api/start").await;
    assert_eq!(start_logins(&first), ["alice"], "{first:#}");
    assert_eq!(first["show"], true, "no folder yet: {first:#}");
    if none["state_at_ms"].is_null() {
        let keys = |answer: &Value| {
            answer
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect::<Vec<_>>()
        };
        assert_eq!(keys(&none), keys(&first), "no steps yet keeps every field");
        assert_eq!(keys(&none["facts"]), keys(&first["facts"]));
    }
    let at = first["state_at_ms"].as_u64().unwrap();

    std::fs::write(home.join("slow-auth-status"), "2000").unwrap();
    std::fs::write(
        home.join("auth-status.json"),
        auth_status(&["alice", "bob"]),
    )
    .unwrap();
    let shared = call_ui(
        port,
        Some(&token),
        "POST",
        "/api/start/folder",
        json!({ "name": "project", "path": folder.display().to_string() }),
    )
    .await;
    assert_eq!(shared.status, 200, "{}", shared.body);
    for _ in 0..5 {
        let asked = std::time::Instant::now();
        let last = call_ui(port, Some(&token), "GET", "/api/start", Value::Null).await;
        assert!(asked.elapsed() < FAST_ANSWER, "{:?}", asked.elapsed());
        let last = last.json();
        assert_eq!(start_logins(&last), ["alice"], "the last steps: {last:#}");
        assert_eq!(last["show"], true, "{last:#}");
        assert_eq!(last["state_at_ms"], at);
        assert_eq!(last["state_refreshing"], true, "{last:#}");
    }
    let refreshed = settled_state(port, &token, "/api/start").await;
    assert_eq!(start_logins(&refreshed), ["alice", "bob"], "{refreshed:#}");
    assert_eq!(refreshed["show"], false, "a shared folder: {refreshed:#}");
    let folders = refreshed["facts"]["folders"].as_array().unwrap();
    assert!(
        folders.iter().any(|f| f["name"] == "project"),
        "{refreshed:#}"
    );
    let refreshed_at = refreshed["state_at_ms"].as_u64().unwrap();
    assert!(refreshed_at > at, "{refreshed:#}");

    std::fs::remove_file(home.join("slow-auth-status")).unwrap();
    std::fs::write(home.join("auth-status.json"), auth_status(&["carol"])).unwrap();
    let kept = call_ui(port, Some(&token), "GET", "/api/start", Value::Null).await;
    assert_eq!(
        start_logins(&kept.json()),
        ["alice", "bob"],
        "fresh: not read again"
    );
    let again = fresh_state(port, &token, "/api/start").await;
    assert_eq!(start_logins(&again), ["carol"], "{again:#}");
    assert!(again["state_at_ms"].as_u64().unwrap() > refreshed_at);
    child.kill().await.unwrap();
}

/// `GET /api/ops` answers within 100 ms: at first with no state (`state_at_ms` null) while its
/// first refresh runs, then from the health dashboard's last state while the refresh that
/// deleting a knowledge topic starts takes 1.5 s; that refresh's state then replaces it
/// (#3180).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_health_dashboard_answers_within_100_ms_from_its_last_state_while_a_slow_refresh_runs()
{
    let _timed = TIMED.lock().await;
    let fixture = TrackerFixture::new();
    let knowledge = fixture.profile.knowledge();
    knowledge.write("alpha", "The first topic.", "").unwrap();
    knowledge.write("beta", "The second topic.", "").unwrap();
    let (mut child, port, token, _) = fixture
        .start_ui_with(&[
            ("PROOFKIN_TEST_STATE_MAX_AGE_MS", "3600000"),
            ("PROOFKIN_TEST_STATE_DELAY_MS", "1500"),
        ])
        .await;
    let warm = call_ui(port, Some(&token), "GET", "/api/inbox", Value::Null).await;
    assert_eq!(warm.status, 200, "{}", warm.body);
    // The seeded topics, as the profile may come with topics of its own.
    let topics = |ops: &Value| -> Vec<String> {
        ops["knowledge"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .filter(|name| ["alpha", "beta"].contains(name))
            .map(str::to_owned)
            .collect()
    };

    let asked = std::time::Instant::now();
    let none = call_ui(port, Some(&token), "GET", "/api/ops", Value::Null).await;
    assert!(asked.elapsed() < FAST_ANSWER, "{:?}", asked.elapsed());
    let none = none.json();
    assert_eq!(none["state_at_ms"], Value::Null, "no state yet: {none:#}");
    assert_eq!(none["state_refreshing"], true);
    let first = settled_state(port, &token, "/api/ops").await;
    assert_eq!(topics(&first), ["alpha", "beta"], "{first:#}");
    let keys = |answer: &Value| {
        answer
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(keys(&none), keys(&first), "no state yet keeps every field");
    let at = first["state_at_ms"].as_u64().unwrap();

    let deleted = call_ui(port, Some(&token), "DELETE", "/api/kb/beta", Value::Null).await;
    assert_eq!(deleted.status, 200, "{}", deleted.body);
    for _ in 0..5 {
        let asked = std::time::Instant::now();
        let last = call_ui(port, Some(&token), "GET", "/api/ops", Value::Null).await;
        assert!(asked.elapsed() < FAST_ANSWER, "{:?}", asked.elapsed());
        let last = last.json();
        assert_eq!(topics(&last), ["alpha", "beta"], "the last state: {last:#}");
        assert_eq!(last["state_at_ms"], at);
        assert_eq!(last["state_refreshing"], true, "{last:#}");
    }
    let refreshed = settled_state(port, &token, "/api/ops").await;
    assert_eq!(topics(&refreshed), ["alpha"], "{refreshed:#}");
    assert!(refreshed["state_at_ms"].as_u64().unwrap() > at);
    child.kill().await.unwrap();
}

/// Override even an inherited setting, without changing the clock of other tests.
fn budget_node() -> tokio::process::Command {
    let mut node = tokio::process::Command::new("node");
    node.env("PROOFKIN_TEST_NOW", PAGE_NOW.to_string());
    node
}

/// Writes the web UI performance check's fixture (e2e/perf/fixture.mjs) at `scale` times a busy
/// boss's volume today, including finished tasks, into profile `boss` of a new home, and starts
/// its web UI: the home, its agent, port and access token.
async fn budget_boss(scale: u32) -> (tempfile::TempDir, Agent, u16, String) {
    let home = tempfile::tempdir().unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = budget_node()
        .arg(root.join("e2e/perf/fixture.mjs"))
        .arg("--write")
        .arg(home.path().join("boss"))
        .arg("--scale")
        .arg(scale.to_string())
        .output()
        .await
        .expect("node must be installed to write the performance fixture");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "the fixture: {stderr}");
    let (agent, port, token) = ui_of_at(home.path(), "boss", Some(PAGE_NOW)).await;
    (home, agent, port, token)
}

/// The first view's GETs' strict budget (#3182): 1.5 s in all for a boss just started, held
/// only with [`STRICT_LOAD_BUDGET`] set, in a run of its own in a release build, as CI's
/// `latency` job runs it. In the suite, a debug build timed among the other tests' processes,
/// the time is printed and fails only above [`LOAD_BUDGET_CEILING`], so a regression still
/// shows.
const LOAD_BUDGET: Duration = Duration::from_millis(1500);
/// What the first view's GETs may take in the suite, however busy the machine is.
const LOAD_BUDGET_CEILING: Duration = Duration::from_secs(10);
/// The env flag that asks for the strict [`LOAD_BUDGET`], as CI's `latency` job sets it.
const STRICT_LOAD_BUDGET: &str = "PROOFKIN_STRICT_LOAD_BUDGET";

/// Holds the first view of a boss on the performance fixture at `scale` to its budget (#3182):
/// the whole page, loaded against it as a browser loads it (tests/load-budget.test.cjs), sends
/// at most 15 requests reading at most 300,000 bytes, no endpoint twice. On this warm agent
/// it checks the Settings sections' requests and time to quiet (#3536), then each card's first
/// read and the single detail reads on open (#3505). Another boss on the same
/// fixture, just started, answers only the first view's GETs, each in turn, within
/// [`LOAD_BUDGET`] in all with [`STRICT_LOAD_BUDGET`] set, else
/// within [`LOAD_BUDGET_CEILING`]. Prints what it measured.
async fn first_view_and_settings_keep_their_budgets(scale: u32) {
    let _timed = TIMED.lock().await;
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let (_home, agent, port, token) = budget_boss(scale).await;
    let out = budget_node()
        .arg(root.join("tests/load-budget.test.cjs"))
        .arg(scale.to_string())
        .arg(format!("http://127.0.0.1:{port}"))
        .arg(&token)
        .output()
        .await
        .expect("node must be installed to run the web UI's load budget test");
    agent.shutdown().await;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
    println!("{}", stdout.lines().next().unwrap());
    let sent: Vec<Value> = serde_json::from_str(stdout.lines().nth(1).unwrap()).unwrap();
    let gets: Vec<&str> = sent
        .iter()
        .filter(|r| r["method"] == "GET")
        .map(|r| r["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        gets.len(),
        11,
        "the first view reads what it shows: {gets:?}"
    );

    let (_cold_home, cold, port, token) = budget_boss(scale).await;
    let host = format!("127.0.0.1:{port}");
    let mut took = Vec::new();
    let started = std::time::Instant::now();
    for path in &gets {
        let asked = std::time::Instant::now();
        let answer = request(port, "GET", path, &host, Some(&token), None).await;
        assert_eq!(answer.status, 200, "GET {path}: {}", answer.body);
        took.push(format!("{path} {} ms", asked.elapsed().as_millis()));
    }
    let total = started.elapsed();
    cold.shutdown().await;
    let strict = std::env::var_os(STRICT_LOAD_BUDGET).is_some();
    let budget = if strict {
        LOAD_BUDGET
    } else {
        LOAD_BUDGET_CEILING
    };
    println!(
        "at scale {scale}, a boss just started answered the first view's {} GETs in {} ms \
         (budget {} ms{}): {}",
        gets.len(),
        total.as_millis(),
        budget.as_millis(),
        if strict {
            ""
        } else {
            ", the suite's ceiling; the strict budget runs alone in CI's latency job"
        },
        took.join(", "),
    );
    assert!(
        total <= budget,
        "the first view's GETs took {} ms in all, over {} ms: {}",
        total.as_millis(),
        budget.as_millis(),
        took.join(", "),
    );
}

/// Issues #3182, #3505: at today's volume of a busy boss (56 finished tasks, 100 Inbox
/// requests, 50 stand-in messages, 200 runs and a Lead session of 200 messages), the page's
/// first view sends at most 15 requests reading at most 300,000 bytes, and a boss just started
/// answers its GETs within 1.5 s in all (in CI's `latency` job; 10 s in the suite).
/// Settings opens in at most 8 requests and each section settles in 400 ms (10 s in the suite).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_first_view_keeps_its_load_budget_at_todays_volume() {
    first_view_and_settings_keep_their_budgets(1).await;
}

/// Issues #3182, #3505: at ten times today's volume (500 finished tasks, 1,000 Inbox requests, 500
/// stand-in messages, 2,000 runs and a Lead session of 2,000 messages), the page's first view
/// still sends at most 15 requests reading at most 300,000 bytes, and a boss just started
/// answers its GETs within 1.5 s in all (in CI's `latency` job; 10 s in the suite).
/// The same Settings request and time budgets hold at this volume too (#3536).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_first_view_keeps_its_load_budget_at_ten_times_todays_volume() {
    first_view_and_settings_keep_their_budgets(10).await;
}

/// Issues #3184, #3595: at today's volume (56 finished tasks), the whole page after startup
/// holds at most 5,000 elements, with no bodies built in closed dialogs or hidden Settings.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_first_view_keeps_its_element_budget_at_todays_volume() {
    task_rows_and_element_budget(1).await;
}

/// Issues #3184, #3595: on the performance fixture at ten times today's volume (500 finished tasks),
/// the page holds at most 5,000 elements, each Tasks group drawing a page of its cards with Show
/// more for the rest, and a progress event of a running task draws its card again and only it:
/// every other card and element of the list stays the same, with the focus and the scroll, in
/// at most 5 ms (the median of 15 events; tests/task-rows.test.cjs) with [`STRICT_LOAD_BUDGET`]
/// set, as CI's `latency` job runs it alone in a release build; 50 ms in the suite.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_tasks_progress_event_redraws_only_its_card_at_ten_times_todays_volume() {
    task_rows_and_element_budget(10).await;
}

async fn task_rows_and_element_budget(scale: u32) {
    let _timed = TIMED.lock().await;
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let (_home, agent, port, token) = budget_boss(scale).await;
    let out = budget_node()
        .arg(root.join("tests/task-rows.test.cjs"))
        .arg(scale.to_string())
        .arg(format!("http://127.0.0.1:{port}"))
        .arg(&token)
        .output()
        .await
        .expect("node must be installed to run the web UI's task rows test");
    agent.shutdown().await;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
    println!("{}", stdout.lines().next().unwrap());
}

/// Issue #3184: on the performance fixture at ten times today's volume, the Inbox draws a page of
/// its 1,000 and more requests, not all of them. A request ignored on the agent and read again
/// as a live update reads it draws only its own row again, every other row keeping its element,
/// and Show more draws the next page while the rows drawn before keep theirs
/// (tests/inbox-rows.test.cjs, the whole page in node). The page's clock stands still while it
/// compares the rows, so the test doesn't depend on the time of day.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_changed_inbox_request_redraws_only_its_row_at_ten_times_todays_volume() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let (_home, agent, port, token) = budget_boss(10).await;
    let out = budget_node()
        .arg(root.join("tests/inbox-rows.test.cjs"))
        .arg(format!("http://127.0.0.1:{port}"))
        .arg(&token)
        .output()
        .await
        .expect("node must be installed to run the Inbox's rows test");
    agent.shutdown().await;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
    println!("{}", stdout.trim());
}
