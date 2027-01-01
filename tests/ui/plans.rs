// The tests of plans: running them and what their runs keep, their settings, the merges of their
// pull request steps, cancelling them, and the team plans of folders.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

#[tokio::test]
async fn combined_plan_settings_match_each_read_and_revalidate_after_a_flag_changes() {
    let home = tempfile::tempdir().unwrap();
    let (page, server) = signoff_page(signoff_profile(home.path()), None).await;
    let path = "/api/plans/settings";
    let token = Some(page.token.as_str());
    let (head, body) = get_with(page.port, path, token, &[]).await;
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    let mut tag = etag_in(&head);
    let mut settings: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(settings.as_object().unwrap().len(), 16);
    assert_eq!(settings["install-ci-rust"]["enabled"], false);
    assert_eq!(settings["bring-tools"]["enabled"], true);
    for key in [
        "auto-limits",
        "delegate-knowledge",
        "fix-main-first",
        "keep-awake",
        "work-off",
        "install-ci-rust",
        "bring-tools",
        "upgrade-peers",
        "install-releases",
        "cancel-ci-on-conflict",
        "checks",
        "merge-queue",
        "merge",
        "delegate",
        "auto-resume",
        "limits",
    ] {
        let (method, single) = if key == "limits" {
            ("POST", "/api/limits".to_owned())
        } else {
            ("PUT", format!("/api/plans/{key}"))
        };
        let before = page.call("GET", &single, None).await;
        assert_eq!(before.status, 200, "{single}: {}", before.body);
        assert_eq!(settings[key], before.json(), "{key}");
        let change = match key {
            "keep-awake" => json!({ "mode": "off" }),
            "checks" => json!({ "folder": "app", "mode": "ci" }),
            "merge-queue" => json!({ "mode": "off", "batch": 2 }),
            "merge" => json!({ "mode": "auto" }),
            "limits" => json!({ "limits": { "tasks": 3 } }),
            _ => json!({ "enabled": !settings[key]["enabled"].as_bool().unwrap() }),
        };
        let set = page.call(method, &single, Some(change)).await;
        assert_eq!(set.status, 200, "{key}: {}", set.body);
        let answer = page.call("GET", &single, None).await;
        assert_eq!(answer.status, 200, "{single}: {}", answer.body);
        assert_ne!(settings[key], answer.json(), "{key}");
        settings[key] = answer.json();
        let (head, body) = get_with(page.port, path, token, &[("If-None-Match", &tag)]).await;
        assert!(head.starts_with("HTTP/1.1 200 "), "{key}: {head}");
        assert_ne!(etag_in(&head), tag, "{key}");
        tag = etag_in(&head);
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            settings,
            "{key}"
        );
    }

    let (head, body) = get_with(page.port, path, token, &[("If-None-Match", &tag)]).await;
    assert!(head.starts_with("HTTP/1.1 304 "), "{head}");
    assert_eq!(etag_in(&head), tag);
    assert!(body.is_empty());
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

