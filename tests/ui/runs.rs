// The tests of runs and the audit log: the Runs view and its statistics, evidence runs and their
// reports, a run's pull request, and searching and paging both.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

/// #2470: the Performance view's run card shows where its models spent their time, as
/// `runs[].timing` gives it: a table of its tool calls by kind with the shell's classes under the
/// shell, its model turns, its machines' load and each check's build apart from its run, and
/// nothing for a run whose members timed no attempt (tests/run_stats_timing.test.cjs).
#[test]
fn the_performance_view_shows_where_each_runs_models_spent_their_time() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("run_stats_timing.test.cjs"))
        .output()
        .expect("node must be installed to run the run stats timing tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #2267: `GET /api/runs/stats` answers what `proofkin runs stats --json` prints, with
/// the same filters and field names, read from the boss's runs folder: each run's time by part,
/// largest first, its premium requests by step, its totals, its attempts' time per tool kind and
/// per shell command class (#2470) and its bottleneck flags (with
/// their evidence and fixes), the tasks per day and per member, the runs without a ledger
/// counted and a malformed ledger noted. The command prints the flags in words too. It has the
/// access the Runs view's other data has: none without the page's token. A filter that isn't a
/// duration or a plan's ID is refused, saying why.
#[tokio::test]
async fn runs_stats_answer_what_the_clis_json_prints_with_the_runs_views_access() {
    use std::collections::BTreeMap;

    use proofkin::llm::timing::{ShellClass, ToolKind, Total};
    use proofkin::run_ledger::{
        Attempt, Event, EventKind, Execution, Reason, RunLedger, Split, StepLedger, TaskEnd,
        Timing, Usage,
    };
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("profiles");
    let runs = Profile::open_in(&root, "boss").unwrap().runs_dir();
    let now = u64::try_from(Utc::now().timestamp_millis()).unwrap();
    let (minute, hour): (u64, u64) = (60_000, 3_600_000);
    // A run of plan 12 and one of plan 13, each with a task on w1: 20 minutes waiting for a
    // slot, 50 for its model and 10 for its check, for 15 premium requests. Its model's one
    // attempt, as w1 timed it (#2470), ran shell commands for 6 minutes (tests 2, builds 4)
    // and edits for 1. Plan 12's owner paused its step 3 times, which cancelled its tasks.
    let kept = |id: &str, plan: u64, paused: u64| {
        let checks = BTreeMap::from([("test".to_owned(), 10 * minute)]);
        let worked = Split {
            wall_ms: 60 * minute,
            model_ms: 50 * minute,
            checks_ms: 10 * minute,
            checks: checks.clone(),
            ..Split::default()
        };
        let total = |calls, ms| Total { calls, ms };
        let timing = Timing {
            model_ms: 50 * minute,
            kinds: BTreeMap::from([
                (ToolKind::Shell, total(5, 6 * minute)),
                (ToolKind::Edit, total(9, minute)),
            ]),
            shell: BTreeMap::from([
                (ShellClass::Build, total(2, 4 * minute)),
                (ShellClass::Test, total(3, 2 * minute)),
            ]),
            ..Timing::default()
        };
        let task = Execution {
            run: id.into(),
            task: Some(1),
            member: "w1".into(),
            placed_unix_ms: now - hour,
            end: Some(TaskEnd::Finished),
            split: worked,
            attempts: vec![Attempt {
                n: 1,
                timing: Some(timing),
                ..Attempt::default()
            }],
            usage: Some(Usage {
                premium_requests: Some(15.0),
                ..Usage::default()
            }),
            ..Execution::default()
        };
        let time = Split {
            wall_ms: 80 * minute,
            slot_ms: 20 * minute,
            model_ms: 50 * minute,
            checks_ms: 10 * minute,
            checks,
            ..Split::default()
        };
        let build = StepLedger {
            time: BTreeMap::from([(id.to_owned(), time)]),
            executions: vec![task],
            events: (0..paused)
                .map(|n| Event {
                    run: id.into(),
                    at_unix_ms: now - 2 * hour + n * minute,
                    kind: EventKind::Cancelled,
                    member: "w1".into(),
                    reason: Reason::Paused,
                })
                .collect(),
            ..StepLedger::default()
        };
        let ledger = RunLedger {
            version: proofkin::run_ledger::VERSION,
            run: id.into(),
            plan: Some(plan),
            started_unix_ms: now - 2 * hour,
            updated_unix_ms: now - minute,
            finished_unix_ms: Some(now - minute),
            steps: BTreeMap::from([("build".to_owned(), build)]),
            ..RunLedger::default()
        };
        let path = RunLedger::path(&runs, id);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, serde_json::to_vec(&ledger).unwrap()).unwrap();
    };
    kept("20261210-090000-000aa", 12, 3);
    kept("20261210-100000-000bb", 13, 0);
    // A malformed ledger, and a run of plan 12 without one.
    let write = |id: &str, file: &str, text: &str| {
        let folder = runs.join(id);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(file), text).unwrap();
    };
    write("20261210-110000-000cc", "metrics.json", "{ not a ledger");
    write("20261210-120000-000dd", "run.json", r#"{ "plan": 12 }"#);

    let (agent, port, token) = ui_of(&root, "boss").await;
    let host = format!("127.0.0.1:{port}");
    // The access of the Runs view's other data: none without the page's token.
    for path in [
        "/api/runs",
        "/api/runs/stats",
        "/api/runs/stats?since=7d&plan=12",
    ] {
        let refused = request(port, "GET", path, &host, None, None).await;
        assert_eq!(refused.status, 401, "{path}: {}", refused.body);
    }
    let path = "/api/runs/stats?since=7d&plan=12";
    let answered = request(port, "GET", path, &host, Some(&token), None).await;
    assert_eq!(answered.status, 200, "{}", answered.body);
    let api = answered.json();
    assert_eq!(api["since"], "7d");
    assert_eq!(api["plan"], 12);
    assert_eq!(api["runs"].as_array().map(Vec::len), Some(1));
    let run = &api["runs"][0];
    assert_eq!(run["run"], "20261210-090000-000aa");
    assert_eq!(
        run["time_by_part"],
        json!([
            { "part": "model", "check": null, "ms": 50 * minute },
            { "part": "slot", "check": null, "ms": 20 * minute },
            { "part": "checks", "check": "test", "ms": 10 * minute },
        ])
    );
    let premium = json!([{ "step": "build", "premium_requests": 15.0 }]);
    assert_eq!(run["premium_requests_by_step"], premium);
    let totals = json!({
        "wall_ms": 80 * minute, "tasks": 1, "done": 1, "cancelled": 0, "attempts": 1,
        "rounds": 0, "moves": 0, "refusals": 0, "premium_requests": 15.0,
        "input_tokens": null, "output_tokens": null, "cost_usd": null,
    });
    assert_eq!(run["totals"], totals);
    // Its attempts' time per tool kind and per shell command class, the longest first.
    let timing = json!({
        "attempts": 1, "model_ms": 50 * minute,
        "kinds": [
            { "kind": "shell", "calls": 5, "ms": 6 * minute },
            { "kind": "edit", "calls": 9, "ms": minute },
        ],
        "shell": [
            { "class": "build", "calls": 2, "ms": 4 * minute },
            { "class": "test", "calls": 3, "ms": 2 * minute },
        ],
        "provider": null, "load": null, "checks": [],
    });
    assert_eq!(run["timing"], timing);
    let bottlenecks = json!([{
        "flag": "many_cancellations", "cancellations": 3, "by_timeout": 0, "by_pause": 3,
        "steps": ["build"], "at_least": 3,
        "says": "Its steps' tasks were cancelled 3 times, 0 by their timeout and 3 by a pause \
                 (build 3): at least 3.",
        "fix": "Hold step build before it starts, with a sign-off (`approve`) or a `wait:` \
                line, rather than pausing it while it runs: each pause cancels its task.",
    }]);
    assert_eq!(run["bottlenecks"], bottlenecks);
    let members = json!([{
        "member": "w1", "tasks": 1, "done": 1, "cancelled": 0, "premium_requests": 15.0,
        "model_ms": 50 * minute, "checks_ms": 10 * minute,
    }]);
    assert_eq!(api["members"], members);
    assert_eq!(api["days"].as_array().map(Vec::len), Some(1));
    assert_eq!(api["days"][0]["tasks"], 1);
    assert_eq!(api["without_ledger"], 1);
    let skipped = json!([{
        "run": "20261210-110000-000cc",
        "why": "its ledger isn't valid JSON (line 1, column 3)",
    }]);
    assert_eq!(api["skipped"], skipped);

    // The command line prints the same, as JSON, and in words.
    let cli = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
            .args(["runs", "stats"])
            .args(args)
            .args(["--profile", "boss"])
            .env("PROOFKIN_HOME", home.path())
            .env("PROOFKIN_SECRET_STORE", "file")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap()
    };
    let out = cli(&["--since", "7d", "--plan", "12", "--json"]);
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{said}");
    let mut printed: Value = serde_json::from_slice(&out.stdout).unwrap();
    // But for the moment each looked back from.
    let asked = api["since_unix_ms"].as_u64().unwrap();
    let looked = printed["since_unix_ms"].as_u64().unwrap();
    assert!(looked.abs_diff(asked) < 600_000, "{asked} {looked}");
    printed["since_unix_ms"] = api["since_unix_ms"].clone();
    assert_eq!(printed, api);
    let out = cli(&["--plan", "12"]);
    let text = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
    let head = "Plan 12's runs, from their ledgers: 1 run\n";
    assert!(text.starts_with(head), "{text}");
    let flagged = format!(
        "\n  Bottlenecks: 1\n    - {}\n      Fix: {}\n",
        bottlenecks[0]["says"].as_str().unwrap(),
        bottlenecks[0]["fix"].as_str().unwrap()
    );
    assert!(text.contains(&flagged), "{text}");
    let inside = "\n  Inside its models (1 attempt timed): 50 min of model time\n    Tool calls: \
                  shell 6 min in 5 calls (build 4 min, test 2 min); edits 1 min in 9 calls\n";
    assert!(text.contains(inside), "{text}");
    let out = cli(&["--since", "7"]);
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success() && said.contains("a duration is a number and a unit"),
        "{said}"
    );

    // A filter that isn't one is refused, in the API's words.
    for (query, ends) in [
        ("plan=abc", r#"a number like 12, not "abc""#),
        ("plan=..%2F12", r#"a number like 12, not "../12""#),
        ("since=7", r#"like 7d, not "7""#),
    ] {
        let path = format!("/api/runs/stats?{query}");
        let refused = request(port, "GET", &path, &host, Some(&token), None).await;
        assert_eq!(refused.status, 400, "{query}: {}", refused.body);
        let body = refused.json();
        let error = body["error"].as_str().unwrap_or_default();
        assert!(error.ends_with(ends), "{query}: {error}");
    }
    agent.shutdown().await;
}

/// Save signed runs through the live profile's index, then load the list as the page does.
async fn indexed_evidence_runs(home: &std::path::Path, count: usize) -> (ChatPage, Profile) {
    use proofkin::evidence::{Evidence, EvidenceKind};
    use proofkin::plan::{Plan, StepState};
    use proofkin::runs::RunRecord;

    let page = page_of(home, "boss").await;
    let profile = Profile::open_in(home, "boss").unwrap();
    let worker = SecretKey::generate();
    let record = |steps: u64| {
        let text = (1..=steps)
            .map(|i| format!("work{i} @worker Check item {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let plan = Plan::parse(&text).unwrap();
        let mut states = std::collections::BTreeMap::new();
        for i in 1..=steps {
            let evidence = Evidence::new(
                EvidenceKind::Task,
                "worker",
                worker.public(),
                page.agent.id(),
                i,
            );
            states.insert(
                format!("work{i}"),
                StepState::Done {
                    peer: "worker".into(),
                    output: "Checked".into(),
                    evidence: Some(evidence.sign("Checked", &worker)),
                    verified: true,
                    patch: None,
                    model: None,
                    note: None,
                    pull: None,
                    built_on: None,
                    repo: None,
                    handed_on_by: Vec::new(),
                },
            );
        }
        RunRecord::new(
            "boss",
            &page.id(),
            &text,
            &plan,
            &states,
            proofkin::runs::unix_now(),
        )
    };
    let (short, long) = (record(3), record(14));
    for n in 1..=count {
        let mut run = if n == 2 { &long } else { &short }.clone();
        run.id = format!("run-{n:04}");
        run.resumes = match n {
            3 | 5 => Some("run-0001".into()),
            4 => Some("run-0002".into()),
            _ => None,
        };
        run.save(&profile.runs_dir()).unwrap();
    }
    let list = page.call("GET", "/api/runs?limit=20", None).await;
    assert_eq!(list.status, 200, "{}", list.body);
    assert_eq!(list.json()["total"], count);
    (page, profile)
}

/// #3691: measure the whole HTTP request, not profile creation or the initial index build.
#[tokio::test]
async fn opening_short_and_long_evidence_runs_among_901_saved_runs() {
    let _timed = TIMED.lock().await;
    let home = tempfile::tempdir().unwrap();
    let (page, _) = indexed_evidence_runs(home.path(), 901).await;
    for (id, steps) in [("run-0001", 3), ("run-0002", 14)] {
        let path = format!("/api/runs/{id}");
        let mut samples = [Duration::ZERO; 5];
        for took in &mut samples {
            let start = std::time::Instant::now();
            let reply = page.call("GET", &path, None).await;
            *took = start.elapsed();
            assert_eq!(reply.status, 200, "{}", reply.body);
            let details = reply.json();
            assert_eq!(details["summary"]["steps"], steps);
            let signatures = details["signatures"].as_array().unwrap();
            assert_eq!(signatures.len(), steps);
            assert!(signatures.iter().all(|check| check["ok"] == true));
            assert_eq!(details["can_resume"], false);
            assert!(details.get("resume").is_none());
        }
        samples.sort();
        eprintln!(
            "GET {path} ({steps} steps): {samples:?}, median {:?}",
            samples[2]
        );
        let preview = page
            .call("GET", &format!("{path}/resume-preview"), None)
            .await;
        assert_eq!(preview.status, 200, "{}", preview.body);
        assert_eq!(
            preview.json()["refused"],
            format!("every step of run {id} is done: there is nothing to resume")
        );
    }
    page.agent.shutdown().await;
}

#[tokio::test]
async fn reopening_a_run_rejects_a_signed_record_changed_since_the_first_request() {
    use proofkin::plan::StepState;
    use proofkin::runs::RunRecord;

    let home = tempfile::tempdir().unwrap();
    let (page, profile) = indexed_evidence_runs(home.path(), 1).await;
    let path = "/api/runs/run-0001";
    let first = page.call("GET", path, None).await;
    assert_eq!(first.status, 200, "{}", first.body);
    assert_eq!(first.json()["signatures"][0]["ok"], true);

    // Leave the output, signature, saved verified flag and in-memory index untouched.
    let dir = profile.runs_dir();
    let mut run = RunRecord::load(&dir, "run-0001").unwrap();
    let StepState::Done {
        evidence: Some(evidence),
        ..
    } = &mut run.steps[0].state
    else {
        panic!("expected a signed step");
    };
    evidence.attempts += 1;
    std::fs::write(
        dir.join(&run.id).join("run.json"),
        serde_json::to_vec_pretty(&run).unwrap(),
    )
    .unwrap();

    let next = page.call("GET", path, None).await;
    assert_eq!(next.status, 200, "{}", next.body);
    let details = next.json();
    let checks = details["signatures"].as_array().unwrap();
    assert_eq!(checks.len(), 3);
    assert_eq!(checks[0]["step"], "work1");
    assert_eq!(checks[0]["ok"], false);
    assert_eq!(checks[0]["text"], "invalid signature");
    assert!(checks[1..].iter().all(|check| check["ok"] == true));
    page.agent.shutdown().await;
}

#[tokio::test]
async fn the_run_report_and_resume_preview_recheck_the_saved_work() {
    let home = tempfile::tempdir().unwrap();
    let (page, profile) = indexed_evidence_runs(home.path(), 5).await;
    let dir = profile.runs_dir();
    let runs = proofkin::runs::RunRecord::list(&dir).unwrap();
    let expected = runs.iter().find(|r| r.id == "run-0001").unwrap();
    assert_eq!(expected.resumed_by, ["run-0005", "run-0003"]);
    for run in &runs {
        if run.id != expected.id {
            std::fs::write(dir.join(&run.id).join("run.json"), "invalid").unwrap();
        }
    }
    // The index still has the original run. Both the report and the resume preview must
    // check the work they read now, even when the saved verified flag says it was good.
    use proofkin::plan::StepState;
    let mut changed = proofkin::runs::RunRecord::load(&dir, &expected.id).unwrap();
    let StepState::Done { output, .. } = &mut changed.steps[0].state else {
        panic!("expected a completed step");
    };
    *output = "Changed".into();
    changed.steps[1].state = StepState::Waiting;
    std::fs::write(
        dir.join(&expected.id).join("run.json"),
        serde_json::to_vec(&changed).unwrap(),
    )
    .unwrap();
    let reply = page.call("GET", "/api/runs/run-0001", None).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    let details = reply.json();
    assert_eq!(details["summary"]["resumed_by"], json!(expected.resumed_by));
    assert_eq!(details["summary"]["steps_done"], 2);
    assert_eq!(details["signatures"][0]["ok"], false);
    let preview = page
        .call("GET", "/api/runs/run-0001/resume-preview", None)
        .await;
    assert_eq!(preview.status, 200, "{}", preview.body);
    assert!(
        preview.json()["refused"]
            .as_str()
            .unwrap()
            .contains("step work1 of run run-0001 doesn't check out")
    );
    page.agent.shutdown().await;
}

#[tokio::test]
async fn a_run_card_offers_its_work_for_a_pull_request_and_says_why_it_cannot_now() {
    use proofkin::evidence::{Evidence, EvidenceKind, GitCommit};
    use proofkin::plan::StepState;
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (boss, alice) = (SecretKey::generate(), SecretKey::generate());
    // A run whose step committed work in alice's folder shop, as alice's agent signed it.
    let text = "impl @alice:shop Add CSV export to the report page";
    let plan = proofkin::plan::Plan::parse(text).unwrap();
    let mut evidence = Evidence::new(
        EvidenceKind::Task,
        "alice",
        alice.public(),
        boss.public(),
        1,
    );
    evidence.share = Some("shop".into());
    evidence.git = Some(GitCommit {
        branch: "p2p/boss/1-1".into(),
        base: "base".into(),
        commit: Some("c0ffee".repeat(7)),
        files: vec!["report.rs".into()],
        patch_sha256: None,
        merged: None,
        left_out: Vec::new(),
    });
    let states: std::collections::BTreeMap<String, StepState> = [(
        "impl".to_owned(),
        StepState::Done {
            peer: "alice".into(),
            output: "did it".into(),
            evidence: Some(evidence.sign("did it", &alice)),
            verified: true,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        },
    )]
    .into_iter()
    .collect();
    let started = proofkin::runs::unix_now() - 60;
    let mut run = proofkin::runs::RunRecord::new(
        "boss",
        &boss.public().to_string(),
        text,
        &plan,
        &states,
        started,
    );
    run.id = "run-1".into();
    run.peer_ids
        .insert("alice".into(), alice.public().to_string());
    run.save(&profile.runs_dir()).unwrap();

    let mut config = AgentConfig::new("boss", boss);
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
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

    let details = request(port, "GET", "/api/runs/run-1", &host, Some(token), None)
        .await
        .json();
    assert_eq!(
        details["pull_requests"],
        serde_json::json!([{
            "step": "impl",
            "peer": "alice",
            "folder": "shop",
            "branch": "p2p/boss/1-1",
            "commit": "c0ffeec0ffee",
            "title": "Add CSV export to the report page",
            "why": "alice isn't connected",
            "approval": false,
        }])
    );
    let post = |path: &'static str, body: &'static str| {
        let (host, token) = (host.clone(), token.to_owned());
        async move { request(port, "POST", path, &host, Some(&token), Some(body)).await }
    };
    for (body, why) in [
        (
            r#"{"step":"impl"}"#,
            "alice isn't connected: its agent holds the clone of 'shop' with the work",
        ),
        (
            r#"{"step":"nope"}"#,
            "step nope of run run-1 has no work to open a pull request with",
        ),
        (
            r#"{"step":"impl","reviewers":"me none"}"#,
            "reviewers=none asks no one",
        ),
    ] {
        let refused = post("/api/runs/run-1/pull-request", body).await;
        assert_eq!(refused.status, 400, "{body}: {}", refused.body);
        assert!(refused.body.contains(why), "{body}: {}", refused.body);
    }
    assert_eq!(
        post("/api/runs/missing/pull-request", r#"{"step":"impl"}"#)
            .await
            .status,
        404
    );

    agent.shutdown().await;
}

/// #2499: `GET /api/runs` searches the saved runs by words, verdict, plan and start time, and
/// pages back through every one of them past a `next` cursor with the `total` it keeps; a
/// value it can't read is refused in words, and asked for none it answers every run.
#[tokio::test]
async fn the_runs_api_searches_filters_and_pages_back_through_every_run() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "solo").unwrap();
    let base = 1_700_000_000u64;
    for i in 0..25u64 {
        let text = if i % 2 == 0 {
            format!("a @x Fix login {i}")
        } else {
            format!("a @x Docs {i}")
        };
        let plan = proofkin::plan::Plan::parse(&text).unwrap();
        let mut run = proofkin::runs::RunRecord::new(
            "solo",
            "id",
            &text,
            &plan,
            &Default::default(),
            base + i,
        );
        run.id = format!("run-{i:02}");
        run.plan = Some(i % 3);
        run.save(&profile.runs_dir()).unwrap();
    }
    let (agent, port, token) = solo_ui(home.path()).await;
    let host = format!("127.0.0.1:{port}");
    let get = |query: String| {
        let (host, token) = (host.clone(), token.clone());
        async move {
            let path = format!("/api/runs{query}");
            let answer = request(port, "GET", &path, &host, Some(&token), None).await;
            (answer.status, answer.json())
        }
    };
    let ids = |body: &Value| -> Vec<String> {
        body["runs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|run| run["id"].as_str().unwrap()[4..].to_owned())
            .collect()
    };
    let numbers = |range: std::ops::RangeInclusive<u64>| -> Vec<String> {
        range.rev().map(|i| format!("{i:02}")).collect()
    };

    // As before: every run, newest first.
    let (status, all) = get(String::new()).await;
    assert_eq!(status, 200, "{all}");
    assert_eq!(ids(&all), numbers(0..=24));
    assert_eq!(
        (all["total"].clone(), all["next"].clone()),
        (json!(25), Value::Null)
    );
    for kept in ["resuming", "run_links", "auto_resumes"] {
        assert!(all.get(kept).is_some(), "{kept}: {all}");
    }

    // Pages of 10 back to the oldest, the total on each.
    let (_, first) = get("?limit=10".into()).await;
    assert_eq!(ids(&first), numbers(15..=24));
    assert_eq!(
        (first["total"].clone(), first["next"].clone()),
        (json!(25), json!("run-15"))
    );
    let (_, second) = get("?limit=10&before=run-15".into()).await;
    assert_eq!(ids(&second), numbers(5..=14));
    assert_eq!(second["next"], "run-05");
    let (_, last) = get("?limit=10&before=run-05".into()).await;
    assert_eq!(ids(&last), numbers(0..=4));
    assert_eq!(
        (last["total"].clone(), last["next"].clone()),
        (json!(25), Value::Null)
    );
    // A search alone pages by 20.
    let (_, verdict) = get("?verdict=none".into()).await;
    assert_eq!(ids(&verdict), numbers(5..=24));
    assert_eq!(
        (verdict["total"].clone(), verdict["next"].clone()),
        (json!(25), json!("run-05"))
    );

    // Each filter.
    let (_, login) = get("?q=LOGIN&limit=200".into()).await;
    assert_eq!(login["total"], 13);
    assert!(
        ids(&login)
            .iter()
            .all(|i| i.parse::<u64>().unwrap() % 2 == 0),
        "{login}"
    );
    let (_, passed) = get("?verdict=pass,pr".into()).await;
    assert_eq!(
        (passed["total"].clone(), ids(&passed)),
        (json!(0), Vec::<String>::new())
    );
    let (_, plan) = get("?plan=2".into()).await;
    assert_eq!(ids(&plan), ["23", "20", "17", "14", "11", "08", "05", "02"]);
    let since = (base + 20) * 1000;
    let until = (base + 23) * 1000;
    let (_, time) = get(format!("?since={since}&until={until}")).await;
    assert_eq!(ids(&time), ["22", "21", "20"]);
    let (_, together) = get(format!("?q=docs&plan=0&since={since}")).await;
    assert_eq!(ids(&together), ["21"]);

    for (query, error) in [
        (
            "?verdict=passed",
            "verdict is one of pass, fail, none, pr, not \"passed\"",
        ),
        ("?plan=twelve", "plan is a plan's ID"),
        ("?limit=0", "limit is a whole number from 1 to 200"),
        ("?since=someday", "since: "),
    ] {
        let (status, body) = get(query.into()).await;
        assert_eq!(status, 400, "{query}: {body}");
        let said = body["error"].as_str().unwrap();
        assert!(said.starts_with(error), "{query}: {said}");
    }
    agent.shutdown().await;
}

/// #2499: `GET /api/audit` searches the log by words, kind, who, where from and time, and pages
/// back through every entry from the log's end past a `next` cursor, 50 at a time by default;
/// a value it can't read is refused in words.
#[tokio::test]
async fn the_audit_api_searches_filters_and_pages_back_through_every_entry() {
    use proofkin::audit::{AuditLog, MergeHoldEvent, MergeHoldFrom, MergeHoldRecord};
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "solo").unwrap();
    let log = AuditLog::new(profile.audit_path());
    for i in 0..120u64 {
        log.record_merge_hold(&MergeHoldRecord {
            ts_ms: 1_000 + i,
            merge_hold: MergeHoldEvent::Hold,
            by: "you".into(),
            from: Some(if i % 2 == 0 {
                MergeHoldFrom::WebUi
            } else {
                MergeHoldFrom::CommandLine
            }),
            run: Some("run-1".into()),
            step: Some(format!("ship-{i}")),
            pull: None,
            carried: None,
        });
    }
    let (agent, port, token) = solo_ui(home.path()).await;
    let host = format!("127.0.0.1:{port}");
    let get = |query: String| {
        let (host, token) = (host.clone(), token.clone());
        async move {
            let path = format!("/api/audit{query}");
            let answer = request(port, "GET", &path, &host, Some(&token), None).await;
            (answer.status, answer.json())
        }
    };
    let times = |body: &Value| -> Vec<u64> {
        body["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["ts_ms"].as_u64().unwrap())
            .collect()
    };

    // 50 by default, newest first, then older pages to the first entry.
    let (status, first) = get(String::new()).await;
    assert_eq!(status, 200, "{first}");
    assert_eq!(first["enabled"], true);
    assert_eq!(times(&first), (1_070..1_120).rev().collect::<Vec<_>>());
    let (mut seen, mut next) = (times(&first), first["next"].clone());
    let mut pages = 1;
    while let Some(before) = next.as_u64() {
        let (status, page) = get(format!("?before={before}")).await;
        assert_eq!(status, 200, "{page}");
        seen.extend(times(&page));
        next = page["next"].clone();
        pages += 1;
    }
    assert_eq!(pages, 3);
    assert_eq!(seen, (1_000..1_120).rev().collect::<Vec<_>>());
    let (_, small) = get("?limit=3".into()).await;
    assert_eq!(times(&small), [1_119, 1_118, 1_117]);
    assert!(small["next"].is_u64());

    // Each filter.
    let (_, words) = get("?q=SHIP-7".into()).await;
    assert_eq!(
        times(&words),
        [
            1_079, 1_078, 1_077, 1_076, 1_075, 1_074, 1_073, 1_072, 1_071, 1_070, 1_007
        ]
    );
    let (_, cli) = get("?kind=merge_hold&by=you&from=cli&limit=1000".into()).await;
    assert_eq!(
        times(&cli),
        (1_000..1_120)
            .rev()
            .filter(|t| t % 2 == 1)
            .collect::<Vec<_>>()
    );
    assert!(cli["next"].is_null());
    let (_, tasks) = get("?kind=task".into()).await;
    assert_eq!(times(&tasks), Vec::<u64>::new());
    let (_, peers) = get("?by=peer,lead".into()).await;
    assert_eq!(times(&peers), Vec::<u64>::new());
    let (_, time) = get("?since=1100&until=1103".into()).await;
    assert_eq!(times(&time), [1_102, 1_101, 1_100]);

    for (query, error) in [
        ("?kind=holds", "kind is one of task, merge,"),
        ("?by=someone", "by is one of you, lead, boss, peer"),
        ("?from=mail", "from is one of web_ui, cli, lead, schedule"),
        ("?before=yesterday", "before is the next cursor"),
        ("?limit=none", "limit is a whole number from 1 to 1000"),
        ("?until=later", "until: "),
    ] {
        let (status, body) = get(query.into()).await;
        assert_eq!(status, 400, "{query}: {body}");
        let said = body["error"].as_str().unwrap();
        assert!(said.starts_with(error), "{query}: {said}");
    }
    agent.shutdown().await;
}

#[test]
fn an_evidence_run_shows_loading_at_once_and_shares_a_pending_read() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("run-loading.test.cjs"))
        .output()
        .expect("node must be installed to run the evidence run dialog tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The Tasks pane's Evidence runs and Audit log search on the server (ui/pane-pages.js, #2499):
/// their toolbar's chips and the find bar's words and qualifiers become GET /api/runs' and GET
/// /api/audit's parameters (what a section can't have asks nothing and says why); each holds the
/// newest page, its count says how many of how many match, and Load older pages back (busy and
/// saying "Loading…" while it loads, its error inline, its status said, the focus kept or moved
/// to the first card it loaded); a live update keeps what was loaded, a stale answer is dropped,
/// and the find hides none of their cards (tests/pane_pages.test.cjs, run in node).
#[test]
fn the_runs_and_audit_sections_search_on_the_server_and_load_older_pages() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/pane_pages.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the pane pages tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The web UI's audit log folds a delegated sign-off's note (it can run to pages) and keeps
/// it open across reloads, and shows an automatic merge as one, not as a peer's task, also
/// for entries from before merges were flagged; a chat conversation's line says what became
/// of it in the agent's words, not as a peer's task, and a change made from an answer's card
/// in Chat says what was made, not as a conversation's line; a hold a resumed run carried over
/// names the plan's run it came from, and a step hold says so (#2454); what a digital
/// worker's owner changed about it says what changed (#4325); and a plan's pause says where it
/// came from (#4359)
/// (tests/audit_panel.test.cjs, run in node).
#[test]
fn the_audit_log_folds_sign_off_notes_and_shows_automatic_merges() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/audit_panel.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the audit log tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}
