// The tests of Work IQ: signing in, its card, doctor, budgets and agents, and the Microsoft 365
// sources of a step's answer.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

/// The page words Microsoft 365 content plainly: a label Work IQ gave no information for
/// reads "no label information", never the internal `unknown` (in a run's counts and sources
/// and an import's result); a `@workiq` step's task reads as Microsoft 365 Copilot's (or its
/// agent's) through Work IQ, not a provider's; a topic imported from Microsoft 365 shows its
/// labels and who it may go to in the Knowledge list; and a route's error shows as a
/// sentence. The cases (tests/m365.test.cjs) run in node, which loads ui/m365.js as the page
/// does.
#[test]
fn the_page_words_microsoft_365_labels_and_work_iq_steps_plainly() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/m365.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Microsoft 365 wording tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A saved run answers, for each of its steps that had Microsoft 365 work context, where it
/// came from: the sources, their labels, and how many results were kept and withheld, which
/// the run dialog shows. Never the context itself: the run keeps it in its folder, and
/// nothing of it reaches the page.
#[tokio::test]
async fn a_run_answers_its_steps_microsoft_365_sources_but_never_what_they_said() {
    use proofkin::plan::WorkRecord;
    use proofkin::workiq::content::Source;
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "owner").unwrap();
    let text = "find @alice workiq=all Summarize the launch\n\
                notes after find @alice Write the launch notes";
    let plan = proofkin::plan::Plan::parse(text).unwrap();
    let mut run = proofkin::runs::RunRecord::new(
        "owner",
        &SecretKey::generate().public().to_string(),
        text,
        &plan,
        &std::collections::BTreeMap::new(),
        proofkin::runs::unix_now() - 60,
    );
    run.id = "run-1".into();
    // What step find's search found: two results kept, whose text went into its prompt, and
    // one withheld.
    let context = "### From Microsoft 365\nThe budget is four million; the launch moves to May.";
    let link = "https://contoso.sharepoint.com/sites/launch/Plan.docx";
    run.workiq.insert(
        "find".into(),
        WorkRecord {
            sources: vec![
                Source {
                    title: "Launch plan.docx".into(),
                    kind: "file".into(),
                    label: "General".into(),
                    link: Some(link.into()),
                },
                Source {
                    title: "Re: launch date".into(),
                    kind: "email".into(),
                    label: "General".into(),
                    link: None,
                },
            ],
            labels: vec!["General".into()],
            kept: 2,
            withheld: 1,
            request_ids: "req-1".into(),
            grounding_fallback: true,
            sha256: proofkin::evidence::sha256_hex(context.as_bytes()),
            text: context.into(),
            ..WorkRecord::default()
        },
    );
    run.save(&profile.runs_dir()).unwrap();
    let kept = profile.runs_dir().join("run-1").join("find.workiq.md");
    assert_eq!(std::fs::read_to_string(kept).unwrap(), context);

    let (agent, port, token) = ui_of(home.path(), "owner").await;
    let path = "/api/runs/run-1";
    let anonymous = call_ui(port, None, "GET", path, Value::Null).await;
    assert_eq!(anonymous.status, 401, "{}", anonymous.body);
    let answer = call_ui(port, Some(&token), "GET", path, Value::Null).await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(
        answer.json()["workiq"],
        serde_json::json!([{
            "step": "find",
            "sources": [
                { "title": "Launch plan.docx", "kind": "file", "label": "General", "link": link },
                { "title": "Re: launch date", "kind": "email", "label": "General", "link": null },
            ],
            "labels": ["General"],
            "kept": 2,
            "withheld": 1,
            "fallback_note": concat!(
                "Work IQ's copilot search failed with its generic error, ",
                "so it searched again with grounding, without connectors.",
            ),
        }]),
        "only the step that had some, with its fallback but without its text"
    );
    for words in ["four million", "moves to May", "From Microsoft 365"] {
        assert!(!answer.body.contains(words), "{words}: {}", answer.body);
    }

    // The run dialog shows them between the run's work and its report.
    let page = call_ui(port, None, "GET", "/", Value::Null).await.body;
    let at = |needle: &str| page.find(needle).expect(needle);
    let place = at(r#"<div id="run-workiq""#);
    assert!(at(r#"<dialog id="run-dialog""#) < at(r#"id="run-pulls""#));
    assert!(at(r#"id="run-pulls""#) < place);
    assert!(place < at(r#"id="run-report""#));
    let app = call_ui(port, None, "GET", "/app.js", Value::Null)
        .await
        .body;
    assert!(
        app.contains("renderRunWorkiq(run.workiq ?? [])"),
        "the run dialog doesn't show them"
    );
    assert!(
        app.contains("w.fallback_note"),
        "the sources line omits the fallback"
    );
    agent.shutdown().await;
}

/// The owner signs in to Work IQ while the agent runs (`proofkin auth login workiq` in
/// another process): the web UI's plan check, plans and imports use the sign-in at once.
#[tokio::test]
async fn a_workiq_sign_in_made_while_the_agent_runs_counts_at_once() {
    let home = tempfile::tempdir().unwrap();
    let (_, agent, port, token) = ui_with_work_results(home.path(), Vec::new()).await;
    let check = || async {
        let host = format!("127.0.0.1:{port}");
        let body = serde_json::json!({ "text": "decisions @workiq What did we decide?" });
        request(
            port,
            "POST",
            "/api/plans/check",
            &host,
            Some(&token),
            Some(&body.to_string()),
        )
        .await
        .json()
    };
    let before = check().await;
    assert_eq!(before["ok"], false, "{before}");
    assert!(
        before["problems"][0]["message"]
            .as_str()
            .unwrap()
            .contains("needs this profile's Work IQ sign-in"),
        "{before}"
    );

    let mut signed_in = Profile::open_in(home.path(), "owner").unwrap();
    signed_in.config.workiq = Some(proofkin::profile::WorkIqAccount {
        connection: proofkin::profile::WorkIqConnection::Cli {
            account: Some("ada@contoso.example".into()),
            program: None,
        },
        upn: "ada@contoso.example".into(),
        display_name: "ada@contoso.example".into(),
        tenant_id: "unknown".into(),
        added: 0,
    });
    signed_in.save().unwrap();
    let after = check().await;
    assert_eq!(after["ok"], true, "{after}");
    agent.shutdown().await;
}

/// The page's Work IQ account, only with the access token: signed in through a Work IQ CLI
/// at a path of its own, checked by the doctor, given budgets, and signed out again.
#[tokio::test]
async fn the_workiq_api_signs_in_through_the_cli_runs_the_doctor_sets_budgets_and_signs_out() {
    let name = "proofkin-ui-test-workiq";
    let home = tempfile::tempdir().unwrap();
    let (bin, cli_state) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let cli = fake_workiq_cli_at(bin.path(), cli_state.path(), "ok");
    let (agent, port, token) = ui_of(home.path(), name).await;
    let call = |method: &'static str, path: &'static str, body: Value| {
        let token = token.clone();
        async move { call_ui(port, Some(&token), method, path, body).await }
    };
    let sign_in = serde_json::json!({
        "account": "ada@contoso.example",
        "cli_path": cli.display().to_string(),
    });
    let budget = serde_json::json!({ "per_day": 50, "per_run": 5 });

    for (method, path, body) in [
        ("GET", "/api/workiq", Value::Null),
        ("POST", "/api/workiq/sign-in", sign_in.clone()),
        ("POST", "/api/workiq/doctor", Value::Null),
        ("PUT", "/api/workiq/budget", budget.clone()),
        ("DELETE", "/api/workiq", Value::Null),
    ] {
        let anonymous = call_ui(port, None, method, path, body).await;
        assert_eq!(anonymous.status, 401, "{method} {path}: {}", anonymous.body);
    }

    let before = call("GET", "/api/workiq", Value::Null).await.json();
    assert_eq!(before["signed_in"], false, "{before}");
    for field in ["line", "connection", "user", "cli", "not_used"] {
        assert!(before[field].is_null(), "{field}: {before}");
    }
    assert_eq!(before["holder"], name);
    assert_eq!(before["own"], true);
    assert_eq!(before["changes"], false, "{before}");
    assert_eq!(
        before["hint"],
        format!("proofkin auth login workiq --profile {name}")
    );

    let signed_in = call("POST", "/api/workiq/sign-in", sign_in).await;
    assert_eq!(signed_in.status, 200, "{}", signed_in.body);
    let line = "ada@contoso.example through the Work IQ CLI";
    assert_eq!(
        signed_in.json(),
        serde_json::json!({ "who": "ada@contoso.example", "line": line })
    );

    let after = call("GET", "/api/workiq", Value::Null).await.json();
    assert_eq!(after["signed_in"], true, "{after}");
    assert_eq!(after["line"], line);
    assert_eq!(after["connection"], "cli");
    assert_eq!(after["user"], "ada@contoso.example");
    let path = cli.display().to_string();
    assert_eq!(
        after["cli"],
        serde_json::json!({ "account": "ada@contoso.example", "path": path })
    );
    let usage = &after["usage"];
    assert_eq!(usage["today"], 0, "{after}");
    assert_eq!(usage["per_day"], 200, "{after}");
    assert_eq!(usage["per_run"], 25, "{after}");
    assert_eq!(usage["runs"], serde_json::json!({}), "{after}");
    let day = usage["day"].as_str().unwrap();
    assert!(
        chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").is_ok(),
        "{after}"
    );

    let doctor = call("POST", "/api/workiq/doctor", Value::Null).await;
    assert_eq!(doctor.status, 200, "{}", doctor.body);
    let report = doctor.json();
    assert_eq!(report["profile"], name);
    assert_eq!(report["ok"], true, "{report}");
    let checks = report["checks"].as_array().unwrap();
    let column = |key: &str| -> Vec<Value> { checks.iter().map(|c| c[key].clone()).collect() };
    assert_eq!(
        column("name"),
        ["discovery", "sign-in", "token", "tools", "retrieve"],
        "{report}"
    );
    assert_eq!(
        column("result"),
        ["skipped", "ok", "skipped", "ok", "ok"],
        "{report}"
    );
    assert_eq!(report["checks"][1]["detail"], line);

    let neither = call("PUT", "/api/workiq/budget", serde_json::json!({})).await;
    assert_eq!(neither.status, 400, "{}", neither.body);
    assert!(neither.body.contains("--per-day"), "{}", neither.body);
    let zero = serde_json::json!({ "per_day": 0, "per_run": 5 });
    let zero = call("PUT", "/api/workiq/budget", zero).await;
    assert_eq!(zero.status, 400, "{}", zero.body);
    assert!(zero.body.contains("at least one call"), "{}", zero.body);
    let set = call("PUT", "/api/workiq/budget", budget).await;
    assert_eq!(set.status, 200, "{}", set.body);
    assert_eq!(
        set.json(),
        serde_json::json!({ "per_day": 50, "per_run": 5 })
    );
    let budgeted = call("GET", "/api/workiq", Value::Null).await.json();
    let usage = &budgeted["usage"];
    assert_eq!(usage["per_day"], 50, "{budgeted}");
    assert_eq!(usage["per_run"], 5, "{budgeted}");
    // The doctor's retrieve counts against the budget (unless the day changed since).
    if usage["day"] == after["usage"]["day"] {
        assert_eq!(usage["today"], 1, "{budgeted}");
    }

    let state = call("GET", "/api/state", Value::Null).await.json();
    let feed = state["feed"].to_string();
    assert!(
        feed.contains("Work IQ signed in through the Work IQ CLI as ada@contoso.example"),
        "{feed}"
    );

    let signed_out = call("DELETE", "/api/workiq", Value::Null).await;
    assert_eq!(signed_out.status, 200, "{}", signed_out.body);
    let gone = call("GET", "/api/workiq", Value::Null).await.json();
    assert_eq!(gone["signed_in"], false, "{gone}");
    assert!(gone["line"].is_null() && gone["cli"].is_null(), "{gone}");
    // The budgets outlive the account.
    assert_eq!(gone["usage"]["per_day"], 50, "{gone}");
    let again = call("DELETE", "/api/workiq", Value::Null).await;
    assert_eq!(again.status, 400, "{}", again.body);
    assert!(again.body.contains("not signed in"), "{}", again.body);
    let state = call("GET", "/api/state", Value::Null).await.json();
    let feed = state["feed"].to_string();
    assert!(feed.contains("Work IQ signed out"), "{feed}");
    agent.shutdown().await;
}

/// The declarative agents a `@workiq` step can ask, for the plan builder's Agent list (which
/// asks this route): those Work IQ lists for the profile's account, only with the access
/// token, and a 400 that says why, on one line, when the profile isn't signed in or Work IQ
/// can't list them.
#[tokio::test]
async fn the_workiq_agents_route_lists_the_agents_work_iq_offers_and_says_why_it_cannot() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, token) = ui_of(home.path(), "owner").await;
    let path = "/api/workiq/agents";
    let anonymous = call_ui(port, None, "GET", path, Value::Null).await;
    assert_eq!(anonymous.status, 401, "{}", anonymous.body);

    let not_signed_in = call_ui(port, Some(&token), "GET", path, Value::Null).await;
    assert_eq!(not_signed_in.status, 400, "{}", not_signed_in.body);
    let hint = "proofkin auth login workiq --profile owner";
    assert_eq!(
        not_signed_in.json()["error"],
        format!("Work IQ is not signed in for profile 'owner'; run: {hint}")
    );

    // Signed in through a Work IQ CLI at a path of its own: the account a sign-in saves.
    let sign_in = |cli: std::path::PathBuf| {
        let mut profile = Profile::open_in(home.path(), "owner").unwrap();
        profile.config.workiq = Some(proofkin::profile::WorkIqAccount {
            connection: proofkin::profile::WorkIqConnection::Cli {
                account: Some("ada@contoso.example".into()),
                program: Some(cli),
            },
            upn: "ada@contoso.example".into(),
            display_name: "ada@contoso.example".into(),
            tenant_id: "unknown".into(),
            added: 0,
        });
        profile.save().unwrap();
    };
    let (ok_bin, ok_state) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    sign_in(fake_workiq_cli_at(ok_bin.path(), ok_state.path(), "ok"));
    let unoffered = call_ui(port, Some(&token), "GET", path, Value::Null).await;
    assert_eq!(unoffered.status, 400, "{}", unoffered.body);
    let why = unoffered.json()["error"].as_str().unwrap().to_owned();
    assert!(
        why.contains("Work IQ does not offer the list_agents tool") && !why.contains('\n'),
        "{why}"
    );

    let (full_bin, full_state) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    sign_in(fake_workiq_cli_at(
        full_bin.path(),
        full_state.path(),
        "full",
    ));
    let listed = call_ui(port, Some(&token), "GET", path, Value::Null).await;
    assert_eq!(listed.status, 200, "{}", listed.body);
    assert_eq!(
        listed.json(),
        serde_json::json!({ "agents": [{ "name": "Sales", "id": "sales:1" }] })
    );
    let builder = call_ui(port, None, "GET", "/plan-builder.js", Value::Null).await;
    assert!(
        builder.body.contains(&format!("api(\"{path}\")")),
        "the plan builder doesn't ask {path}"
    );
    agent.shutdown().await;
}

/// A `@workiq` step run from the web UI reads as answered by Microsoft 365 Copilot (or the
/// Work IQ agent it asks), not by its plan's provider: its task says it is one and names who
/// answered it as it is (`workiq:<agent id>`, an id with colons of its own). Its run's report
/// heads it "(Work IQ)" and says why it has no evidence, and the run's counts keep the
/// answer's `unknown` label, which the page words as "no label information".
#[tokio::test]
async fn a_workiq_steps_task_and_report_say_work_iq_answered_it() {
    let home = tempfile::tempdir().unwrap();
    let (bin, cli_state) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let cli = fake_workiq_cli_at(bin.path(), cli_state.path(), "full");
    let mut profile = Profile::open_in(home.path(), "owner").unwrap();
    profile.config.workiq = Some(proofkin::profile::WorkIqAccount {
        connection: proofkin::profile::WorkIqConnection::Cli {
            account: Some("ada@contoso.example".into()),
            program: Some(cli),
        },
        upn: "ada@contoso.example".into(),
        display_name: "ada@contoso.example".into(),
        tenant_id: "unknown".into(),
        added: 0,
    });
    profile.save().unwrap();
    let (agent, port, token) = ui_of(home.path(), "owner").await;
    let call = |method: &'static str, path: &str, body: Value| {
        let (token, path) = (token.clone(), path.to_owned());
        async move { call_ui(port, Some(&token), method, &path, body).await }
    };

    let body = serde_json::json!({ "text": "ask @workiq agent=sales:1 What changed?" });
    let started = call("POST", "/api/plans", body).await;
    assert_eq!(started.status, 200, "{}", started.body);
    let task = tokio::time::timeout(wait(), async {
        loop {
            let state = call("GET", "/api/state", Value::Null).await.json();
            let ended = state["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["step"] == "ask" && !t["finished_ms"].is_null())
                .cloned();
            if let Some(t) = ended {
                return t;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the step ended");
    assert_eq!(task["status"], "done", "{task}");
    assert_eq!(task["workiq"], true, "{task}");
    // Not workiq:sales:1:sales:1, as if its agent id were a folder.
    assert_eq!(task["target"], "workiq:sales:1", "{task}");
    assert_eq!(task["peer"], "workiq:sales:1");
    assert!(task["folder"].is_null());
    let detail = task_detail(port, &token, &task["id"]).await;
    let answer = detail["output"].as_str().unwrap();
    assert!(answer.contains("the launch moved to May"), "{answer}");

    let id = tokio::time::timeout(wait(), async {
        loop {
            let runs = call("GET", "/api/runs", Value::Null).await.json();
            if let Some(id) = runs["runs"][0]["id"].as_str() {
                return id.to_owned();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the run was saved");
    let path = format!("/api/runs/{id}");
    let run = call("GET", &path, Value::Null).await.json();
    let report = run["report"].as_str().unwrap();
    assert!(
        report.contains("\n### ask (Work IQ) on workiq:sales:1: done\n"),
        "{report}"
    );
    assert!(
        report.contains(
            "\n- No evidence: an answer from Microsoft 365 Copilot is context, never proof\n"
        ),
        "{report}"
    );
    assert!(
        !report.contains("copilot →") && !report.contains("older version"),
        "{report}"
    );
    // An answer without citations has no label information.
    assert_eq!(
        run["workiq"],
        serde_json::json!([{
            "step": "ask",
            "sources": [],
            "labels": ["unknown"],
            "kept": 1,
            "withheld": 0,
        }])
    );
    let app = call("GET", "/app.js", Value::Null).await.body;
    for wording in ["workiqWho(t.target)", "m365Label(s.label)"] {
        assert!(app.contains(wording), "the page doesn't use {wording}");
    }
    agent.shutdown().await;
}

/// A digital worker's page shows the Work IQ account it uses, its owner's, and where its
/// sign-off notices go, as its owner set them; it leaves signing in, signing out and budgets
/// to the owner; a worker its owner didn't let use the account says why.
#[tokio::test]
async fn a_digital_worker_shows_its_owners_workiq_account_and_leaves_changes_to_the_owner() {
    let home = tempfile::tempdir().unwrap();
    let mut owner = Profile::open_in(home.path(), "owner").unwrap();
    owner.config.workiq = Some(proofkin::profile::WorkIqAccount {
        connection: proofkin::profile::WorkIqConnection::Cli {
            account: Some("ada@contoso.example".into()),
            program: None,
        },
        upn: "ada@contoso.example".into(),
        display_name: "ada@contoso.example".into(),
        tenant_id: "unknown".into(),
        added: 0,
    });
    owner.config.workiq_notices = Some(proofkin::profile::WorkIqNotices::Mail);
    owner.save().unwrap();
    let mut worker = Profile::open_in(home.path(), "helper").unwrap();
    worker.config.owner = Some("owner".into());
    worker.config.workiq_from_owner = true;
    worker.save().unwrap();
    let (agent, port, token) = ui_of(home.path(), "helper").await;
    let call = |method: &'static str, path: &'static str, body: Value| {
        let token = token.clone();
        async move { call_ui(port, Some(&token), method, path, body).await }
    };

    let shown = call("GET", "/api/workiq", Value::Null).await.json();
    assert_eq!(shown["signed_in"], true, "{shown}");
    assert_eq!(shown["line"], "ada@contoso.example through the Work IQ CLI");
    assert_eq!(shown["holder"], "owner");
    assert_eq!(shown["own"], false);
    assert!(shown["not_used"].is_null(), "{shown}");
    assert_eq!(shown["hint"], "proofkin auth login workiq --profile owner");
    assert_eq!(shown["notices_line"], "by mail to ada@contoso.example");
    assert_eq!(
        shown["notices"],
        serde_json::json!({ "to": "mail", "address": "ada@contoso.example" })
    );

    let sign_in = serde_json::json!({ "account": "bob@contoso.example" });
    let budget = serde_json::json!({ "per_day": 5 });
    for (method, path, body, instead) in [
        ("POST", "/api/workiq/sign-in", sign_in, "sign in there"),
        ("DELETE", "/api/workiq", Value::Null, "sign out there"),
        ("PUT", "/api/workiq/budget", budget, "set its budget there"),
    ] {
        let refused = call(method, path, body).await;
        assert_eq!(refused.status, 400, "{method} {path}: {}", refused.body);
        assert_eq!(
            refused.json()["error"],
            format!("helper uses owner's Work IQ account; {instead}")
        );
    }
    // Nothing changed: the owner is still signed in, and the worker has no budgets of its own.
    let owner = Profile::open_in(home.path(), "owner").unwrap();
    assert!(owner.config.workiq.is_some());
    let mut helper = Profile::open_in(home.path(), "helper").unwrap();
    assert!(helper.config.workiq_budget.is_none());

    helper.config.workiq_from_owner = false;
    helper.save().unwrap();
    let not_used = call("GET", "/api/workiq", Value::Null).await.json();
    assert_eq!(not_used["signed_in"], false, "{not_used}");
    let why = not_used["not_used"].as_str().unwrap_or_default();
    assert!(
        why.contains("may not use 'owner''s Work IQ account"),
        "{not_used}"
    );
    assert!(not_used["notices"].is_null(), "{not_used}");
    agent.shutdown().await;
}

/// The page has the Work IQ card after the GitHub card (in Settings, after GitHub and the
/// tracker), every element app.js looks up for it, and the card's three dialogs (sign in,
/// budget, check a channel), which close with Escape and Cancel like the others; the card loads
/// from and acts through the Work IQ API.
#[tokio::test]
async fn the_page_has_the_workiq_card_after_the_github_card_and_guards_its_dialogs() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, _token) = solo_ui(home.path()).await;
    let host = format!("127.0.0.1:{port}");
    let page = request(port, "GET", "/", &host, None, None).await.body;
    let at = |needle: &str| page.find(needle).expect(needle);
    let card = at(r#"<section class="card" aria-labelledby="workiq-h""#);
    assert!(at(r#"aria-labelledby="github-h""#) < card);
    assert!(at(r#"aria-labelledby="tracker-h""#) < card);
    let section = &page[card..card + page[card..].find("</section>").unwrap()];
    assert!(section.contains(">Work IQ</h3>"), "{section}");
    assert!(section.contains(r#"id="workiq""#), "{section}");
    let app = request(port, "GET", "/app.js", &host, None, None)
        .await
        .body;
    let guarded = regex::Regex::new(r"for \(const id of \[([^\]]+)\]\) guardDialog")
        .unwrap()
        .captures(&app)
        .expect("app.js guards its dialogs")[1]
        .to_owned();
    for (dialog, cancel) in [
        ("workiq-dialog", "workiq-cancel"),
        ("workiq-budget-dialog", "workiq-budget-cancel"),
        ("workiq-channel-dialog", "workiq-channel-cancel"),
    ] {
        assert!(page.contains(&format!(r#"<dialog id="{dialog}""#)));
        assert!(
            guarded.contains(&format!("\"#{dialog}\"")),
            "{dialog} isn't guarded"
        );
        let closes =
            format!(r##"$("#{cancel}").addEventListener("click", () => $("#{dialog}").close());"##);
        assert!(app.contains(&closes), "Cancel doesn't close {dialog}");
    }
    // An element app.js looks up that isn't on the page stops it starting.
    let ids = regex::Regex::new(r##""#(workiq[\w-]*)""##)
        .unwrap()
        .captures_iter(&app)
        .map(|c| c[1].to_owned())
        .collect::<std::collections::BTreeSet<_>>();
    assert!(ids.len() >= 15, "{ids:?}");
    for id in &ids {
        assert!(
            page.contains(&format!(r#"id="{id}""#)),
            "#{id} isn't on the page"
        );
    }
    for path in [
        "/api/workiq",
        "/api/workiq/sign-in",
        "/api/workiq/doctor",
        "/api/workiq/budget",
        "/api/workiq/channel-check",
        "/api/workiq/channel-check/post",
    ] {
        assert!(app.contains(&format!("\"{path}\"")), "{path}");
    }
    agent.shutdown().await;
}