#[tokio::test]
async fn the_plans_card_merge_setting_defaults_to_owner_and_persists_both_modes() {
    use proofkin::profile::PlanMerge;

    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    let (page, server) = signoff_page(profile.clone(), None).await;
    let path = "/api/plans/merge";
    assert_eq!(page.call("GET", path, None).await.json()["mode"], "owner");
    for (mode, expected) in [("auto", PlanMerge::Auto), ("owner", PlanMerge::Owner)] {
        let response = page.call("PUT", path, Some(json!({ "mode": mode }))).await;
        assert_eq!(response.status, 200, "{}", response.body);
        assert_eq!(response.json()["mode"], mode);
        assert_eq!(profile.reload().unwrap().config.plan_merge, expected);
        assert_eq!(page.call("GET", path, None).await.json()["mode"], mode);
    }
    let invalid = page
        .call("PUT", path, Some(json!({ "mode": "always" })))
        .await;
    assert_eq!(invalid.status, 400, "{}", invalid.body);
    assert!(invalid.json()["error"].is_string());
    assert_eq!(
        profile.reload().unwrap().config.plan_merge,
        PlanMerge::Owner
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

/// Issue #1093: the Settings page's merge queue switch: strict by default, each mode saved to the
/// profile, a bad one refused in the server's words.
#[tokio::test]
async fn the_plans_card_merge_queue_setting_defaults_to_strict_and_persists_both_modes() {
    use proofkin::profile::PlanMergeQueue;

    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    let (page, server) = signoff_page(profile.clone(), None).await;
    let path = "/api/plans/merge-queue";
    assert_eq!(page.call("GET", path, None).await.json()["mode"], "strict");
    for (mode, expected) in [
        ("off", PlanMergeQueue::Off),
        ("strict", PlanMergeQueue::Strict),
    ] {
        let response = page.call("PUT", path, Some(json!({ "mode": mode }))).await;
        assert_eq!(response.status, 200, "{}", response.body);
        assert_eq!(response.json()["mode"], mode);
        assert_eq!(profile.reload().unwrap().config.plan_merge_queue, expected);
        assert_eq!(page.call("GET", path, None).await.json()["mode"], mode);
    }
    let invalid = page
        .call("PUT", path, Some(json!({ "mode": "sometimes" })))
        .await;
    assert_eq!(invalid.status, 400, "{}", invalid.body);
    assert!(invalid.json()["error"].is_string());
    assert_eq!(
        profile.reload().unwrap().config.plan_merge_queue,
        PlanMergeQueue::Strict
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

/// Issue #1174: the strict merge queue tests up to 4 ready pull requests together by default;
/// the API sets the batch size (1 keeps one at a time), keeps it when only the mode changes,
/// and refuses 0 in the server's words.
#[tokio::test]
async fn the_merge_queue_batch_size_defaults_to_4_and_persists_through_the_api() {
    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    let (page, server) = signoff_page(profile.clone(), None).await;
    let path = "/api/plans/merge-queue";
    let saved = || profile.reload().unwrap().config.merge_batch();
    assert_eq!(page.call("GET", path, None).await.json()["batch"], 4);
    assert_eq!(saved(), 4);
    let two = json!({ "mode": "strict", "batch": 2 });
    let response = page.call("PUT", path, Some(two)).await;
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.json()["batch"], 2);
    assert_eq!(saved(), 2);
    // Changing only the mode keeps the size.
    let off = page.call("PUT", path, Some(json!({ "mode": "off" }))).await;
    assert_eq!(off.status, 200, "{}", off.body);
    assert_eq!(off.json()["batch"], 2);
    assert_eq!(page.call("GET", path, None).await.json()["batch"], 2);
    let one = json!({ "mode": "strict", "batch": 1 });
    let response = page.call("PUT", path, Some(one)).await;
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.json(), json!({ "mode": "strict", "batch": 1 }));
    assert_eq!(saved(), 1);
    let none = json!({ "mode": "strict", "batch": 0 });
    let invalid = page.call("PUT", path, Some(none)).await;
    assert_eq!(invalid.status, 400, "{}", invalid.body);
    let error = invalid.json()["error"].as_str().unwrap().to_owned();
    assert!(error.contains("at least 1"), "{error}");
    assert_eq!(saved(), 1);
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

/// Issue #1145: the Settings page's switch for cancelling a conflicting pull request's CI: on
/// by default, each value saved to the profile, a bad body refused in the server's words.
#[tokio::test]
async fn the_cancel_ci_on_conflict_setting_defaults_to_on_and_persists_both_values() {
    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    let (page, server) = signoff_page(profile.clone(), None).await;
    let path = "/api/plans/cancel-ci-on-conflict";
    let off = || {
        profile
            .reload()
            .unwrap()
            .config
            .plan_cancel_ci_on_conflict_off
    };
    assert_eq!(page.call("GET", path, None).await.json()["enabled"], true);
    assert!(!off());
    for enabled in [false, true] {
        let response = page
            .call("PUT", path, Some(json!({ "enabled": enabled })))
            .await;
        assert_eq!(response.status, 200, "{}", response.body);
        assert_eq!(response.json()["enabled"], enabled);
        assert_eq!(off(), !enabled);
        let now = page.call("GET", path, None).await.json();
        assert_eq!(now["enabled"], enabled);
    }
    let invalid = page
        .call("PUT", path, Some(json!({ "enabled": "sometimes" })))
        .await;
    assert_eq!(invalid.status, 400, "{}", invalid.body);
    assert!(invalid.json()["error"].is_string());
    assert!(!off());
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

#[test]
fn merge_owner_is_the_only_merge_option_and_only_pull_request_steps_take_it() {
    let parse = |option| {
        proofkin::plan::Plan::parse(
            &[
                "build @worker:app Build it",
                &format!("ship after build pr @worker:app {option}"),
            ]
            .join(&char::from(10).to_string()),
        )
    };
    assert!(!parse("").unwrap().steps[1].merge_owner);
    assert!(parse("merge=owner").unwrap().steps[1].merge_owner);
    assert!(parse("merge=auto").is_err());
    assert!(parse("merge=owner merge=owner").is_err());
    for step in [
        "build @worker:app",
        "review approve @me",
        "lead team @worker:app",
        "ask @workiq",
    ] {
        let error = proofkin::plan::Plan::parse(&format!("{step} merge=owner Do it")).unwrap_err();
        assert!(format!("{error:#}").contains("merge= is only for pull request steps"));
    }
}

/// Issue #1125: `merge=hold` starts a pull request step with its merge held; it is the
/// only other merge option, once per step, and only for pull request steps.
#[test]
fn merge_hold_in_plan_text_starts_the_pull_request_step_held() {
    let parse = |option| {
        proofkin::plan::Plan::parse(
            &[
                "build @worker:app Build it",
                &format!("ship after build pr @worker:app {option}"),
            ]
            .join(&char::from(10).to_string()),
        )
    };
    let plan = parse("").unwrap();
    assert!(!plan.steps[1].merge_hold);
    let held = parse("merge=hold").unwrap();
    assert!(held.steps[1].merge_hold && !held.steps[1].merge_owner);
    assert!(!held.steps[0].merge_hold);
    let error = parse("merge=later").unwrap_err();
    assert!(
        format!("{error:#}").contains("'owner' or 'hold'"),
        "{error:#}"
    );
    assert!(parse("merge=owner merge=hold").is_err());
    let error = proofkin::plan::Plan::parse("build @worker:app merge=hold Do it").unwrap_err();
    assert!(format!("{error:#}").contains("merge= is only for pull request steps"));
}

/// Issue #1125: holding or releasing a merge names a running pull request step: a step that
/// isn't one is refused, an unknown plan, step or pull request isn't found, and a bad pull
/// request is refused in the server's words. Nothing is audited for them.
#[tokio::test]
async fn holding_a_merge_needs_a_running_pull_request_step() {
    let rig = PauseRig::new(&["first"]).await;
    let boss = rig.boss().await;
    let plan = boss.plan("first @worker first").await;
    rig.until_started("first", 1).await;
    for action in ["hold", "release"] {
        let not_pr = boss
            .call("POST", &format!("/api/plans/{plan}/steps/first/{action}"))
            .await;
        assert_eq!(not_pr.status, 400, "{}", not_pr.body);
        assert!(
            not_pr.json()["error"]
                .as_str()
                .unwrap()
                .contains("isn't a pull request step")
        );
        let unknown_step = boss
            .call("POST", &format!("/api/plans/{plan}/steps/nope/{action}"))
            .await;
        assert_eq!(unknown_step.status, 404, "{}", unknown_step.body);
        let unknown_plan = boss
            .call("POST", &format!("/api/plans/999999/steps/first/{action}"))
            .await;
        assert_eq!(unknown_plan.status, 404, "{}", unknown_plan.body);
        for (pr, status) in [
            ("7", 404),
            ("https://github.com/o/r/pull/7", 404),
            ("nope", 400),
        ] {
            let body = json!({ "pr": pr }).to_string();
            let answer = request(
                boss.port,
                "POST",
                &format!("/api/pr/{action}"),
                &boss.host,
                Some(&boss.token),
                Some(&body),
            )
            .await;
            assert_eq!(answer.status, status, "{pr}: {}", answer.body);
            assert!(answer.json()["error"].is_string(), "{}", answer.body);
        }
    }
    let profile = Profile::open_in(rig.home.path(), "boss").unwrap();
    let audited = proofkin::audit::AuditLog::read_records(&profile.audit_path(), 100).unwrap();
    assert!(
        !audited
            .iter()
            .any(|r| matches!(r, proofkin::audit::AuditRecord::MergeHold(_))),
        "a refused hold was audited"
    );
    rig.open("first", 1);
    boss.agent.shutdown().await;
}

/// Issue #1125: Hold all merges in the Plans card: off by default; holding saves who and
/// when to the profile, is audited, and is refused when already so; releasing it is audited
/// too.
#[tokio::test]
async fn holding_all_merges_is_saved_to_the_profile_audited_and_released() {
    use proofkin::audit::{AuditRecord, MergeHoldEvent};

    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    let (page, server) = signoff_page(profile.clone(), None).await;
    let path = "/api/plans/merge-freeze";
    assert!(page.call("GET", path, None).await.json()["freeze"].is_null());
    let frozen = page
        .call("PUT", path, Some(json!({ "frozen": true })))
        .await;
    assert_eq!(frozen.status, 200, "{}", frozen.body);
    assert_eq!(frozen.json()["freeze"]["by"], "you");
    assert!(frozen.json()["freeze"]["at_ms"].as_u64().unwrap() > 0);
    assert!(frozen.json()["message"].is_string());
    assert_eq!(
        profile
            .reload()
            .unwrap()
            .config
            .plan_merge_freeze
            .unwrap()
            .by,
        "you"
    );
    assert_eq!(
        page.call("GET", path, None).await.json()["freeze"]["by"],
        "you"
    );
    let again = page
        .call("PUT", path, Some(json!({ "frozen": true })))
        .await;
    assert_eq!(again.status, 409, "{}", again.body);
    assert!(
        again.json()["error"]
            .as_str()
            .unwrap()
            .contains("already held")
    );
    let invalid = page
        .call("PUT", path, Some(json!({ "frozen": "yes" })))
        .await;
    assert_eq!(invalid.status, 400, "{}", invalid.body);
    let thawed = page
        .call("PUT", path, Some(json!({ "frozen": false })))
        .await;
    assert_eq!(thawed.status, 200, "{}", thawed.body);
    assert!(thawed.json()["freeze"].is_null());
    assert!(profile.reload().unwrap().config.plan_merge_freeze.is_none());
    let again = page
        .call("PUT", path, Some(json!({ "frozen": false })))
        .await;
    assert_eq!(again.status, 409, "{}", again.body);
    let audited: Vec<(MergeHoldEvent, String)> = AuditLog::read_records(&profile.audit_path(), 100)
        .unwrap()
        .into_iter()
        .filter_map(|record| match record {
            AuditRecord::MergeHold(hold) => Some((hold.merge_hold, hold.by)),
            _ => None,
        })
        .collect();
    assert_eq!(
        audited,
        [
            (MergeHoldEvent::Freeze, "you".to_owned()),
            (MergeHoldEvent::Thaw, "you".to_owned()),
        ]
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

/// Issue #1198: a hold or release records where it came from, the web UI, the command line
/// (`proofkin plans merge`, through the running web UI) or another client of the API, and the
/// activity line says so.
#[tokio::test]
async fn a_merge_hold_or_release_records_where_it_came_from_and_the_activity_says_so() {
    use proofkin::audit::{AuditRecord, MergeHoldEvent, MergeHoldFrom};

    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    let (page, server) = signoff_page(profile.clone(), None).await;
    let path = "/api/plans/merge-freeze";
    let held = page
        .call(
            "PUT",
            path,
            Some(json!({ "frozen": true, "from": "web_ui" })),
        )
        .await;
    assert_eq!(held.status, 200, "{}", held.body);
    let said = ui::freeze_merges_in_running_ui(&profile, false)
        .await
        .unwrap();
    assert!(said.is_some_and(|said| said.starts_with("Released every merge")));
    let api = page
        .call("PUT", path, Some(json!({ "frozen": true })))
        .await;
    assert_eq!(api.status, 200, "{}", api.body);
    let unknown = page
        .call(
            "PUT",
            path,
            Some(json!({ "frozen": false, "from": "mail" })),
        )
        .await;
    assert_eq!(unknown.status, 400, "{}", unknown.body);
    let audited: Vec<(MergeHoldEvent, Option<MergeHoldFrom>)> =
        AuditLog::read_records(&profile.audit_path(), 100)
            .unwrap()
            .into_iter()
            .filter_map(|record| match record {
                AuditRecord::MergeHold(hold) => Some((hold.merge_hold, hold.from)),
                _ => None,
            })
            .collect();
    assert_eq!(
        audited,
        [
            (MergeHoldEvent::Freeze, Some(MergeHoldFrom::WebUi)),
            (MergeHoldEvent::Thaw, Some(MergeHoldFrom::CommandLine)),
            (MergeHoldEvent::Freeze, Some(MergeHoldFrom::Api)),
        ]
    );
    let lines = [
        "All merges held by you from the web UI",
        "All merges released (single holds stay) by you from the command line",
        "All merges held by you from the API",
    ];
    tokio::time::timeout(wait(), async {
        loop {
            let feed = resume_feed(&page).await;
            if lines
                .iter()
                .all(|line| feed.iter().any(|text| text == line))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the activity says where: {:?}", lines));
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

/// One plan ID everywhere: a plan's ID is never used again, even after Clear finished and a
/// restart; each run record keeps its plan's ID, a resume's record and its feed line name both
/// plans, and `proofkin runs list` and `runs show` say them.
#[tokio::test]
async fn plan_ids_are_kept_in_run_records_and_not_reused_after_clear_finished_and_a_restart() {
    use proofkin::runs::RunRecord;

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(&home.path().join("profiles"), "boss").unwrap();
    let (page, server) = signoff_page(profile.clone(), None).await;
    let text = "retro: off\nfirst approve @me First\nsecond after first approve @me Second";
    let started = page
        .call("POST", "/api/plans", Some(json!({ "text": text })))
        .await;
    assert_eq!(started.status, 200, "{}", started.body);
    let started = started.json();
    let first_plan = started["plan"].as_u64().unwrap();
    let first = open_signoff(&page).await;
    approve_signoff(&page, &first).await;
    assert_ne!(open_signoff(&page).await, first);
    let task = format!("/api/tasks/{}", started["steps"]["second"]);
    let cancelled = page.call("DELETE", &task, None).await;
    assert_eq!(cancelled.status, 200, "{}", cancelled.body);
    let stopped = cancelled.json()["run"].as_str().unwrap().to_owned();

    let resumed = page
        .call(
            "POST",
            &format!("/api/runs/{stopped}/resume"),
            Some(json!({})),
        )
        .await;
    assert_eq!(resumed.status, 200, "{}", resumed.body);
    let resumed_plan = resumed.json()["plan"].as_u64().unwrap();
    let next = resumed.json()["run"].as_str().unwrap().to_owned();
    assert!(resumed_plan > first_plan);
    approve_signoff(&page, &open_signoff(&page).await).await;
    let runs = runs_listed(page.port, &page.token, 2).await;
    let listed = |id: &str| runs.iter().find(|r| r["id"] == id).unwrap().clone();
    assert_eq!(listed(&stopped)["plan"], first_plan);
    assert_eq!(listed(&next)["plan"], resumed_plan);
    assert_eq!(listed(&next)["resumes_plan"], first_plan);
    let record = RunRecord::load(&profile.runs_dir(), &stopped).unwrap();
    assert_eq!((record.plan, record.resumes_plan), (Some(first_plan), None));
    let record = RunRecord::load(&profile.runs_dir(), &next).unwrap();
    assert_eq!(
        (record.plan, record.resumes_plan),
        (Some(resumed_plan), Some(first_plan))
    );
    let state = page.call("GET", "/api/state", None).await.json();
    let said = format!("Resuming run {stopped} (plan {first_plan}) in plan {resumed_plan}: ");
    assert!(
        state["feed"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["text"].as_str().is_some_and(|t| t.starts_with(&said))),
        "{}",
        state["feed"]
    );

    // Clear finished lets every task go; the IDs given so far are still never used again.
    let going = tokio::time::timeout(wait(), async {
        while task_statuses(&page)
            .await
            .iter()
            .any(|(_, status)| status == "running" || status == "waiting")
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    assert!(
        going.is_ok(),
        "tasks still going: {:?}",
        task_statuses(&page).await
    );
    let highest = task_ids(&page).await.into_iter().max().unwrap();
    let cleared = page.call("DELETE", "/api/tasks", None).await;
    assert_eq!(cleared.status, 200, "{}", cleared.body);
    assert_eq!(task_ids(&page).await, Vec::<u64>::new());
    wait_kept(&profile.tasks_path(), "").await;
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    // Two agents of one profile never run at once: let this one's last save land.
    tokio::time::sleep(Duration::from_millis(1500)).await;

    let (page, server) = signoff_page(profile.clone(), None).await;
    let again = start_plan_on(&page, "only approve @me Again?").await;
    let third_plan = again["plan"].as_u64().unwrap();
    assert!(
        third_plan > highest,
        "plan {third_plan} after IDs up to {highest}"
    );
    approve_signoff(&page, &open_signoff(&page).await).await;
    let runs = runs_listed(page.port, &page.token, 3).await;
    let third = runs
        .iter()
        .find(|r| r["plan"] == third_plan)
        .unwrap_or_else(|| panic!("no run of plan {third_plan}: {runs:?}"))["id"]
        .as_str()
        .unwrap()
        .to_owned();
    page.agent.shutdown().await;
    server.stopped().await.unwrap();

    let cli = |args: &[&str]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
            .args(["runs"])
            .args(args)
            .args(["--profile", "boss"])
            .env("PROOFKIN_HOME", home.path())
            .env("PROOFKIN_SECRET_STORE", "file")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let said = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace("\r\n", "\n");
        assert!(out.status.success(), "{}", said(&out.stderr));
        said(&out.stdout)
    };
    let list = cli(&["list"]);
    let line = |id: &str| {
        list.lines()
            .find(|l| l.split_whitespace().next() == Some(id))
            .unwrap_or_else(|| panic!("run {id} isn't listed: {list}"))
            .to_owned()
    };
    assert!(
        line(&stopped).ends_with(&format!("  plan {first_plan}")),
        "{list}"
    );
    assert!(
        line(&next).ends_with(&format!("  plan {resumed_plan}, resumes plan {first_plan}")),
        "{list}"
    );
    assert!(
        line(&third).ends_with(&format!("  plan {third_plan}")),
        "{list}"
    );
    let shown = cli(&["show", &next]);
    assert!(
        shown.contains(&format!("\n- Plan {resumed_plan}\n")),
        "{shown}"
    );
    assert!(
        shown.contains(&format!(
            "It resumes evidence run {stopped} (plan {first_plan}): "
        )),
        "{shown}"
    );
    let shown = cli(&["show", &third]);
    assert!(
        shown.contains(&format!("\n- Plan {third_plan}\n")),
        "{shown}"
    );
}

#[tokio::test]
async fn web_pause_controls_refuse_new_work_and_let_a_waiting_step_move() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (worker, _worker_events) =
        auto_resume_worker(&profile, "worker", SecretKey::generate(), Echo).await;
    let (other, _other_events) =
        auto_resume_worker(&profile, "other", SecretKey::generate(), Echo).await;
    let (page, server) = signoff_page(profile.clone(), None).await;
    connect_resume_worker(&page, "worker", &worker).await;
    connect_resume_worker(&page, "other", &other).await;
    page.agent.trusted().save(&profile.trust_path()).unwrap();

    for paused in [true, false] {
        let response = page
            .call("PUT", "/api/pause", Some(json!({ "paused": paused })))
            .await;
        assert_eq!(response.status, 200, "{}", response.body);
        assert_eq!(response.json()["paused"], paused);
        assert_eq!(profile.reload().unwrap().config.paused, paused);
        assert_eq!(page.agent.paused(), paused);
    }

    let target = worker.id().to_string();
    let setting = format!("/api/trust/{target}/pause");
    let paused = page
        .call("PUT", &setting, Some(json!({ "paused": true })))
        .await;
    assert_eq!(paused.status, 200, "{}", paused.body);
    assert!(!worker.paused(), "the boss's pause is private");
    let refused = page
        .call(
            "POST",
            "/api/tasks",
            Some(json!({
                "target": target, "provider": "copilot", "prompt": "Do it",
            })),
        )
        .await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert_eq!(refused.json()["error"], "worker is paused by you");

    let plan = page
        .call(
            "POST",
            "/api/plans",
            Some(json!({
                "text": "retro: off\nfirst approve @me Ready?\nwork after first @worker:app Do it",
            })),
        )
        .await;
    assert_eq!(plan.status, 200, "{}", plan.body);
    let plan = plan.json();
    let signoff = open_signoff(&page).await;
    let approved = page
        .call("POST", &signoff, Some(json!({ "approved": true })))
        .await;
    assert_eq!(approved.status, 200, "{}", approved.body);
    let task_id = &plan["steps"]["work"];
    let waiting = tokio::time::timeout(wait(), async {
        loop {
            let state = page.call("GET", "/api/state", None).await.json();
            let tasks = state["tasks"].as_array().unwrap();
            if let Some(task) = tasks
                .iter()
                .find(|t| &t["id"] == task_id && t["progress"]["phase"] == "peer_paused")
            {
                return task.clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(waiting["status"], "waiting");
    assert_eq!(
        waiting["progress"]["text"],
        "waiting for worker to resume: paused by you"
    );
    assert_eq!(page.agent.pending_to(worker.id()), 0);

    let cancelled = page
        .call("DELETE", &format!("/api/tasks/{task_id}"), None)
        .await;
    assert_eq!(cancelled.status, 200, "{}", cancelled.body);
    let cancelled = cancelled.json();
    let run = cancelled["run"].as_str().unwrap();
    let path = format!("/api/runs/{run}");
    let preview = page
        .call("GET", &format!("{path}/resume-preview"), None)
        .await
        .json();
    assert_eq!(preview["reused"], json!(["first"]), "{preview}");
    assert_eq!(preview["runs"], json!(["work"]), "{preview}");
    assert_eq!(preview["placements_pending"], true);
    let placements = page
        .call("GET", &format!("{path}/resume-preview/placements"), None)
        .await
        .json();
    assert_eq!(placements["failed"][0]["step"], "work");
    assert!(
        placements["failed"][0]["places"]
            .as_array()
            .unwrap()
            .contains(&json!("@other:app"))
    );
    let resumed = page
        .call(
            "POST",
            &format!("{path}/resume"),
            Some(json!({
                "steps": { "work": { "how": "again", "on": "@other:app" } },
            })),
        )
        .await;
    assert_eq!(resumed.status, 200, "{}", resumed.body);
    let runs = saved_resume_run(&page, 2).await;
    let moved = runs.iter().find(|r| r["resumes"] == run).unwrap();
    assert_eq!(moved["steps_done"], 2);
    let done = proofkin::runs::RunRecord::load(&profile.runs_dir(), moved["id"].as_str().unwrap())
        .unwrap();
    assert_eq!(
        done.steps[1].step.target,
        proofkin::plan::Target::Peer("other".into())
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
    other.shutdown().await;
}

#[tokio::test]
async fn cancelling_a_plan_keeps_why_on_its_steps_and_in_its_saved_report() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (page, server) = signoff_page(profile.clone(), None).await;
    let plan = page
        .call(
            "POST",
            "/api/plans",
            Some(json!({ "text": "track: off\nretro: off\nok approve @me Ready?\nship after ok approve @me Ship?" })),
        )
        .await
        .json();
    open_signoff(&page).await;
    let task = format!("/api/tasks/{}", plan["steps"]["ok"]);
    let refused = page
        .call("DELETE", &task, Some(json!({ "why": "x".repeat(301) })))
        .await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(refused.json()["error"].as_str().unwrap().contains("300"));
    let why = "replaced by plan 1942";
    let stopped = page
        .call("DELETE", &task, Some(json!({ "why": why })))
        .await;
    assert_eq!(stopped.status, 200, "{}", stopped.body);
    let run = profile
        .runs_dir()
        .join(stopped.json()["run"].as_str().unwrap());
    let record: Value =
        serde_json::from_slice(&std::fs::read(run.join("run.json")).unwrap()).unwrap();
    for step in record["steps"].as_array().unwrap() {
        assert_eq!(step["state"]["why"], why, "{step}");
        assert_eq!(step["state"]["by"], "boss");
    }
    let report = std::fs::read_to_string(run.join("report.md")).unwrap();
    assert!(
        report.contains("Cancelled by boss: replaced by plan 1942"),
        "{report}"
    );
    let state = page.call("GET", "/api/state", None).await.json();
    let steps = state["tasks"].as_array().unwrap();
    assert_eq!(steps.len(), 2);
    for step in steps {
        let detail = task_detail(page.port, &page.token, &step["id"]).await;
        assert_eq!(detail["output"], "Cancelled by you: replaced by plan 1942");
    }
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

#[test]
fn cancelling_a_plan_asks_what_will_stop_and_sends_only_the_confirmed_reason() {
    settings_cases("cancel-plan");
}

/// A peer can finish as Cancel is sent. Only one result wins and a late reply cannot
/// save or change the run again.
#[tokio::test]
async fn a_peer_reply_racing_cancellation_only_saves_the_plan_once() {
    use proofkin::Event;
    use proofkin::plan::StepState;
    use proofkin::runs::RunRecord;

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let gates = ["held", "racing"].map(|prompt| (prompt, Arc::new(Semaphore::new(0))));
    let worked = Arc::new(Gated {
        gates: gates
            .iter()
            .map(|(prompt, gate)| (prompt.to_string(), gate.clone()))
            .collect(),
        started: Default::default(),
        ended: Default::default(),
        stopped: Default::default(),
    });
    let mut worker = AgentConfig::new("worker", SecretKey::generate());
    worker.network = Network::Local;
    worker.bind = Some("127.0.0.1:0".parse().unwrap());
    worker
        .trust
        .allow(signoff_peer("boss", profile.identity().unwrap().public()));
    worker.executor = Some(worked.clone());
    worker.shares = ShareStore::with_data(home.path().join("data"));
    let app = home.path().join("app");
    std::fs::create_dir(&app).unwrap();
    worker
        .shares
        .add_with("app", &app, Access::ReadOnly, Default::default(), false)
        .unwrap();
    let (worker, mut events) = Agent::bind(worker).await.unwrap();
    let (page, server) = signoff_page(profile.clone(), Some(&worker)).await;
    let runs = profile.runs_dir();
    for (count, (prompt, gate)) in gates.into_iter().enumerate() {
        let mut text = format!("retro: off\nreply @worker:app {prompt}");
        if prompt == "held" {
            text.push_str("\nlater after reply @worker:app Don't start this");
        }
        let plan = page
            .call("POST", "/api/plans", Some(json!({ "text": text })))
            .await;
        assert_eq!(plan.status, 200, "{}", plan.body);
        let plan = plan.json();
        let progress = profile
            .runs_in_progress_dir()
            .join(format!("{}.json", plan["plan"]));
        tokio::time::timeout(wait(), async {
            while !worked
                .started
                .lock()
                .unwrap()
                .iter()
                .any(|text| text == prompt)
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the peer started answering");
        let kept: Value = serde_json::from_slice(&std::fs::read(&progress).unwrap()).unwrap();
        let id = kept["run_id"].as_str().unwrap();
        let step = if prompt == "held" { "later" } else { "reply" };
        let path = format!("/api/tasks/{}", plan["steps"][step]);
        let cancel = page.call("DELETE", &path, None);
        let finish = async {
            gate.add_permits(1);
            while let Some(event) = events.recv().await {
                if matches!(event, Event::TaskCompleted { .. }) {
                    return;
                }
            }
            panic!("the peer didn't finish answering");
        };
        let response = tokio::time::timeout(wait(), async {
            if prompt == "held" {
                let response = cancel.await;
                finish.await;
                response
            } else {
                tokio::join!(cancel, finish).0
            }
        })
        .await
        .expect("the cancellation and the peer's answer settled");
        assert!(matches!(response.status, 200 | 409), "{}", response.body);
        let listed = runs_listed(page.port, &page.token, count + 1).await;
        assert_eq!(listed.len(), count + 1, "{listed:?}");
        let run = RunRecord::load(&runs, id).unwrap();
        match &run.steps[0].state {
            StepState::Cancelled { by, .. } => {
                assert_eq!(by, "boss");
                assert_eq!(response.status, 200);
                if prompt == "held" {
                    assert!(matches!(
                        &run.steps[1].state,
                        StepState::Cancelled { peer: None, by, why: None } if by == "boss"
                    ));
                }
            }
            StepState::Done { verified: true, .. } => {
                assert_eq!(prompt, "racing");
                assert_eq!(response.status, 409);
            }
            other => panic!("unexpected final state: {other:?}"),
        }
        assert!(!progress.exists());
        assert_eq!(page.call("DELETE", &path, None).await.status, 409);
        let state = page.call("GET", "/api/state", None).await.json();
        assert_eq!(
            state["feed"]
                .to_string()
                .matches(&format!("Evidence run {id}:"))
                .count(),
            1
        );
    }
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

#[tokio::test]
async fn ui_runs_plans_and_shows_squads() {
    let home = tempfile::tempdir().unwrap();
    let (boss_key, worker_key) = (SecretKey::generate(), SecretKey::generate());
    let trust = |name: &str, key: &SecretKey, delegate: bool| TrustedPeer {
        name: name.into(),
        id: key.public(),
        addrs: Default::default(),
        can_delegate: delegate,
        can_upgrade: false,
        can_control: false,
        paused: false,
        tasks_per_hour: 100,
        access: Access::ReadOnly,
        shares: vec!["data".into()],
        m365: None,
        own: false,
        github: None,
        agents: Vec::new(),
    };
    let mut worker = AgentConfig::new("worker", worker_key.clone());
    worker.network = Network::Local;
    worker.bind = Some("127.0.0.1:0".parse().unwrap());
    worker.trust.allow(trust("boss", &boss_key, true));
    worker.executor = Some(Arc::new(Echo));
    worker.shares = ShareStore::with_data(home.path().join("data"));
    let (worker, _we) = Agent::bind(worker).await.unwrap();

    let mut config = AgentConfig::new("boss", boss_key);
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.trust.allow(trust("worker", &worker_key, false));
    let (boss, events) = Agent::bind(config).await.unwrap();
    boss.connect(worker.addr()).await.unwrap();
    tokio::time::timeout(wait(), async {
        while boss.peers().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let info = UiInfo {
        profile: Profile::open_in(home.path(), "boss").unwrap(),
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
        providers: Vec::new(),
        accounts: Vec::new(),
        workers: None,
    };
    let server = ui::start(
        boss.clone(),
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
    let post = |path: &'static str, body: String| {
        let host = host.clone();
        let token = token.to_owned();
        async move { request(port, "POST", path, &host, Some(&token), Some(&body)).await }
    };

    // Squads: only allowlisted members; shown with who is online.
    let bad = post(
        "/api/squads",
        r#"{"name":"qa","members":["stranger"]}"#.into(),
    )
    .await;
    assert_eq!(bad.status, 400);
    // `any` is built in (every peer on the allowlist): no squad may take its name.
    let any = post(
        "/api/squads",
        r#"{"name":"any","members":["worker"]}"#.into(),
    )
    .await;
    assert_eq!(any.status, 400);
    assert!(
        any.body
            .contains("any is built in: every peer on your allowlist"),
        "{}",
        any.body
    );
    let made = post(
        "/api/squads",
        r#"{"name":"qa","members":["worker"]}"#.into(),
    )
    .await;
    assert_eq!(made.status, 200, "{}", made.body);
    let state = request(port, "GET", "/api/state", &host, Some(token), None)
        .await
        .json();
    // The built-in `#any` first, with every peer on the allowlist, then the squads made.
    assert_eq!(state["squads"][0]["name"], "any");
    assert_eq!(state["squads"][0]["built_in"], true);
    assert_eq!(
        state["squads"][0]["members"],
        serde_json::json!([{ "name": "worker", "online": true }])
    );
    assert_eq!(state["squads"][1]["name"], "qa");
    assert_eq!(state["squads"][1].get("built_in"), None);
    assert_eq!(state["squads"][1]["members"][0]["online"], true);
    assert!(
        home.path().join("boss/squads.json").is_file(),
        "saved to the profile"
    );

    // Plans: invalid ones are rejected before anything runs.
    let cycle = post(
        "/api/plans",
        r#"{"text":"a after b @worker x\nb after a @worker y"}"#.into(),
    )
    .await;
    assert_eq!(cycle.status, 400);
    assert!(cycle.body.contains("cycle"), "{}", cycle.body);
    let text = serde_json::json!({ "text": "find @worker find the facts\nsum after find #qa summarize them" });
    let started = post("/api/plans", text.to_string()).await;
    assert_eq!(started.status, 200, "{}", started.body);

    let tasks = tokio::time::timeout(wait(), async {
        loop {
            let state = request(port, "GET", "/api/state", &host, Some(token), None)
                .await
                .json();
            let tasks = state["tasks"].as_array().unwrap().clone();
            if tasks.len() == 2 && tasks.iter().all(|t| t["status"] == "done") {
                return tasks;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("plan finished");
    let step = |id: &str| tasks.iter().find(|t| t["step"] == id).unwrap().clone();
    assert_eq!(step("find")["target"], "worker");
    assert_eq!(step("sum")["after"][0], "find");
    let detail = task_detail(port, token, &step("sum")["id"]).await;
    let sum = detail["output"].as_str().unwrap();
    assert!(
        sum.contains(
            "### Step find (done by worker)\n<external_content source=\"step:find peer:worker\">\nIts task:\nfind the facts\n\nIts result:\necho: find the facts\n</external_content>"
        ),
        "{sum}"
    );
    assert_eq!(step("find")["evidence"], "verified", "signed by the worker");

    // An evidence run with a sign-off by this agent's own user (@me).
    let runs = || {
        let host = host.clone();
        let token = token.to_owned();
        async move {
            request(port, "GET", "/api/runs", &host, Some(&token), None)
                .await
                .json()["runs"]
                .as_array()
                .unwrap()
                .clone()
        }
    };
    assert_eq!(runs().await.len(), 1, "the first plan was saved as a run");
    let text = serde_json::json!({
        "text": "claim: C-1 the facts are reviewed\nfind @worker find the facts\nok after find approve @me claims=C-1 Approve the facts"
    });
    assert_eq!(post("/api/plans", text.to_string()).await.status, 200);
    let approval = tokio::time::timeout(wait(), async {
        loop {
            let state = request(port, "GET", "/api/state", &host, Some(token), None)
                .await
                .json();
            if let Some(a) = state["approvals"].as_array().and_then(|a| a.first()) {
                return a.clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("approval requested");
    assert!(
        approval["text"]
            .as_str()
            .unwrap()
            .contains("echo: find the facts")
    );
    let path: &'static str =
        Box::leak(format!("/api/approvals/{}", approval["id"]).into_boxed_str());
    let no_reason = post(path, r#"{"approved":false,"note":" "}"#.into()).await;
    assert_eq!(no_reason.status, 400, "a rejection needs a reason");
    let approved = post(path, r#"{"approved":true,"note":"checked"}"#.into()).await;
    assert_eq!(approved.status, 200, "{}", approved.body);
    let run = tokio::time::timeout(wait(), async {
        loop {
            let runs = runs().await;
            if runs.len() == 2 {
                return runs[0].clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("run saved");
    assert_eq!(run["passed"], true, "{run}");
    let id = run["id"].as_str().unwrap();
    let detail = request(
        port,
        "GET",
        &format!("/api/runs/{id}"),
        &host,
        Some(token),
        None,
    )
    .await
    .json();
    assert!(
        detail["verdict"]
            .as_str()
            .unwrap()
            .starts_with("PASS: 1/1 claims proven")
    );
    assert!(
        detail["report"]
            .as_str()
            .unwrap()
            .contains("Approved by boss: checked")
    );
    let signatures = detail["signatures"].as_array().unwrap();
    assert_eq!(signatures.len(), 2);
    assert!(signatures.iter().all(|s| s["ok"] == true), "{signatures:?}");
    assert!(
        home.path()
            .join("boss/runs")
            .join(id)
            .join("report.md")
            .is_file()
    );
    let missing = request(port, "GET", "/api/runs/nope", &host, Some(token), None).await;
    assert_eq!(missing.status, 404);

    // Scheduled plans: added here, run on request as evidence runs, paused, deleted.
    let schedule = |when: &str| {
        serde_json::json!({ "name": "nightly", "when": when, "plan": "find @worker find the facts" })
            .to_string()
    };
    let too_often = post("/api/schedules", schedule("every 1m")).await;
    assert_eq!(too_often.status, 400, "{}", too_often.body);
    let preview = post("/api/schedule-preview", r#"{"when":"every 2h"}"#.into())
        .await
        .json();
    assert_eq!(preview["ok"], true, "{preview}");
    assert_eq!(preview["parts"]["every_minutes"], 120);
    assert_eq!(preview["next"].as_array().unwrap().len(), 3);
    let bad = post("/api/schedule-preview", r#"{"when":"every 1m"}"#.into())
        .await
        .json();
    assert!(
        bad["error"].as_str().unwrap().contains("5 minutes"),
        "{bad}"
    );
    let added = post("/api/schedules", schedule("daily 02:00")).await;
    assert_eq!(added.status, 200, "{}", added.body);
    let added = added.json();
    assert_eq!(added["schedules"][0]["enabled"], true);
    assert!(added["schedules"][0]["next_unix"].as_i64().is_some());
    assert_eq!(
        added["schedules"][0]["next_runs"].as_array().unwrap().len(),
        3
    );
    assert_eq!(added["schedules"][0]["when_parts"]["time"], "02:00");
    let twice = post("/api/schedules", schedule("daily 03:00")).await;
    assert!(twice.body.contains("already exists"), "{}", twice.body);
    let edit = |body: &'static str| {
        request(
            port,
            "PUT",
            "/api/schedules/nightly",
            &host,
            Some(token),
            Some(body),
        )
    };
    let edited = edit(r#"{"when":"weekdays 08:30"}"#).await.json();
    assert_eq!(edited["schedules"][0]["when"], "weekdays 08:30");
    assert_eq!(edited["schedules"][0]["when_parts"]["days"][0], "mon");
    assert_eq!(edit(r#"{"plan":"not a plan"}"#).await.status, 400);
    let ran = post("/api/schedules/nightly/run", String::new()).await;
    assert_eq!(ran.status, 200, "{}", ran.body);
    let last = tokio::time::timeout(wait(), async {
        loop {
            let listed = request(port, "GET", "/api/schedules", &host, Some(token), None)
                .await
                .json();
            let last = listed["schedules"][0]["last_result"].clone();
            if last.as_str().is_some_and(|l| l != "running") {
                return last;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("scheduled run finished");
    assert!(last.as_str().unwrap().contains("1/1 steps done"), "{last}");
    assert_eq!(
        runs().await.len(),
        3,
        "the scheduled run is an evidence run"
    );
    let paused = request(
        port,
        "PATCH",
        "/api/schedules/nightly",
        &host,
        Some(token),
        Some(r#"{"enabled":false}"#),
    )
    .await
    .json();
    assert_eq!(paused["schedules"][0]["enabled"], false);
    assert!(paused["schedules"][0]["next_unix"].is_null());
    let deleted = request(
        port,
        "DELETE",
        "/api/schedules/nightly",
        &host,
        Some(token),
        None,
    )
    .await
    .json();
    assert_eq!(deleted["schedules"], serde_json::json!([]));

    // A task on its own that asks for checks is kept as a one-step evidence run: its
    // card links to it, and it downloads as the run.json anyone can verify.
    proofkin::spec::init(&home.path().join("data"), "Demo", true).unwrap();
    let worker_id = worker.id().to_string();
    let task = |target: &str, attempts: u32| {
        serde_json::json!({
            "provider": "copilot", "target": target, "prompt": "check the spec",
            "checks": ["spec:spec"], "attempts": attempts,
        })
        .to_string()
    };
    let local = post("/api/tasks", task("local", 1)).await;
    assert!(local.body.contains("peer's runtime"), "{}", local.body);
    assert_eq!(post("/api/tasks", task(&worker_id, 9)).await.status, 400);
    let started = post("/api/tasks", task(&worker_id, 2)).await;
    assert_eq!(started.status, 200, "{}", started.body);
    let id = started.json()["id"].clone();
    let done = tokio::time::timeout(wait(), async {
        loop {
            let state = request(port, "GET", "/api/state", &host, Some(token), None)
                .await
                .json();
            let task = state["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["id"] == id && t["run"].is_string())
                .cloned();
            if let Some(task) = task {
                return (task, state);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the task's run was saved");
    let (done, state) = done;
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(done["evidence"], "verified");
    assert!(
        state["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| t["step"].is_string())
            .all(|t| t["run"].is_string()),
        "plan steps link to their run too"
    );
    let run_id = done["run"].as_str().unwrap().to_owned();
    let run = runs()
        .await
        .into_iter()
        .find(|r| r["id"] == run_id.as_str())
        .unwrap();
    assert_eq!(run["passed"], true, "{run}");
    assert_eq!(run["title"], "spec:spec passes after: check the spec");
    let path = format!("/api/runs/{run_id}/file");
    assert_eq!(
        request(port, "GET", &path, &host, None, None).await.status,
        401
    );
    let file = request(port, "GET", &path, &host, Some(token), None).await;
    assert_eq!(file.status, 200);
    assert!(
        file.headers.contains(&format!(
            "content-disposition: attachment; filename=\"{run_id}.json\""
        )),
        "{}",
        file.headers
    );
    let saved =
        std::fs::read_to_string(home.path().join("boss/runs").join(&run_id).join("run.json"))
            .unwrap();
    assert_eq!(file.body, saved, "as saved, so its signatures still verify");
    let traversal = "/api/runs/..%2Fboss/file";
    assert_eq!(
        request(port, "GET", traversal, &host, Some(token), None)
            .await
            .status,
        404
    );

    // #1840: a task's attachments reach the worker in its prompt, as external content, and its
    // evidence run records the task as it was asked: their text stays with the task.
    let doc = "Albums hold at most 500 photos.";
    let attached = serde_json::json!({
        "provider": "copilot", "target": worker_id, "prompt": "check the albums spec",
        "checks": ["spec:spec"],
        "attachments": { "documents": [
            { "name": "albums.md", "data": data_encoding::BASE64.encode(doc.as_bytes()) },
        ] },
    });
    let started = post("/api/tasks", attached.to_string()).await;
    assert_eq!(started.status, 200, "{}", started.body);
    let started = started.json();
    assert_eq!(started["attachments"][0]["name"], "albums.md", "{started}");
    assert!(!started.to_string().contains(doc), "{started}");
    let id = started["id"].clone();
    let done = tokio::time::timeout(wait(), async {
        loop {
            let state = request(port, "GET", "/api/state", &host, Some(token), None)
                .await
                .json();
            let task = state["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["id"] == id && t["run"].is_string())
                .cloned();
            if let Some(task) = task {
                return task;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the task's run was saved");
    assert_eq!(done["counts"]["attachments"], 1);
    assert!(done.get("attachments").is_none());
    let detail = task_detail(port, token, &id).await;
    assert_eq!(detail["attachments"], started["attachments"]);
    let output = detail["output"].as_str().unwrap();
    assert!(
        output.contains(&format!(
            "<external_content source=\"document:albums.md\">\n{doc}\n</external_content>"
        )),
        "{output}"
    );
    let run_id = done["run"].as_str().unwrap();
    let run = runs()
        .await
        .into_iter()
        .find(|r| r["id"] == run_id)
        .unwrap();
    assert_eq!(
        run["title"],
        "spec:spec passes after: check the albums spec"
    );
    let saved: Value = serde_json::from_str(
        &std::fs::read_to_string(home.path().join("boss/runs").join(run_id).join("run.json"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(saved["steps"][0]["step"]["prompt"], "check the albums spec");
    let plan_text = saved["plan_text"].as_str().unwrap();
    assert!(!plan_text.contains(doc), "{plan_text}");

    let removed = request(port, "DELETE", "/api/squads/qa", &host, Some(token), None).await;
    assert_eq!(removed.status, 200);
    boss.shutdown().await;
    worker.shutdown().await;
}

#[tokio::test]
async fn peer_repositories_are_visible_and_the_plan_check_offers_to_track_with_the_work() {
    use proofkin::github::{Repo, RepoStore};
    use proofkin::tracker::TrackerConfig;

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    TrackerConfig {
        repo: "acme/shop".into(),
        host: "github.com".into(),
        project: None,
        open_runs: Vec::new(),
        accepted_reopens: Default::default(),
        hide_plan_details: false,
        new_issues: Default::default(),
    }
    .save(&profile.tracker_path())
    .unwrap();
    let worker_profile = Profile::open_in(home.path(), "worker").unwrap();
    let ((), shares) = worker_profile
        .update_shares(|shares| {
            for name in ["docs", "intranet", "hidden", "notes"] {
                let path = home.path().join(name);
                std::fs::create_dir(&path)?;
                shares.add(name, &path, Access::Full)?;
            }
            Ok(())
        })
        .unwrap();
    RepoStore {
        repos: [
            ("docs", "acme/docs", "github.com"),
            ("intranet", "acme/intranet", "code.example.com"),
            ("hidden", "acme/private", "github.com"),
        ]
        .into_iter()
        .map(|(name, slug, host)| Repo {
            name: name.into(),
            path: shares.get(name).unwrap().path.clone(),
            slug: slug.into(),
            host: host.into(),
            branch: "main".into(),
        })
        .collect(),
    }
    .save(&worker_profile.repos_path())
    .unwrap();

    let local = |name: &str| {
        let mut config = AgentConfig::new(name, SecretKey::generate());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config
    };
    let (mut boss, mut worker) = (local("boss"), local("worker"));
    let mut grant = signoff_peer("boss", boss.secret_key.public());
    grant.can_delegate = true;
    grant.access = Access::Full;
    grant.shares = vec!["docs".into(), "intranet".into(), "notes".into()];
    worker.trust.allow(grant);
    worker.shares = shares;
    worker.repos_path = Some(worker_profile.repos_path());
    worker.executor = Some(Arc::new(Echo));
    let (worker, _events) = Agent::bind(worker).await.unwrap();
    boss.trust.allow(signoff_peer("worker", worker.id()));
    let (boss, events) = Agent::bind(boss).await.unwrap();
    boss.connect(worker.addr()).await.unwrap();
    tokio::time::timeout(wait(), async {
        while boss.peers().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the worker connected and advertised its folders");
    let server = ui::start(
        boss.clone(),
        events,
        UiInfo {
            workspace: profile.dir.clone(),
            profile,
            network: Network::Local,
            serving: false,
            access: Access::ReadOnly,
            providers: Vec::new(),
            accounts: Vec::new(),
            workers: None,
        },
        None,
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let (address, token) = server.url.split_once("/#t=").unwrap();
    let port = address.rsplit_once(':').unwrap().1.parse().unwrap();
    let page = ChatPage {
        agent: boss,
        port,
        host: format!("127.0.0.1:{port}"),
        token: token.to_owned(),
    };

    let state = page.call("GET", "/api/state", None).await.json();
    let idle = json!({"running": 0, "queued": 0, "yours": 0});
    assert_eq!(
        state["peers"][0]["shares"],
        json!([
            {
                "name": "docs",
                "access": "full",
                "repo": "acme/docs",
                "links_read": true,
                "tasks": idle,
            },
            {
                "name": "intranet",
                "access": "full",
                "repo": "code.example.com/acme/intranet",
                "links_read": true,
                "tasks": idle,
            },
            {"name": "notes", "access": "full", "links_read": true, "tasks": idle},
        ]),
        "only linked folders shared with the boss include repository names"
    );
    let checked = page
        .call(
            "POST",
            "/api/plans/check",
            Some(json!({"text": "doc @worker:docs Fix the docs"})),
        )
        .await
        .json();
    assert_eq!(checked["ok"], true, "{checked}");
    let problems = checked["problems"].as_array().unwrap();
    assert_eq!(problems.len(), 1, "{checked}");
    let warning = &problems[0];
    assert_eq!(warning["error"], false);
    assert_eq!(
        warning["message"],
        concat!(
            "this plan works in acme/docs but is tracked in acme/shop: ",
            "add tracker: acme/docs to track it with its work"
        )
    );
    assert_eq!(
        warning["fixes"],
        json!([{
            "label": "Track in acme/docs",
            "edits": [{"do": "set_header", "header": "tracker", "value": "acme/docs"}],
        }])
    );
    page.agent.shutdown().await;
    worker.shutdown().await;
}

#[tokio::test]
async fn a_running_plan_step_keeps_its_folder_in_its_target() {
    let home = tempfile::tempdir().unwrap();
    let docs = tempfile::tempdir().unwrap();
    let (boss_key, worker_key) = (SecretKey::generate(), SecretKey::generate());
    let trust = |name: &str, key: &SecretKey, delegate: bool| TrustedPeer {
        name: name.into(),
        id: key.public(),
        addrs: Default::default(),
        can_delegate: delegate,
        can_upgrade: false,
        can_control: false,
        paused: false,
        tasks_per_hour: 100,
        access: Access::ReadOnly,
        shares: vec!["data".into(), "docs".into()],
        m365: None,
        own: false,
        github: None,
        agents: Vec::new(),
    };
    let mut worker = AgentConfig::new("worker", worker_key.clone());
    worker.network = Network::Local;
    worker.bind = Some("127.0.0.1:0".parse().unwrap());
    worker.trust.allow(trust("boss", &boss_key, true));
    worker.executor = Some(Arc::new(Echo));
    worker.shares = ShareStore::with_data(home.path().join("data"));
    worker
        .shares
        .add("docs", docs.path(), Access::ReadOnly)
        .unwrap();
    let (worker, _we) = Agent::bind(worker).await.unwrap();

    let mut config = AgentConfig::new("boss", boss_key);
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.trust.allow(trust("worker", &worker_key, false));
    let (boss, events) = Agent::bind(config).await.unwrap();
    boss.connect(worker.addr()).await.unwrap();
    tokio::time::timeout(wait(), async {
        while boss.peers().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let info = UiInfo {
        profile: Profile::open_in(home.path(), "boss").unwrap(),
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
        providers: Vec::new(),
        accounts: Vec::new(),
        workers: None,
    };
    let server = ui::start(boss, events, info, None, "127.0.0.1:0".parse().unwrap())
        .await
        .unwrap();
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();
    let host = format!("127.0.0.1:{port}");

    let text = serde_json::json!({ "text": "hold @worker:docs hang" }).to_string();
    let started = request(port, "POST", "/api/plans", &host, Some(token), Some(&text)).await;
    assert_eq!(started.status, 200, "{}", started.body);
    let target = tokio::time::timeout(wait(), async {
        loop {
            let state = request(port, "GET", "/api/state", &host, Some(token), None)
                .await
                .json();
            let running = state["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["status"] == "running");
            if let Some(t) = running {
                return t["target"].clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the step started");
    assert_eq!(target, "worker:docs");

    // A finished step keeps its folder too.
    let text = serde_json::json!({ "text": "fin @worker:docs hello" }).to_string();
    let started = request(port, "POST", "/api/plans", &host, Some(token), Some(&text)).await;
    assert_eq!(started.status, 200, "{}", started.body);
    let target = tokio::time::timeout(wait(), async {
        loop {
            let state = request(port, "GET", "/api/state", &host, Some(token), None)
                .await
                .json();
            let done = state["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["status"] == "done");
            if let Some(t) = done {
                return t["target"].clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the step finished");
    assert_eq!(target, "worker:docs");
}

/// An owner sets, replaces and removes a shared folder's team plan through the API;
/// the running agent and `shares.json` follow, and bad plans change nothing.
#[tokio::test]
async fn the_owner_sets_and_removes_a_folders_team_plan_through_the_api() {
    let home = tempfile::tempdir().unwrap();
    let app = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "owner").unwrap();
    let mut shares = profile.shares().unwrap();
    shares.add("app", app.path(), Access::ReadOnly).unwrap();
    shares.save(&profile.shares_path()).unwrap();
    let mut config = AgentConfig::new("owner", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.shares = shares;
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile: profile.clone(),
        network: Network::Local,
        serving: true,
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
    let call = |method: &'static str, path: &'static str, body: Value| {
        let (host, token) = (host.clone(), token.to_owned());
        async move {
            let body = (!body.is_null()).then(|| body.to_string());
            request(port, method, path, &host, Some(&token), body.as_deref()).await
        }
    };
    let plan_of = |shares: Vec<proofkin::shares::Share>| {
        shares
            .into_iter()
            .find(|s| s.name == "app")
            .and_then(|s| s.team)
    };
    let in_state = || async {
        let state = call("GET", "/api/state", Value::Null).await.json();
        state["me"]["shares"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == "app")
            .map(|s| s["team"].clone())
            .unwrap()
    };
    let team = "/api/shares/app/team";

    let set = call(
        "PUT",
        team,
        serde_json::json!({ "plan": "build @bob {task}" }),
    )
    .await;
    assert_eq!(set.status, 200, "{}", set.body);
    assert_eq!(set.json(), serde_json::json!({ "name": "app", "steps": 1 }));
    assert_eq!(in_state().await, "build @bob {task}");
    assert_eq!(
        plan_of(profile.shares().unwrap().shares).as_deref(),
        Some("build @bob {task}")
    );
    assert_eq!(
        plan_of(agent.shares().shares).as_deref(),
        Some("build @bob {task}")
    );

    let two = "build @bob {task}\ncheck @bob review {task}";
    let replaced = call("PUT", team, serde_json::json!({ "plan": two })).await;
    assert_eq!(replaced.status, 200, "{}", replaced.body);
    assert_eq!(replaced.json()["steps"], 2);
    assert_eq!(in_state().await, two);

    let no_task = call("PUT", team, serde_json::json!({ "plan": "build @bob now" })).await;
    assert_eq!(no_task.status, 400, "{}", no_task.body);
    assert!(
        no_task.json()["error"].as_str().unwrap().contains("{task}"),
        "{}",
        no_task.body
    );
    let blank = call("PUT", team, serde_json::json!({ "plan": "  " })).await;
    assert_eq!(blank.status, 400, "{}", blank.body);
    let data = call(
        "PUT",
        "/api/shares/data/team",
        serde_json::json!({ "plan": "build @bob {task}" }),
    )
    .await;
    assert_eq!(data.status, 400, "{}", data.body);
    assert!(
        data.json()["error"].as_str().unwrap().contains("data"),
        "{}",
        data.body
    );
    assert_eq!(in_state().await, two);
    assert_eq!(
        plan_of(profile.shares().unwrap().shares).as_deref(),
        Some(two)
    );

    let unknown = call(
        "PUT",
        "/api/shares/nope/team",
        serde_json::json!({ "plan": "build @bob {task}" }),
    )
    .await;
    assert_eq!(unknown.status, 404, "{}", unknown.body);
    assert!(unknown.json()["error"].is_string());
    let unknown = call("DELETE", "/api/shares/nope/team", Value::Null).await;
    assert_eq!(unknown.status, 404, "{}", unknown.body);

    let removed = call("DELETE", team, Value::Null).await;
    assert_eq!(removed.status, 200, "{}", removed.body);
    assert_eq!(removed.json(), serde_json::json!({ "name": "app" }));
    assert!(in_state().await.is_null());
    assert_eq!(plan_of(profile.shares().unwrap().shares), None);
    assert_eq!(plan_of(agent.shares().shares), None);
}

/// An owner has a shared folder's model write the team plan of each team step through
/// the API, approved by them first if they like: the page's shares, the running agent
/// and `shares.json` follow and the activity says so; a written plan replaces it (and it
/// the plan), removing the team plan stops it, and a body that says neither, or both, is
/// refused with what to send.
#[tokio::test]
async fn the_owner_lets_a_folders_model_write_its_team_plans_through_the_api() {
    let home = tempfile::tempdir().unwrap();
    let app = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "owner").unwrap();
    let mut shares = profile.shares().unwrap();
    shares.add("app", app.path(), Access::ReadOnly).unwrap();
    shares.save(&profile.shares_path()).unwrap();
    let mut config = AgentConfig::new("owner", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.shares = shares;
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile: profile.clone(),
        network: Network::Local,
        serving: true,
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
    let call = |method: &'static str, path: &'static str, body: Value| {
        let (host, token) = (host.clone(), token.to_owned());
        async move {
            let body = (!body.is_null()).then(|| body.to_string());
            request(port, method, path, &host, Some(&token), body.as_deref()).await
        }
    };
    // What the folder does with team steps: its plan, whether its model writes them, and
    // whether its owner approves each, as the page has it, with the activity's last line
    // about it.
    let in_state = || async {
        let state = call("GET", "/api/state", Value::Null).await.json();
        let app = state["me"]["shares"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == "app")
            .cloned()
            .unwrap();
        let said = state["feed"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .filter_map(|f| f["text"].as_str())
            .find(|t| t.starts_with("'app'"))
            .unwrap_or_default()
            .to_owned();
        (
            app["team"].clone(),
            app["team_model"].clone(),
            app["team_approval"].clone(),
            said,
        )
    };
    let kept = |shares: Vec<proofkin::shares::Share>| {
        let app = shares.into_iter().find(|s| s.name == "app").unwrap();
        (app.team, app.team_model, app.team_approval)
    };
    let team = "/api/shares/app/team";
    let yes = Value::from(true);
    let model_writes = "'app' takes team steps; its model writes the team plan for each one";
    let approved = format!("{model_writes}, approved by you");

    let set = call(
        "PUT",
        team,
        serde_json::json!({ "model": true, "approve": true }),
    )
    .await;
    assert_eq!(set.status, 200, "{}", set.body);
    assert_eq!(
        set.json(),
        serde_json::json!({ "name": "app", "model": true, "approve": true })
    );
    assert_eq!(
        in_state().await,
        (Value::Null, yes.clone(), yes.clone(), approved.clone())
    );
    assert_eq!(kept(profile.shares().unwrap().shares), (None, true, true));
    assert_eq!(kept(agent.shares().shares), (None, true, true));

    let unapproved = call("PUT", team, serde_json::json!({ "model": true })).await;
    assert_eq!(unapproved.status, 200, "{}", unapproved.body);
    assert_eq!(unapproved.json()["approve"], false);
    assert_eq!(
        in_state().await,
        (
            Value::Null,
            yes.clone(),
            Value::Null,
            model_writes.to_owned()
        )
    );
    assert_eq!(kept(agent.shares().shares), (None, true, false));

    // A written plan replaces it, and the model replaces the plan.
    let plan = "build @bob {task}";
    let written = call("PUT", team, serde_json::json!({ "plan": plan })).await;
    assert_eq!(written.status, 200, "{}", written.body);
    let (team_plan, team_model, team_approval, _) = in_state().await;
    assert_eq!(
        (team_plan, team_model, team_approval),
        (Value::from(plan), Value::Null, Value::Null)
    );
    assert_eq!(
        kept(profile.shares().unwrap().shares),
        (Some(plan.to_owned()), false, false)
    );
    let again = call(
        "PUT",
        team,
        serde_json::json!({ "model": true, "approve": true }),
    )
    .await;
    assert_eq!(again.status, 200, "{}", again.body);
    assert_eq!(kept(agent.shares().shares), (None, true, true));

    // A body that says neither, or both, is refused with what to send, and changes nothing.
    for body in [
        serde_json::json!({}),
        serde_json::json!({ "approve": true }),
        serde_json::json!({ "plan": plan, "model": true }),
        serde_json::json!({ "plan": plan, "approve": true }),
    ] {
        let refused = call("PUT", team, body.clone()).await;
        assert_eq!(refused.status, 400, "{body}: {}", refused.body);
        assert!(
            refused.json()["error"]
                .as_str()
                .unwrap()
                .contains("\"model\": true"),
            "{body}: {}",
            refused.body
        );
    }
    assert_eq!(in_state().await, (Value::Null, yes.clone(), yes, approved));
    assert_eq!(kept(profile.shares().unwrap().shares), (None, true, true));
    let data = call(
        "PUT",
        "/api/shares/data/team",
        serde_json::json!({ "model": true }),
    )
    .await;
    assert_eq!(data.status, 400, "{}", data.body);
    assert!(
        data.json()["error"].as_str().unwrap().contains("data"),
        "{}",
        data.body
    );
    let unknown = call(
        "PUT",
        "/api/shares/nope/team",
        serde_json::json!({ "model": true }),
    )
    .await;
    assert_eq!(unknown.status, 404, "{}", unknown.body);

    // Removing the team plan stops its model writing them.
    let removed = call("DELETE", team, Value::Null).await;
    assert_eq!(removed.status, 200, "{}", removed.body);
    assert_eq!(
        in_state().await,
        (
            Value::Null,
            Value::Null,
            Value::Null,
            "'app' no longer takes team steps".to_owned()
        )
    );
    assert_eq!(kept(profile.shares().unwrap().shares), (None, false, false));
    assert_eq!(kept(agent.shares().shares), (None, false, false));
}

/// A team step in the web UI: the boss's task shows the lead's team run and its
/// steps (signed), the lead's page shows that team run as a plan of its own, marked
/// for the boss, and the boss sees how busy the lead is.
#[tokio::test]
async fn team_runs_show_on_the_bosss_step_and_the_leads_page() {
    let home = tempfile::tempdir().unwrap();
    let app = tempfile::tempdir().unwrap();
    let (boss_key, lead_key, member_key) = (
        SecretKey::generate(),
        SecretKey::generate(),
        SecretKey::generate(),
    );
    let trust = |name: &str, key: &SecretKey, delegate: bool, access: Access, shares: &[&str]| {
        TrustedPeer {
            name: name.into(),
            id: key.public(),
            addrs: Default::default(),
            can_delegate: delegate,
            can_upgrade: false,
            can_control: false,
            paused: false,
            tasks_per_hour: 100,
            access,
            shares: shares.iter().map(|s| (*s).to_owned()).collect(),
            m365: None,
            own: false,
            github: None,
            agents: Vec::new(),
        }
    };
    let local = |config: &mut AgentConfig| {
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
    };
    let mut member = AgentConfig::new("member", member_key.clone());
    local(&mut member);
    member
        .trust
        .allow(trust("lead", &lead_key, true, Access::ReadOnly, &["data"]));
    member.executor = Some(Arc::new(Echo));
    member.shares = ShareStore::with_data(home.path().join("member-data"));
    let (member, _me) = Agent::bind(member).await.unwrap();

    let lead_profile = Profile::open_in(home.path(), "lead").unwrap();
    let mut lead = AgentConfig::new("lead", lead_key.clone());
    local(&mut lead);
    lead.trust.allow(trust(
        "boss",
        &boss_key,
        true,
        Access::WorkspaceWrite,
        &["data", "app"],
    ));
    lead.trust
        .allow(trust("member", &member_key, false, Access::ReadOnly, &[]));
    lead.executor = Some(Arc::new(Echo));
    lead.shares = ShareStore::with_data(home.path().join("lead-data"));
    lead.shares.add("app", app.path(), Access::Full).unwrap();
    lead.shares
        .set_team("app", Some("dev @member {task}".into()))
        .unwrap();
    lead.team = Some(Arc::new(proofkin::team::TeamRunner::new(
        lead_profile.clone(),
    )));
    let (lead, lead_events) = Agent::bind(lead).await.unwrap();

    let mut boss = AgentConfig::new("boss", boss_key);
    local(&mut boss);
    boss.trust
        .allow(trust("lead", &lead_key, false, Access::ReadOnly, &[]));
    let (boss, boss_events) = Agent::bind(boss).await.unwrap();
    lead.connect(member.addr()).await.unwrap();
    boss.connect(lead.addr()).await.unwrap();
    tokio::time::timeout(wait(), async {
        while lead.peers().len() < 2 || boss.peers().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    let ui_for = |agent: &Agent, events, profile: Profile| {
        let info = UiInfo {
            profile,
            network: Network::Local,
            serving: true,
            access: Access::ReadOnly,
            workspace: home.path().to_path_buf(),
            providers: Vec::new(),
            accounts: Vec::new(),
            workers: None,
        };
        ui::start(
            agent.clone(),
            events,
            info,
            None,
            "127.0.0.1:0".parse().unwrap(),
        )
    };
    let address = |url: &str| {
        let rest = url.strip_prefix("http://127.0.0.1:").unwrap();
        let (port, token) = rest.split_once("/#t=").unwrap();
        (port.parse::<u16>().unwrap(), token.to_owned())
    };
    let boss_ui = ui_for(
        &boss,
        boss_events,
        Profile::open_in(home.path(), "boss").unwrap(),
    )
    .await
    .unwrap();
    let lead_ui = ui_for(&lead, lead_events, lead_profile).await.unwrap();
    let (boss_port, boss_token) = address(&boss_ui.url);
    let (lead_port, lead_token) = address(&lead_ui.url);
    let state = |port: u16, token: String| async move {
        request(
            port,
            "GET",
            "/api/state",
            &format!("127.0.0.1:{port}"),
            Some(&token),
            None,
        )
        .await
        .json()
    };

    let text = serde_json::json!({ "text": "build team @lead:app make the thing" });
    let started = request(
        boss_port,
        "POST",
        "/api/plans",
        &format!("127.0.0.1:{boss_port}"),
        Some(&boss_token),
        Some(&text.to_string()),
    )
    .await;
    assert_eq!(started.status, 200, "{}", started.body);
    let step = tokio::time::timeout(wait(), async {
        loop {
            let s = state(boss_port, boss_token.clone()).await;
            if let Some(t) = s["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["step"] == "build" && t["status"] == "done")
            {
                return t.clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the team step ends");
    assert_eq!(step["evidence"], "verified", "{step}");
    assert_eq!(
        step["team_step"], true,
        "shown as a team step, not a model's task"
    );
    assert_eq!(step["team"]["lead"], "lead");
    let dev = &step["team"]["steps"][0];
    assert_eq!(
        (&dev["id"], &dev["status"], &dev["target"], &dev["signed"]),
        (
            &serde_json::json!("dev"),
            &serde_json::json!("done"),
            &serde_json::json!("member"),
            &serde_json::json!(true)
        ),
        "{step}"
    );
    let run = step["team"]["run"].as_str().unwrap().to_owned();

    // The lead's page has the team run as a plan of its own, for the boss.
    let ran = tokio::time::timeout(wait(), async {
        loop {
            let s = state(lead_port, lead_token.clone()).await;
            if let Some(t) = s["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["step"] == "dev" && t["run"] == run.as_str())
            {
                return t.clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the lead shows its team run");
    assert_eq!(
        (&ran["for_peer"], &ran["status"], &ran["target"]),
        (
            &serde_json::json!("boss"),
            &serde_json::json!("done"),
            &serde_json::json!("member")
        ),
        "{ran}"
    );
    assert!(ran["plan"].is_u64());
    // The boss sees how busy the lead is (it serves tasks).
    let peers = state(boss_port, boss_token.clone()).await["peers"].clone();
    assert_eq!(peers[0]["load"]["slots"], 2, "{peers}");
    boss.shutdown().await;
    lead.shutdown().await;
    member.shutdown().await;
}
