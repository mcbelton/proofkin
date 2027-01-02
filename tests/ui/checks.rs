// The tests of checks: proposing, trying and sharing a folder's, and running them on demand, with
// the results of end-to-end and performance runs.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

/// The JSON lines of a streamed answer's body (its chunk sizes left out).
fn json_lines(body: &str) -> Vec<Value> {
    body.lines()
        .map(str::trim)
        .filter(|line| line.starts_with('{'))
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// Issue #1038: the page runs a folder's checks on its peer now. Streamed, as
/// `proofkin checks run` asks, their output comes as it is made, and the run is kept with
/// its signed evidence; what can't run is refused in words.
#[tokio::test]
async fn checks_run_on_demand_from_the_page_stream_their_output_and_keep_a_run() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let checks = [("hello".to_owned(), "echo checked the folder".to_owned())].into();
    let (page, _worker, _events) = check_run_page(home.path(), folder.path(), checks).await;
    let state = page.call("GET", "/api/state", None).await.json();
    let peer = state["peers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "worker")
        .cloned()
        .unwrap();
    assert_eq!(peer["check_runs"], true, "{peer}");

    let ask = json!({ "peer": "worker", "share": "app", "checks": ["hello"], "stream": true });
    let answer = page.call("POST", "/api/checks/run", Some(ask)).await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert!(answer.headers.contains("application/x-ndjson"));
    let lines = json_lines(&answer.body);
    assert_eq!(lines[0]["text"], "sent to worker", "{lines:?}");
    let streamed: String = lines.iter().filter_map(|l| l["output"].as_str()).collect();
    assert!(streamed.contains("checked the folder"), "{lines:?}");
    let done = lines.last().unwrap();
    assert_eq!((&done["done"], &done["ok"]), (&json!(true), &json!(true)));
    assert!(
        done["output"]
            .as_str()
            .unwrap()
            .contains("Ran in folder 'app'")
    );
    let run = done["run"].as_str().unwrap();
    let runs = runs_listed(page.port, &page.token, 1).await;
    assert_eq!(runs[0]["id"], run);
    let details = page.call("GET", &format!("/api/runs/{run}"), None).await;
    assert_eq!(details.status, 200, "{}", details.body);
    let details = details.json();
    assert_eq!(details["signatures"][0]["ok"], true, "{details}");
    assert!(
        details["report"]
            .as_str()
            .unwrap()
            .contains("hello passes on worker:app"),
        "{details}"
    );
    assert_eq!(details["e2e"], 0);

    // Not streamed: the task's card, which ends with its run.
    let ask = json!({ "peer": "worker", "share": "app", "checks": ["hello"] });
    let card = page.call("POST", "/api/checks/run", Some(ask)).await;
    assert_eq!(card.status, 200, "{}", card.body);
    let card = check_run_card(&page, &card.json()["id"]).await;
    assert_eq!(card["status"], "done", "{card}");
    assert!(card["run"].is_string(), "{card}");

    for (ask, error) in [
        (
            json!({ "peer": "worker", "share": "app", "checks": ["deploy"] }),
            "folder 'app' on worker has no check named 'deploy' (it has: hello)",
        ),
        (
            json!({ "peer": "worker", "share": "docs", "checks": ["hello"] }),
            "worker shares no folder named 'docs' with you",
        ),
        (
            json!({ "peer": "worker", "share": "app", "checks": [] }),
            "pick at least one check to run",
        ),
        (
            json!({ "peer": "nobody", "share": "app", "checks": ["hello"] }),
            "nobody is not connected",
        ),
    ] {
        let refused = page.call("POST", "/api/checks/run", Some(ask)).await;
        assert_eq!(refused.status, 400, "{}", refused.body);
        assert_eq!(refused.json()["error"], error);
    }
}

/// The card of task `id`, once it has finished.
async fn check_run_card(page: &ChatPage, id: &Value) -> Value {
    tokio::time::timeout(wait(), async {
        loop {
            let state = page.call("GET", "/api/state", None).await.json();
            if let Some(card) = state["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|card| &card["id"] == id && card["status"] != "running")
            {
                return card.clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the check run finished")
}

fn copy_folder(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let path = entry.unwrap().path();
        let target = to.join(path.file_name().unwrap());
        if path.is_dir() {
            copy_folder(&path, &target);
        } else {
            std::fs::copy(&path, &target).unwrap();
        }
    }
}

/// Issue #1038: an `e2e` check's Playwright report (a fixture's here) is kept with its run:
/// each test's result, failures first, with screenshots shown inline, a failure's trace and
/// video to download, and the accessibility violations axe found.
#[tokio::test]
async fn an_e2e_checks_results_screenshots_and_failures_are_kept_and_shown() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/e2e");
    copy_folder(&fixture, folder.path());
    // Stands in for Playwright: writes its report where the check asks, and fails.
    let command = if cfg!(windows) {
        r#"copy /y report.json "%PLAYWRIGHT_JSON_OUTPUT_FILE%" >nul & echo 1 failed & exit /b 1"#
    } else {
        r#"cp report.json "$PLAYWRIGHT_JSON_OUTPUT_FILE"; echo 1 failed; exit 1"#
    };
    let checks = [("e2e".to_owned(), command.to_owned())].into();
    let (page, _worker, _events) = check_run_page(home.path(), folder.path(), checks).await;

    let ask = json!({ "peer": "worker", "share": "app", "checks": ["e2e"] });
    let card = page.call("POST", "/api/checks/run", Some(ask)).await;
    assert_eq!(card.status, 200, "{}", card.body);
    let card = check_run_card(&page, &card.json()["id"]).await;
    assert_eq!(card["status"], "failed", "{card}");
    let run = card["run"].as_str().unwrap().to_owned();
    let details = page
        .call("GET", &format!("/api/runs/{run}"), None)
        .await
        .json();
    assert_eq!(details["e2e"], 1, "{details}");
    assert_eq!(
        details["signatures"][0]["ok"], true,
        "the files' hashes stay signed when their bytes are kept apart: {details}"
    );

    let shown = page
        .call("GET", &format!("/api/runs/{run}/e2e"), None)
        .await;
    assert_eq!(shown.status, 200, "{}", shown.body);
    let report = &shown.json()["reports"][0];
    assert_eq!(report["check"], "e2e");
    assert_eq!(
        report["tally"],
        "2 passed, 1 failed, 1 flaky, 1 skipped; 1 accessibility violation"
    );
    let tests = report["tests"].as_array().unwrap();
    let statuses: Vec<&str> = tests
        .iter()
        .map(|t| t["status"].as_str().unwrap())
        .collect();
    assert_eq!(
        statuses,
        ["failed", "flaky", "passed", "passed", "skipped"],
        "failures first"
    );
    let failed = &tests[0];
    assert_eq!(failed["title"], "sign in › rejects a wrong password");
    assert!(failed["error"].as_str().unwrap().contains("toBeVisible"));
    let shot = failed["screenshots"][0]["src"].as_str().unwrap();
    assert!(shot.starts_with("data:image/png;base64,"), "{shot}");
    assert_eq!(report["violations"][0]["id"], "color-contrast");

    let trace = failed["trace"]["sha256"].as_str().unwrap();
    let file = page
        .call("GET", &format!("/api/runs/{run}/e2e/{trace}"), None)
        .await;
    assert_eq!(file.status, 200);
    assert!(file.headers.contains("content-type: application/zip"));
    assert!(
        file.headers.contains("filename=\"trace.zip\""),
        "{}",
        file.headers
    );
    let video = failed["video"]["sha256"].as_str().unwrap();
    let file = page
        .call("GET", &format!("/api/runs/{run}/e2e/{video}"), None)
        .await;
    assert_eq!(file.status, 200);
    assert!(file.headers.contains("content-type: video/webm"));
    let none = "0".repeat(64);
    let missing = page
        .call("GET", &format!("/api/runs/{run}/e2e/{none}"), None)
        .await;
    assert_eq!(missing.status, 404);
    assert!(missing.json()["error"].is_string());
}

/// Issue #1039: a `perf` check's metrics (k6's summary, a fixture's here) and the model's
/// analysis are kept with its run and shown: each endpoint's latency, throughput and error
/// rate, the slowest named, the analysis's fixes; filing them needs a linked tracker, and
/// only the analysis's own fixes can be filed.
#[tokio::test]
async fn a_perf_runs_metrics_and_analysis_are_shown_and_its_fixes_filed_on_request() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("perf")
        .join("k6-summary.json");
    // Stands in for k6: writes its summary where the check asks.
    let command = if cfg!(windows) {
        format!(
            r#"copy /y "{}" "%PROOFKIN_PERF_DIR%\k6-summary.json" >nul"#,
            fixture.display()
        )
    } else {
        format!(
            r#"cp "{}" "$PROOFKIN_PERF_DIR/k6-summary.json""#,
            fixture.display()
        )
    };
    std::fs::create_dir_all(folder.path().join("perf")).unwrap();
    std::fs::write(
        folder.path().join("perf").join("analysis.md"),
        "# Performance analysis\n\nSlowest: GET /search (p95 420.5 ms)\n\n\
         ## F1: Cache the search index\nCause: every search rebuilds it.\n\
         Where: src/search.rs\nFix: build it once.\n",
    )
    .unwrap();
    let checks = [("perf".to_owned(), command)].into();
    let (page, _worker, _events) = check_run_page(home.path(), folder.path(), checks).await;

    let ask = json!({ "peer": "worker", "share": "app", "checks": ["perf", "perf:analysis"] });
    let card = page.call("POST", "/api/checks/run", Some(ask)).await;
    assert_eq!(card.status, 200, "{}", card.body);
    let card = check_run_card(&page, &card.json()["id"]).await;
    assert_eq!(card["status"], "done", "{card}");
    let run = card["run"].as_str().unwrap().to_owned();
    let details = page
        .call("GET", &format!("/api/runs/{run}"), None)
        .await
        .json();
    assert_eq!(details["perf"], 1, "{details}");
    assert_eq!(details["signatures"][0]["ok"], true, "{details}");

    let shown = page
        .call("GET", &format!("/api/runs/{run}/perf"), None)
        .await;
    assert_eq!(shown.status, 200, "{}", shown.body);
    let report = &shown.json()["reports"][0];
    assert_eq!(report["check"], "perf");
    assert_eq!(report["tool"], "k6");
    assert_eq!(report["passed"], true, "{report}");
    assert_eq!(report["slowest"], "GET /search");
    assert_eq!(report["total"]["p95_ms"], 338.2);
    assert_eq!(report["total"]["requests"], 3000);
    let names: Vec<&str> = report["endpoints"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["GET /items/{id}", "GET /search", "POST /orders"]);
    assert_eq!(report["endpoints"][1]["p99_ms"], 910.2);
    assert_eq!(report["endpoints"][1]["error_rate"], 0.01);
    assert_eq!(report["analysis"]["fixes"][0]["id"], "F1");
    assert_eq!(report["analysis"]["fixes"][0]["place"], "src/search.rs");

    for (ask, error) in [
        (
            json!({ "report": 0, "fixes": ["F1"] }),
            "this agent has no tracker: link one to file issues",
        ),
        (
            json!({ "report": 0, "fixes": ["F9"] }),
            "the analysis has no fix F9",
        ),
        (
            json!({ "report": 0, "fixes": [] }),
            "choose the fixes to file",
        ),
        (
            json!({ "report": 3, "fixes": ["F1"] }),
            "the run has no such performance report",
        ),
    ] {
        let refused = page
            .call("POST", &format!("/api/runs/{run}/perf/issues"), Some(ask))
            .await;
        assert_eq!(refused.status, 400, "{}", refused.body);
        assert_eq!(refused.json()["error"], error);
    }
}

/// Issue #1152: a shared folder's Checks… dialog proposes the checks its files suggest, each
/// saying where it came from, less what its checks already run. Try checks runs the checks
/// as the owner kept or edited them once, here, in a clean checkout of the folder's commit,
/// and answers each one's result and time, saving nothing: a failing one shows as failed.
/// Save checks saves just the checks the owner kept, and the page shows them.
#[tokio::test]
async fn the_checks_dialog_proposes_tries_and_saves_only_the_checks_the_owner_keeps() {
    let home = tempfile::tempdir().unwrap();
    let repo = git_repo();
    std::fs::write(repo.path().join("go.mod"), "module example.com/shop\n").unwrap();
    let (agent, port, token) = ui_of(home.path(), "detector").await;
    let profile = Profile::open_in(home.path(), "detector").unwrap();
    let only_vet: std::collections::BTreeMap<String, String> =
        [("vet".to_owned(), "go vet ./...".to_owned())].into();
    let (_, shares) = profile
        .update_shares(|shares| {
            shares.add_with("shop", repo.path(), Access::Full, only_vet.clone(), false)?;
            Ok(())
        })
        .unwrap();
    agent.set_shares(shares);
    let page = ChatPage {
        agent,
        port,
        host: format!("127.0.0.1:{port}"),
        token,
    };
    let saved = || {
        profile
            .shares()
            .unwrap()
            .get("shop")
            .unwrap()
            .checks
            .clone()
    };

    let proposed = page
        .call("GET", "/api/shares/shop/checks/proposed", None)
        .await;
    assert_eq!(proposed.status, 200, "{}", proposed.body);
    let proposed = proposed.json();
    assert_eq!(proposed["checks"], json!({ "vet": "go vet ./..." }));
    // `vet` runs go vet already: only go test is proposed.
    assert_eq!(
        proposed["proposals"],
        json!([{ "name": "test", "command": "go test ./...", "source": "go.mod (go test)" }])
    );
    assert_eq!(proposed["workers"][0]["here"], true, "{proposed}");

    let ask = json!({ "checks": { "build": "git --version", "test": "exit 3" } });
    let tried = page
        .call("POST", "/api/shares/shop/checks/try", Some(ask))
        .await;
    assert_eq!(tried.status, 200, "{}", tried.body);
    let tried = tried.json();
    assert_eq!(tried["here"], true, "{tried}");
    let on = tried["on"].as_str().unwrap();
    assert!(
        on.contains(" at ") && on.ends_with(", in a clean checkout"),
        "{on}"
    );
    let result = |name: &str| {
        let results = tried["results"].as_array().unwrap();
        let found = results.iter().find(|r| r["name"] == name).unwrap();
        (
            found["passed"].as_bool().unwrap(),
            found["outcome"].as_str().unwrap().to_owned(),
        )
    };
    let (passed, outcome) = result("build");
    assert!(passed && outcome.starts_with("exit 0 in "), "{tried}");
    let (passed, outcome) = result("test");
    assert!(!passed && outcome.starts_with("exit 3 in "), "{tried}");
    assert_eq!(saved(), only_vet, "trying checks adds none");
    let none = page
        .call(
            "POST",
            "/api/shares/shop/checks/try",
            Some(json!({ "checks": {} })),
        )
        .await;
    assert_eq!(none.status, 400, "{}", none.body);
    assert_eq!(none.json()["error"], "pick at least one check to try");

    // The owner keeps vet and build, and drops test, which failed.
    let both = json!({ "build": "git --version", "vet": "go vet ./..." });
    let keep = page
        .call(
            "PUT",
            "/api/shares/shop/checks",
            Some(json!({ "checks": both })),
        )
        .await;
    assert_eq!(keep.status, 200, "{}", keep.body);
    assert_eq!(keep.json(), json!({ "name": "shop", "checks": both }));
    assert_eq!(serde_json::to_value(saved()).unwrap(), both);
    let state = page.call("GET", "/api/state", None).await.json();
    let shown = state["me"]["shares"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "shop")
        .map(|s| s["checks"].clone());
    assert_eq!(shown, Some(both.clone()), "{state}");

    let bad = page
        .call(
            "PUT",
            "/api/shares/shop/checks",
            Some(json!({ "checks": { "no good": "true" } })),
        )
        .await;
    assert_eq!(bad.status, 400, "{}", bad.body);
    assert!(
        bad.json()["error"]
            .as_str()
            .unwrap()
            .contains("invalid check name")
    );
    assert_eq!(serde_json::to_value(saved()).unwrap(), both);
    let unknown = page
        .call(
            "PUT",
            "/api/shares/nope/checks",
            Some(json!({ "checks": {} })),
        )
        .await;
    assert_eq!(unknown.status, 404, "{}", unknown.body);
    page.agent.shutdown().await;
}

/// Issue #1152: Try checks on a connected worker runs, once, the checks of those names its
/// folder of that name has, with the worker's own commands, and reports each one's result
/// and time: a check failing there shows as failed, and the names it hasn't are skipped. Its
/// signed run is kept, so the time of the check that passed seeds the check history (#1109);
/// none is added to the folder's checks.
#[tokio::test]
async fn try_checks_on_a_worker_reports_a_failing_check_and_seeds_the_check_history() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let checks = [
        ("lint".to_owned(), "echo linted".to_owned()),
        ("test".to_owned(), "exit 3".to_owned()),
    ]
    .into();
    let (page, _worker, _events) = check_run_page(home.path(), folder.path(), checks).await;
    let mine = git_repo();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (_, shares) = profile
        .update_shares(|shares| {
            shares.add("app", mine.path(), Access::Full)?;
            Ok(())
        })
        .unwrap();
    page.agent.set_shares(shares);

    let proposed = page
        .call("GET", "/api/shares/app/checks/proposed", None)
        .await;
    assert_eq!(proposed.status, 200, "{}", proposed.body);
    let workers = proposed.json()["workers"].clone();
    assert_eq!(workers[0]["here"], true, "{workers}");
    assert_eq!(workers[1]["name"], "worker", "{workers}");
    assert_eq!(workers[1]["here"], false, "{workers}");
    assert_eq!(workers[1]["checks"], json!(["lint", "test"]), "{workers}");

    let ask = json!({
        "worker": "worker",
        "checks": { "lint": "npm run lint", "test": "npm test", "typecheck": "tsc --noEmit" },
    });
    let tried = page
        .call("POST", "/api/shares/app/checks/try", Some(ask))
        .await;
    assert_eq!(tried.status, 200, "{}", tried.body);
    let tried = tried.json();
    assert_eq!(tried["here"], false, "{tried}");
    assert_eq!(tried["skipped"], json!(["typecheck"]), "{tried}");
    let results = tried["results"].as_array().unwrap();
    let lint = results.iter().find(|r| r["name"] == "lint").unwrap();
    assert_eq!(lint["command"], "echo linted", "the worker's own: {tried}");
    assert_eq!(lint["passed"], true, "{tried}");
    assert!(lint["outcome"].as_str().unwrap().starts_with("exit 0 in "));
    let test = results.iter().find(|r| r["name"] == "test").unwrap();
    assert_eq!(test["passed"], false, "{tried}");
    assert!(test["outcome"].as_str().unwrap().starts_with("exit 3 in "));

    let run = tried["run"].as_str().unwrap();
    let details = page.call("GET", &format!("/api/runs/{run}"), None).await;
    assert_eq!(details.status, 200, "{}", details.body);
    let details = details.json();
    assert_eq!(details["signatures"][0]["ok"], true, "{details}");
    let history = proofkin::check_history::CheckHistory::load(
        &profile.runs_dir(),
        proofkin::runs::unix_now(),
    );
    assert!(history.check_typical("worker", "app", "lint").is_some());
    assert_eq!(history.check_typical("worker", "app", "test"), None);
    assert!(
        profile
            .shares()
            .unwrap()
            .get("app")
            .unwrap()
            .checks
            .is_empty()
    );
    page.agent.shutdown().await;
}

/// Issue #1152: `proofkin share add` says which checks a folder's files propose (here the
/// run: steps of its CI workflow), and `share checks --detect` prints each with where it
/// came from; with no terminal to ask on it adds none. With --try, the kept checks run once
/// on the folder's default branch first: the one failing there is reported and left out, not
/// added silently, and the one that passed is added. `share checks --try` tries the folder's
/// checks again and changes nothing.
#[test]
fn share_checks_detect_try_reports_a_check_failing_on_the_default_branch_and_leaves_it_out() {
    let home = tempfile::tempdir().unwrap();
    let repo = git_repo();
    let workflows = repo.path().join(".github").join("workflows");
    std::fs::create_dir_all(&workflows).unwrap();
    std::fs::write(
        workflows.join("ci.yml"),
        "name: CI\non: [push]\njobs:\n  test:\n    runs-on: ubuntu-latest\n    steps:\n      \
         - uses: actions/checkout@v4\n      - name: Version\n        run: git --version\n      \
         - name: Unit tests\n        run: git ls-files --error-unmatch tests/missing.txt\n",
    )
    .unwrap();
    git(repo.path(), &["add", "-A"]);
    git(
        repo.path(),
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "ci",
        ],
    );
    let proofkin = |args: &[&str]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
            .args(args)
            .args(["--profile", "alice"])
            .env("PROOFKIN_HOME", home.path())
            .env("PROOFKIN_SECRET_STORE", "file")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let said = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace("\r\n", "\n");
        (out.status.success(), said(&out.stdout) + &said(&out.stderr))
    };
    let checks = || {
        Profile::open_in(&home.path().join("profiles"), "alice")
            .unwrap()
            .shares()
            .unwrap()
            .get("shop")
            .map(|s| s.checks.clone())
            .unwrap_or_default()
    };

    let path = repo.path().to_str().unwrap();
    let (ok, said) = proofkin(&["share", "add", "shop", path, "--access", "full"]);
    assert!(ok, "{said}");
    assert!(
        said.contains(
            "its files propose the checks ci-version, ci-unit-tests: see them and pick which to \
             keep with proofkin share checks shop --detect --try --profile alice"
        ),
        "{said}"
    );
    assert!(
        checks().is_empty(),
        "none is added before the owner keeps it"
    );

    let (ok, said) = proofkin(&["share", "checks", "shop", "--detect"]);
    assert!(ok, "{said}");
    for text in [
        "  ci-version: git --version\n      from .github/workflows/ci.yml, job \"test\", step \
         \"Version\"",
        "  ci-unit-tests: git ls-files --error-unmatch tests/missing.txt\n      from \
         .github/workflows/ci.yml, job \"test\", step \"Unit tests\"",
        "No checks were added: there is no terminal to ask on; add --yes to keep them all",
    ] {
        assert!(said.contains(text), "missing {text:?} in {said}");
    }
    assert!(checks().is_empty());

    let (ok, said) = proofkin(&["share", "checks", "shop", "--detect", "--try", "--yes"]);
    assert!(ok, "{said}");
    for text in [
        ", in a clean checkout:\n",
        "  passed ci-version: exit 0 in ",
        "  FAILED ci-unit-tests: exit 1 in ",
        "left out, as it failed on the default branch: ci-unit-tests",
        "'shop' adds the checks ci-version; its checks: ci-version",
    ] {
        assert!(said.contains(text), "missing {text:?} in {said}");
    }
    let only_version: std::collections::BTreeMap<String, String> =
        [("ci-version".to_owned(), "git --version".to_owned())].into();
    assert_eq!(checks(), only_version);

    let (ok, said) = proofkin(&["share", "checks", "shop", "--try"]);
    assert!(
        ok && said.contains("  passed ci-version: exit 0 in "),
        "{said}"
    );
    assert_eq!(checks(), only_version);
}
