// The tests of schedules: saving, previewing and running them, `proofkin schedule add`, and the
// page's Schedules panel and dialog. `tests/ui.rs` includes this file, so it has that file's
// imports and its tests are `ui::<test>`.

#[tokio::test]
async fn schedule_saves_identify_invalid_fields_and_accept_spaced_days_like_the_preview() {
    let rig = PauseRig::new(&[]).await;
    let boss = rig.boss().await;
    let plan = "note @worker Read README.md";
    let body = |name: &str, when: &str| json!({ "name": name, "when": when, "plan": plan });
    let spaced = "mon, wed 17:00";
    let preview = boss
        .send("POST", "/api/schedule-preview", json!({"when": spaced}))
        .await
        .json();
    assert_eq!(
        preview["parts"],
        json!({"days": ["mon", "wed"], "time": "17:00"})
    );
    let added = boss
        .send("POST", "/api/schedules", body("qa", spaced))
        .await;
    assert_eq!(added.status, 200, "{}", added.body);
    assert_eq!(added.json()["schedules"][0]["when_parts"], preview["parts"]);
    for (name, when, field) in [
        ("qa bad name", spaced, "name"),
        ("qa", spaced, "name"),
        ("another", "every 1m", "when"),
    ] {
        let refused = boss.send("POST", "/api/schedules", body(name, when)).await;
        assert_eq!(refused.status, 400, "{}", refused.body);
        assert_eq!(refused.json()["field"], field);
        assert!(!refused.body.contains("profile"), "{}", refused.body);
    }
    let edit = boss
        .send("PUT", "/api/schedules/qa", json!({"when": "never"}))
        .await;
    assert_eq!(edit.status, 400, "{}", edit.body);
    assert_eq!(edit.json()["field"], "when");
    boss.agent.shutdown().await;
}

/// The warning for a scheduled plan with no claims and no `expect=` (#4569).
const UNJUDGED: &str = "nothing in this plan can tell a run that did its work from one that \
                        didn't: add expect= to its step";

/// Issue #4569: a scheduled run fails when its step's answer doesn't match the step's `expect=`,
/// and when the answer's last line says the work isn't done. The step's error says why, and the
/// schedule shows the run as failed, in its last status and its recent runs.
#[tokio::test]
async fn a_scheduled_run_whose_answer_says_its_work_isnt_done_shows_as_failed() {
    let rig = PauseRig::new(&[]).await;
    let boss = rig.boss().await;
    // The worker answers `echo: ` and the step's task.
    for (name, plan, why) in [
        (
            "mismatch",
            "sync @worker expect=*all-synced* Sync the calendars",
            "Its answer doesn't match expect=*all-synced*\n\nIts answer:\n\n\
             echo: Sync the calendars",
        ),
        (
            "not-done",
            "sync @worker Sync the calendars\n  NOT DONE: the calendar tool is signed out",
            "Not done: the calendar tool is signed out",
        ),
    ] {
        let body = json!({ "name": name, "when": "every 1h", "plan": plan });
        let saved = boss.send("POST", "/api/schedules", body).await;
        assert_eq!(saved.status, 200, "{name}: {}", saved.body);
        let ran = boss
            .call("POST", &format!("/api/schedules/{name}/run"))
            .await;
        assert_eq!(ran.status, 200, "{name}: {}", ran.body);
        let row = tokio::time::timeout(wait(), async {
            loop {
                let listed = boss.call("GET", "/api/schedules").await.json();
                let rows = listed["schedules"].as_array().unwrap();
                let row = rows.iter().find(|s| s["name"] == name).unwrap();
                if row["running"] == false && row["last_run_id"].is_string() {
                    return row.clone();
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the run of {name} ends"));
        assert_eq!(row["last_status"], "failed", "{row}");
        let recent = row["recent_runs"].as_array().unwrap();
        assert_eq!(recent.len(), 1, "{row}");
        assert_eq!(recent[0]["status"], "failed", "{row}");
        assert_eq!(recent[0]["id"], row["last_run_id"], "{row}");

        let run = format!("/api/runs/{}", row["last_run_id"].as_str().unwrap());
        let run = boss.call("GET", &run).await.json();
        assert_eq!(run["summary"]["passed"], false, "{run}");
        assert_eq!(run["summary"]["steps_done"], 0, "{run}");
        assert_eq!(run["verdict"], row["last_result"], "{run}");
        let steps = boss.steps().await;
        let step = steps
            .iter()
            .find(|t| t["plan"] == run["summary"]["plan"])
            .unwrap_or_else(|| panic!("no step of {run} in {steps:#?}"));
        assert_eq!(step["status"], "failed", "{step}");
        let detail = task_detail(boss.port, &boss.token, &step["id"]).await;
        assert_eq!(detail["output"], why, "{detail}");
    }
    boss.agent.shutdown().await;
}

#[tokio::test]
async fn schedule_saves_refuse_plan_errors_but_warn_for_an_offline_peer() {
    let rig = PauseRig::new(&[]).await;
    let boss = rig.boss().await;
    boss.agent
        .allow(pause_trust("away", &SecretKey::generate(), false));
    let body = |plan: &str| json!({ "name": "nightly", "when": "every 1h", "plan": plan });
    let unknown = "note @no-such-peer:proofkin Read README.md";
    let error = boss.check(unknown).await;
    let check = boss
        .send(
            "POST",
            "/api/schedule-check",
            json!({"text": unknown, "shown_names": true}),
        )
        .await;
    assert_eq!(check.status, 200, "{}", check.body);
    let refused = boss.send("POST", "/api/schedules", body(unknown)).await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert_eq!(check.json()["error"], refused.json()["error"]);
    assert_eq!(
        refused.json()["error"],
        "step note: no-such-peer is not connected"
    );
    assert_eq!(refused.json()["problems"][0], error[0]);
    let fallback = body("note @no-such-peer or #any Read README.md");
    let refused = boss.send("POST", "/api/schedules", fallback).await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(refused.body.contains("no-such-peer is not connected"));

    // Nothing in it can tell whether a run did its work (#4569): it is saved with that warning,
    // which Schedule… shows before it is saved too, and the check of a plan to run now doesn't.
    let good = "note @worker Read README.md";
    let added = boss.send("POST", "/api/schedules", body(good)).await;
    assert_eq!(added.status, 200, "{}", added.body);
    assert_eq!(added.json()["warnings"], json!([UNJUDGED]));
    assert_eq!(added.json()["schedules"][0]["plan"], good);
    let judged = "note @worker expect=*read* Read README.md";
    for (plan, warnings) in [(good, json!([UNJUDGED])), (judged, json!([]))] {
        let check = json!({ "text": plan, "shown_names": true });
        let check = boss.send("POST", "/api/schedule-check", check).await;
        assert_eq!(check.status, 200, "{}", check.body);
        assert_eq!(check.json()["warnings"], warnings, "{plan}");
        assert_eq!(boss.check(plan).await, Vec::<Value>::new(), "{plan}");
    }

    let path = "/api/schedules/nightly";
    for bad in [
        unknown,
        "note @worker:missing Read README.md",
        "note @worker:data verify=missing Read README.md",
        "note @away skill=missing Read README.md",
    ] {
        let checked = boss.check(bad).await;
        let error = checked.iter().find(|p| p["error"] == true).unwrap();
        let edit = json!({ "plan": bad, "when": "every 2h" });
        let refused = boss.send("PUT", path, edit).await;
        assert_eq!(refused.status, 400, "{bad}: {}", refused.body);
        assert!(
            refused.json()["error"]
                .as_str()
                .unwrap()
                .contains(error["message"].as_str().unwrap()),
            "{}",
            refused.body
        );
    }
    let saved = boss.call("GET", "/api/schedules").await.json();
    assert_eq!(saved["schedules"][0]["plan"], good);
    assert_eq!(saved["schedules"][0]["when"], "every 1h");
    let preview = boss
        .send(
            "POST",
            "/api/schedule-preview",
            json!({"when": "daily 09:00"}),
        )
        .await
        .json();
    let zone = &preview["time_zone"];
    assert_eq!(zone["name"], json!(proofkin::schedule::local_zone_name()));
    assert_eq!(
        zone["offset_seconds"],
        chrono::Local::now().offset().local_minus_utc()
    );
    for answer in [&saved, &added.json()] {
        assert_eq!(answer["time_zone"]["name"], zone["name"]);
        assert_eq!(
            answer["time_zone"]["offset_seconds"],
            zone["offset_seconds"]
        );
    }
    for at in preview["next"].as_array().unwrap() {
        let unix = at.as_i64().unwrap();
        let offset = zone["offsets"][unix.to_string()]
            .as_i64()
            .unwrap_or_else(|| zone["offset_seconds"].as_i64().unwrap());
        assert_eq!((unix + offset).rem_euclid(86400), 9 * 3600);
    }

    let offline = "note @away pin=strict Read README.md";
    assert!(boss.check(offline).await.iter().any(|p| p["error"] == true));
    for edit in [json!({ "plan": offline }), json!({ "when": "every 2h" })] {
        let saved = boss.send("PUT", path, edit).await;
        assert_eq!(saved.status, 200, "{}", saved.body);
        assert_eq!(saved.json()["schedules"][0]["plan"], offline);
        assert_eq!(
            saved.json()["warnings"],
            json!([
                "step note: away isn't connected now: each run waits up to an hour for it.",
                UNJUDGED,
            ])
        );
        assert_eq!(saved.json()["problems"][0]["error"], false);
    }
    let added = boss
        .send(
            "POST",
            "/api/schedules",
            json!({"name": "weekly", "when": "every 7d", "plan": "note @away Read README.md"}),
        )
        .await;
    assert_eq!(added.status, 200, "{}", added.body);
    assert!(
        added
            .body
            .contains("away isn't connected now: each run waits up to an hour for it.")
    );
    boss.agent.shutdown().await;
}

/// Issue #4486: a plan with a sign-off of the owner's is saved only once that is confirmed,
/// whether for a new schedule or a saved one. An edit that keeps the plan needs no
/// confirmation.
#[tokio::test]
async fn a_schedule_that_waits_for_a_person_is_saved_only_once_confirmed() {
    let rig = PauseRig::new(&[]).await;
    let boss = rig.boss().await;
    let plain = "note @worker Read README.md";
    let waiting = format!("{plain}\nconfirm after note approve @me Is it right?");
    let body = |name: &str, plan: &str, confirm: Option<bool>| {
        let mut body = json!({ "name": name, "when": "every 1h", "plan": plan });
        if let Some(confirm) = confirm {
            body["confirm_waits"] = json!(confirm);
        }
        body
    };
    let schedules = async || boss.call("GET", "/api/schedules").await.json()["schedules"].clone();
    let warning = "each run waits for your sign-off in step confirm, and the schedule skips its \
                   slots meanwhile";
    let refused_for_confirm = |refused: &Response| {
        assert_eq!(refused.status, 400, "{}", refused.body);
        let refused = refused.json();
        assert_eq!(
            refused["waits"],
            json!([{ "step": "confirm", "warning": warning }])
        );
        assert!(refused["error"].as_str().unwrap().contains(warning));
        assert!(refused.get("delegated").is_none(), "{refused}");
    };

    for confirm in [None, Some(false)] {
        let refused = boss
            .send("POST", "/api/schedules", body("nightly", &waiting, confirm))
            .await;
        refused_for_confirm(&refused);
        assert_eq!(schedules().await, json!([]));
    }
    // The plan check still runs first.
    let bad = waiting.replace("@worker", "@no-such-peer");
    let refused = boss
        .send("POST", "/api/schedules", body("nightly", &bad, None))
        .await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert_eq!(
        refused.json()["error"],
        "step note: no-such-peer is not connected"
    );
    assert!(refused.json().get("waits").is_none(), "{}", refused.body);

    let saved = boss
        .send(
            "POST",
            "/api/schedules",
            body("nightly", &waiting, Some(true)),
        )
        .await;
    assert_eq!(saved.status, 200, "{}", saved.body);
    assert_eq!(saved.json()["schedules"][0]["plan"], waiting);
    assert!(saved.json().get("waits").is_none(), "{}", saved.body);
    let saved = boss
        .send("POST", "/api/schedules", body("plain", plain, None))
        .await;
    assert_eq!(saved.status, 200, "{}", saved.body);
    assert!(saved.json().get("delegated").is_none(), "{}", saved.body);

    let edit = json!({ "plan": waiting, "when": "every 2h" });
    let refused = boss.send("PUT", "/api/schedules/plain", edit.clone()).await;
    refused_for_confirm(&refused);
    let kept = schedules().await;
    let row = |name: &str| {
        let rows = kept.as_array().unwrap();
        rows.iter().find(|s| s["name"] == name).unwrap().clone()
    };
    assert_eq!(row("plain")["plan"], plain);
    assert_eq!(row("plain")["when"], "every 1h");
    let mut confirmed = edit;
    confirmed["confirm_waits"] = json!(true);
    for (name, edit) in [
        ("plain", confirmed),
        ("nightly", json!({ "when": "every 3h" })),
        ("nightly", json!({ "when": "every 4h", "plan": waiting })),
    ] {
        let path = format!("/api/schedules/{name}");
        let when = edit["when"].clone();
        let saved = boss.send("PUT", &path, edit).await;
        assert_eq!(saved.status, 200, "{name}: {}", saved.body);
        let rows = schedules().await;
        let rows = rows.as_array().unwrap();
        let row = rows.iter().find(|s| s["name"] == name).unwrap();
        assert_eq!(row["when"], when, "{name}");
        assert_eq!(row["plan"], waiting, "{name}");
    }
    boss.agent.shutdown().await;
}

/// Issue #4486: a sign-off that the profile delegates to the boss's model needs no
/// confirmation and is said apart. Someone else's sign-off, an owner merge and a sign-off kept
/// for the owner still need it.
#[tokio::test]
async fn a_schedule_whose_sign_offs_are_delegated_is_saved_without_confirmation() {
    use proofkin::owner_keeps::{DelegateKept, KeepsChange, MergeKept};
    use proofkin::profile::PlanMerge;
    use proofkin::repo_settings::change_keeps;

    let rig = PauseRig::new(&[]).await;
    let profile = Profile::open_in(rig.home.path(), "boss").unwrap();
    let boss = rig.boss_with_profile(profile.clone()).await;
    boss.agent
        .allow(pause_trust("carol", &SecretKey::generate(), false));
    // Set while the agent runs: the profile's settings now decide, not those at its start.
    profile.set_delegate_signoffs(true).unwrap();
    profile.set_plan_merge(PlanMerge::Auto).unwrap();
    let body = |plan: &str| json!({ "name": "nightly", "when": "every 1h", "plan": plan });
    let note = "note @worker Read README.md\nconfirm after note approve @me";
    let delegated = json!([{
        "step": "confirm",
        "warning": "the sign-off in step confirm goes to the boss's model",
    }]);
    let ship = "fix @carol:data Fix it\nship after fix pr @carol:data";

    let refuse = async |plan: &str, step: &str| {
        let refused = boss.send("POST", "/api/schedules", body(plan)).await;
        assert_eq!(refused.status, 400, "{plan}: {}", refused.body);
        let refused = refused.json();
        let waits = refused["waits"].as_array().unwrap();
        assert_eq!(waits.len(), 1, "{plan}: {refused}");
        assert_eq!(waits[0]["step"], step, "{plan}");
        let error = refused["error"].as_str().unwrap();
        assert!(error.contains(&format!("step {step}")), "{plan}: {error}");
        let saved = boss.call("GET", "/api/schedules").await.json();
        assert_eq!(saved["schedules"], json!([]), "{plan}");
        refused
    };
    refuse(&format!("{note} delegate=off Is it right?"), "confirm").await;
    let theirs = note.replace("approve @me", "approve @carol");
    let refused = refuse(&format!("{theirs} Is it right?"), "confirm").await;
    assert!(
        refused["waits"][0]["warning"]
            .as_str()
            .unwrap()
            .contains("carol's sign-off"),
        "{refused}"
    );
    let refused = refuse(&format!("{ship} merge=owner"), "ship").await;
    assert!(refused.get("delegated").is_none(), "{refused}");
    // The delegated sign-off is listed beside the merge that waits.
    let both = format!("{note} Is it right?\n{ship} merge=owner");
    assert_eq!(refuse(&both, "ship").await["delegated"], delegated);
    profile.set_plan_merge(PlanMerge::Owner).unwrap();
    refuse(ship, "ship").await;
    profile.set_plan_merge(PlanMerge::Auto).unwrap();
    // A repository keeps merges and sign-offs with the owner (#4620), and carol, who isn't
    // connected, may share that one. The check that `schedule add` asks for says the same.
    let keep = |merge, delegate| {
        let change = KeepsChange {
            merge: Some(merge),
            delegate: Some(delegate),
        };
        change_keeps(&profile, "github.com/acme/web", change).unwrap();
    };
    keep(MergeKept::Owner, DelegateKept::Off);
    let refused = refuse(ship, "ship").await;
    let check = json!({ "text": ship });
    let check = boss.send("POST", "/api/schedule-check", check).await;
    assert_eq!(check.json()["person_waits"]["waits"], refused["waits"]);
    let signed = "fix @carol:data Fix it\nconfirm after fix approve @me Is it right?";
    let refused = refuse(signed, "confirm").await;
    assert!(refused.get("delegated").is_none(), "{refused}");
    keep(MergeKept::Default, DelegateKept::Default);

    let plan = format!("{note} Is it right?\n{ship}");
    let saved = boss.send("POST", "/api/schedules", body(&plan)).await;
    assert_eq!(saved.status, 200, "{}", saved.body);
    let saved = saved.json();
    assert_eq!(saved["schedules"][0]["plan"], plan);
    assert_eq!(saved["delegated"], delegated);
    assert!(saved.get("waits").is_none(), "{saved}");

    // An edit of its time alone says nothing of the plan it keeps.
    let edit = json!({ "when": "every 2h" });
    let edited = boss.send("PUT", "/api/schedules/nightly", edit).await;
    assert_eq!(edited.status, 200, "{}", edited.body);
    assert!(edited.json().get("delegated").is_none(), "{}", edited.body);
    boss.agent.shutdown().await;
}

/// Issue #4486: `schedule add` says which steps wait for a person and refuses without
/// `--confirm-waits`. A plan whose only sign-off is delegated is added without it.
#[tokio::test]
async fn schedule_add_refuses_a_plan_that_waits_for_a_person_without_confirm_waits() {
    use proofkin::schedule::ScheduleStore;

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(&home.path().join("profiles"), "boss").unwrap();
    profile
        .update_trust(|trust| {
            trust.allow(pause_trust("worker", &SecretKey::generate(), false));
            Ok(())
        })
        .unwrap();
    let file = home.path().join("nightly.plan");
    let plan = "note @worker Read README.md\nconfirm after note approve @me Is it right?";
    std::fs::write(&file, plan).unwrap();
    let add = async |name: &str, flags: &[&str], success: bool| {
        let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
            .env("PROOFKIN_HOME", home.path())
            .env("PROOFKIN_SECRET_STORE", "file")
            .args(["schedule", "add", name, "--profile", "boss"])
            .args(["--when", "every 1h", "--plan"])
            .arg(&file)
            .args(flags)
            .output()
            .await
            .unwrap();
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.success(), success, "{name}: {stderr}");
        let saved = ScheduleStore::load(&profile.schedules_path()).unwrap();
        assert_eq!(saved.get(name).is_some(), success, "{name}");
        stderr
    };
    let warning = "Warning: each run waits for your sign-off in step confirm, and the schedule \
                   skips its slots meanwhile";
    let refused = add("nightly", &[], false).await;
    assert!(refused.contains(warning), "{refused}");
    assert!(refused.contains("--confirm-waits"), "{refused}");
    let added = add("nightly", &["--confirm-waits"], true).await;
    assert!(added.contains(warning), "{added}");

    profile.set_delegate_signoffs(true).unwrap();
    let added = add("delegated", &[], true).await;
    assert!(
        added.contains("Warning: the sign-off in step confirm goes to the boss's model"),
        "{added}"
    );
    assert!(!added.contains("each run waits for your"), "{added}");

    // Kept by a repository (#4620), which may be the one of the folder its peer shares.
    let change = proofkin::owner_keeps::KeepsChange {
        delegate: Some(proofkin::owner_keeps::DelegateKept::Off),
        ..Default::default()
    };
    proofkin::repo_settings::change_keeps(&profile, "github.com/acme/web", change).unwrap();
    std::fs::write(&file, plan.replace("@worker", "@worker:app")).unwrap();
    let refused = add("kept", &[], false).await;
    assert!(refused.contains(warning), "{refused}");
    assert!(!refused.contains("the boss's model"), "{refused}");
}

#[tokio::test]
async fn preview_and_save_keep_an_hourly_schedules_slots_after_a_skip() {
    use proofkin::schedule::{ScheduleStore, SkippedRun};

    let rig = PauseRig::new(&[]).await;
    let profile = Profile::open_in(&rig.home.path().join("profiles"), "boss").unwrap();
    let boss = rig.boss_with_profile(profile.clone()).await;
    let add = json!({"name":"hourly", "when":"every 60m", "plan":"note @worker Read README.md"});
    let added = boss.send("POST", "/api/schedules", add).await;
    assert_eq!(added.status, 200, "{}", added.body);
    let skipped = chrono::Local::now().timestamp() - 1800;
    ScheduleStore::update(&profile.schedules_path(), |store| {
        let s = store.get_mut("hourly").unwrap();
        s.created_unix = skipped - 7200;
        s.last_run_unix = Some(skipped - 3600);
        s.anchor_unix = Some(skipped);
        s.last_skip = Some(SkippedRun {
            due_unix: skipped,
            reason: "the run before was still going".into(),
        });
        Ok(())
    })
    .unwrap();
    let preview = boss
        .send(
            "POST",
            "/api/schedule-preview",
            json!({"editing": "hourly", "when": "every 1h"}),
        )
        .await
        .json();
    assert_eq!(
        preview["next"],
        json!([skipped + 3600, skipped + 7200, skipped + 10800])
    );
    let edit = json!({"when":"every 1h", "plan":"note @worker Read the first heading"});
    let saved = boss.send("PUT", "/api/schedules/hourly", edit).await;
    assert_eq!(saved.status, 200, "{}", saved.body);
    let saved = saved.json();
    let row = &saved["schedules"][0];
    assert_eq!(row["next_runs"], preview["next"]);
    assert_eq!(row["last_skip"]["due_unix"], skipped);
    assert_eq!(row["plan"], "note @worker Read the first heading");

    // A shell can override TZ without changing the running agent's zone.
    let zone = &saved["time_zone"];
    let other = if zone["offset_seconds"] == 0 {
        "Asia/Tokyo"
    } else {
        "UTC"
    };
    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
        .args(["schedule", "list", "--profile", "boss"])
        .env("PROOFKIN_HOME", rig.home.path())
        .env("PROOFKIN_SECRET_STORE", "file")
        .env("TZ", other)
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let list = String::from_utf8(out.stdout).unwrap();
    let name = zone["name"].as_str().unwrap_or("local");
    assert!(
        list.contains(&format!("Agent time: {name} (now UTC")),
        "{list}"
    );
    let local = |unix| {
        chrono::DateTime::from_timestamp(unix, 0)
            .unwrap()
            .with_timezone(&chrono::Local)
            .format("%a %Y-%m-%d %H:%M UTC%:z")
            .to_string()
    };
    assert!(
        list.contains(&format!("next: {}", local(skipped + 3600))),
        "{list}"
    );
    assert!(
        list.contains(&format!(
            "Skipped {}: the run before was still going",
            local(skipped)
        )),
        "{list}"
    );
    boss.agent.shutdown().await;
}

#[tokio::test]
async fn schedule_add_checks_the_saved_allowlist_and_the_running_agents_folders() {
    use proofkin::schedule::ScheduleStore;

    let rig = PauseRig::new(&[]).await;
    let profile = Profile::open_in(&rig.home.path().join("profiles"), "boss").unwrap();
    profile
        .update_trust(|trust| {
            trust.allow(pause_trust("worker", &rig.worker_key, false));
            Ok(())
        })
        .unwrap();
    let saved = || ScheduleStore::load(&profile.schedules_path()).unwrap();
    let add = async |text: &str, success: bool| {
        let file = rig.home.path().join("nightly.plan");
        std::fs::write(&file, text).unwrap();
        let other = if chrono::Local::now().offset().local_minus_utc() == 0 {
            "Asia/Tokyo"
        } else {
            "UTC"
        };
        let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
            .env("PROOFKIN_HOME", rig.home.path())
            .env("PROOFKIN_SECRET_STORE", "file")
            .env("TZ", other)
            .args([
                "schedule",
                "add",
                "nightly",
                "--profile",
                "boss",
                "--when",
                "every 1h",
                "--plan",
            ])
            .arg(file)
            .output()
            .await
            .unwrap();
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.success(), success, "{text}: {stderr}");
        (String::from_utf8(out.stdout).unwrap(), stderr)
    };
    let unknown = "note @no-such-peer Read README.md";
    let (_, refused) = add(unknown, false).await;
    assert!(
        refused.contains("step note: no-such-peer is not connected"),
        "{refused}"
    );
    assert!(saved().schedules.is_empty());
    let offline = "note @worker pin=strict Read README.md";
    let (_, warning) = add(offline, true).await;
    assert!(
        warning.contains("worker isn't connected now: each run waits up to an hour for it."),
        "{warning}"
    );
    let unjudged = format!("Warning: {UNJUDGED}");
    assert!(warning.contains(&unjudged), "{warning}");
    assert_eq!(saved().get("nightly").unwrap().plan, offline);

    let boss = rig.boss_with_profile(profile.clone()).await;
    let (_, live) = add(unknown, false).await;
    assert!(
        live.contains("step note: no-such-peer is not connected"),
        "{live}"
    );
    let (_, refused) = add("note @worker:missing Read README.md", false).await;
    assert!(
        refused.contains("worker shares no folder 'missing'"),
        "{refused}"
    );
    assert_eq!(saved().get("nightly").unwrap().plan, offline);
    let good = "note @worker:data Read README.md";
    let (stdout, stderr) = add(good, true).await;
    assert!(!stderr.contains("isn't connected"), "{stderr}");
    assert!(stderr.contains(&unjudged), "{stderr}");
    assert_eq!(saved().get("nightly").unwrap().plan, good);
    let next = saved().get("nightly").unwrap().next_run().unwrap();
    assert!(
        stdout.contains(&next.format("%a %Y-%m-%d %H:%M UTC%:z").to_string()),
        "{stdout}"
    );
    boss.agent.shutdown().await;
}

/// An agent of an older release has no schedule check: `schedule add` checks against the saved
/// profile instead, and the schedule counts from after the check, not before.
#[tokio::test]
async fn schedule_add_checks_the_saved_profile_when_the_running_agent_is_older() {
    use std::sync::atomic::AtomicI64;

    use axum::http::StatusCode;
    use axum::routing::{get, post};
    use proofkin::schedule::ScheduleStore;

    let rig = PauseRig::new(&[]).await;
    let profile = Profile::open_in(&rig.home.path().join("profiles"), "boss").unwrap();
    profile
        .update_trust(|trust| {
            trust.allow(pause_trust("worker", &rig.worker_key, false));
            Ok(())
        })
        .unwrap();
    let answered = Arc::new(AtomicI64::new(0));
    let at = answered.clone();
    let check = move || async move {
        tokio::time::sleep(Duration::from_millis(1100)).await;
        at.store(Utc::now().timestamp(), Ordering::SeqCst);
        StatusCode::NOT_FOUND
    };
    let app = axum::Router::new()
        .route("/api/state", get(|| async { "{}" }))
        .route("/api/schedule-check", post(check));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let link = format!(
        "http://{}/#t={}",
        listener.local_addr().unwrap(),
        "a".repeat(32)
    );
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    std::fs::write(profile.ui_link_path(), link).unwrap();

    let file = rig.home.path().join("nightly.plan");
    std::fs::write(&file, "note @worker pin=strict Read README.md").unwrap();
    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
        .env("PROOFKIN_HOME", rig.home.path())
        .env("PROOFKIN_SECRET_STORE", "file")
        .args(["schedule", "add", "nightly", "--profile", "boss"])
        .args(["--when", "every 1h", "--plan"])
        .arg(file)
        .output()
        .await
        .unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "{stderr}");
    assert!(
        stderr.contains("worker isn't connected now: each run waits up to an hour for it."),
        "{stderr}"
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("in this shell's time zone"), "{stdout}");
    let answered = answered.load(Ordering::SeqCst);
    assert!(answered > 0, "the running agent was asked first");
    let saved = ScheduleStore::load(&profile.schedules_path()).unwrap();
    assert!(saved.get("nightly").unwrap().created_unix >= answered);
}

#[tokio::test]
async fn identical_schedules_link_only_to_their_own_live_plans_on_a_tick_and_run_now() {
    use proofkin::schedule::{Schedule, ScheduleStore};

    let rig = PauseRig::new(&["check"]).await;
    let boss = rig.boss().await;
    let profile = Profile::open_in(rig.home.path(), "boss").unwrap();
    let path = profile.schedules_path();
    let schedule = |name| Schedule::new(name, "every 1h", "check @worker check", "test").unwrap();
    let mut due = schedule("automatic");
    due.created_unix -= 3600;
    ScheduleStore::update(&path, |store| {
        store.add(due);
        store.add(schedule("manual"));
        Ok(())
    })
    .unwrap();
    rig.until_started("check", 1).await;
    let automatic = rig.kept().pop().unwrap();
    assert_eq!(automatic["schedule"]["name"], "automatic");
    let ran = boss.call("POST", "/api/schedules/manual/run").await;
    assert_eq!(ran.status, 200, "{}", ran.body);
    let manual = rig
        .kept()
        .into_iter()
        .find(|run| run["schedule"]["name"] == "manual")
        .unwrap();
    assert_ne!(automatic["plan"], manual["plan"]);
    let steps = boss.steps().await;
    let listed = ran.json();
    for run in [&automatic, &manual] {
        let row = listed["schedules"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == run["schedule"]["name"])
            .unwrap();
        assert_eq!(row["running"], true);
        assert_eq!(row["live_plan_id"], run["plan"], "{row}");
        assert!(steps.iter().any(|t| t["plan"] == run["plan"]));
        assert!(row["last_run_id"].is_null());
    }

    // The old automatic plan is still live. Neither a replacement nor a running
    // schedule without its reservation can identify a plan by name, text or time.
    ScheduleStore::update(&path, |store| {
        let mut replacement = schedule("automatic");
        replacement.created_unix = store.get("automatic").unwrap().created_unix;
        replacement.set_enabled(false);
        store.add(replacement);
        store.get_mut("manual").unwrap().active_run_id = None;
        Ok(())
    })
    .unwrap();
    let listed = boss.call("GET", "/api/schedules").await.json();
    let rows = listed["schedules"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert_eq!(row["running"], row["name"] == "manual", "{row}");
        assert_eq!(row.get("live_plan_id"), Some(&Value::Null), "{row}");
    }
    // Even while the old plan runs, the replacement's Run now has its own link.
    let ran = boss.call("POST", "/api/schedules/automatic/run").await;
    assert_eq!(ran.status, 200, "{}", ran.body);
    let listed = ran.json();
    let replacement = listed["schedules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "automatic")
        .unwrap();
    let plan = replacement["live_plan_id"].as_u64().unwrap();
    assert_ne!(automatic["plan"], plan);
    assert_ne!(manual["plan"], plan);
    assert!(boss.steps().await.iter().any(|t| t["plan"] == plan));
    rig.open("check", 3);
    boss.until("all three plans end", |steps| {
        steps.len() == 3 && steps.iter().all(|t| t["status"] == "done")
    })
    .await;
    boss.agent.shutdown().await;
}

#[tokio::test]
async fn a_scheduled_run_that_proved_nothing_is_listed_as_unverified_and_a_proven_one_as_passed() {
    let rig = PauseRig::new(&[]).await;
    let boss = rig.boss().await;
    for (name, plan) in [
        ("claimless", "check @worker check"),
        (
            "proven",
            "claim: C-1 The brief is reviewed\nreview approve @me claims=C-1 Accept the brief",
        ),
    ] {
        let body = json!({ "name": name, "when": "every 1h", "plan": plan, "confirm_waits": true });
        let added = boss.send("POST", "/api/schedules", body).await;
        assert_eq!(added.status, 200, "{}", added.body);
        let path = format!("/api/schedules/{name}/run");
        let ran = boss.call("POST", &path).await;
        assert_eq!(ran.status, 200, "{}", ran.body);
    }
    let rows = tokio::time::timeout(wait(), async {
        loop {
            let state = boss.call("GET", "/api/state").await.json();
            if let Some(approval) = state["approvals"].as_array().and_then(|a| a.first()) {
                let path = format!("/api/approvals/{}", approval["id"]);
                let yes = json!({ "approved": true, "note": "checked" });
                boss.send("POST", &path, yes).await;
            }
            let listed = boss.call("GET", "/api/schedules").await.json();
            let rows = listed["schedules"].as_array().unwrap().clone();
            if rows
                .iter()
                .all(|s| s["running"] == false && s["last_run_id"].is_string())
            {
                return rows;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("both scheduled runs end");
    for (name, status, verdict) in [
        ("claimless", "unverified", "NO CLAIMS: 1/1 steps done"),
        ("proven", "passed", "PASS: 1/1 claims proven"),
    ] {
        let row = rows.iter().find(|s| s["name"] == name).unwrap();
        assert_eq!(row["last_status"], status, "{row}");
        let recent = row["recent_runs"].as_array().unwrap();
        assert_eq!(recent.len(), 1, "{row}");
        assert_eq!(recent[0]["id"], row["last_run_id"], "{row}");
        assert_eq!(recent[0]["status"], status, "{row}");
        let last = row["last_result"].as_str().unwrap();
        assert!(last.starts_with(verdict), "{row}");
    }
    boss.agent.shutdown().await;
}

#[tokio::test]
async fn a_scheduled_checkpoint_before_the_first_task_save_restores_the_linked_card() {
    use proofkin::schedule::{Schedule, ScheduleLink, ScheduleStore};

    let rig = PauseRig::new(&["check"]).await;
    let profile = Profile::open_in(rig.home.path(), "boss").unwrap();
    let mut schedule = Schedule::new("daily", "every 1h", "check @worker check", "test").unwrap();
    let started = schedule.created_unix;
    schedule.last_run_unix = Some(started);
    schedule.active_run_id = Some("run-daily".into());
    schedule.last_result = Some("running".into());
    let checkpoint = json!({
        "plan": 41, "run_id": "run-daily", "started": started, "text": schedule.plan,
        "via": "Schedule", "schedule": ScheduleLink::of(&schedule), "steps": { "check": 42 }
    });
    ScheduleStore::update(&profile.schedules_path(), |store| {
        store.add(schedule);
        Ok(())
    })
    .unwrap();
    let dir = profile.runs_in_progress_dir();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("41.json"), checkpoint.to_string()).unwrap();
    assert!(!profile.tasks_path().exists());

    let boss = rig.boss().await;
    let listed = boss.call("GET", "/api/schedules").await.json();
    let row = &listed["schedules"][0];
    assert_eq!(row["live_plan_id"], 41);
    assert_eq!(row["last_run_unix"], started);
    let steps = boss.steps().await;
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0]["plan"], row["live_plan_id"]);
    assert_eq!(steps[0]["id"], 42);
    assert_eq!(steps[0]["via"], "Schedule");
    rig.open("check", 1);
    boss.until("the recovered step ends", |steps| {
        steps[0]["status"] == "done"
    })
    .await;
    boss.agent.shutdown().await;
}

/// A scheduled plan run that goes on after its boss restarts stays its schedule's: Tasks and
/// Schedules show the same run going on, Run now says it is already running, and a tick that
/// finds the schedule due again starts nothing (its worker runs the step once, and the plan and
/// run stay the same). When the step ends, the schedule records the run's verdict and links to
/// its evidence run, then starts again as usual. A finished run's leftover checkpoint with the
/// same schedule and start second can neither take over nor record its result on the schedule.
#[tokio::test]
async fn a_scheduled_run_goes_on_after_its_boss_restarts_and_stays_its_schedules() {
    use proofkin::schedule::{Schedule, ScheduleStore};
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
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let worked = Arc::new(Gated {
        gates: [("check".to_owned(), gate.clone())].into(),
        started: Default::default(),
        ended: Default::default(),
        stopped: Default::default(),
    });
    let mut worker = AgentConfig::new("worker", worker_key.clone());
    worker.network = Network::Local;
    worker.bind = Some("127.0.0.1:0".parse().unwrap());
    worker.trust.allow(trust("boss", &boss_key, true));
    worker.executor = Some(worked.clone());
    worker.shares = ShareStore::with_data(home.path().join("data"));
    let (worker, _we) = Agent::bind(worker).await.unwrap();

    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let in_progress = profile.runs_in_progress_dir();
    let schedules = profile.schedules_path();
    // The boss, and the same boss again after a restart (its key and profile).
    let start_boss = || {
        let (key, home, worker_key, worker) = (
            boss_key.clone(),
            home.path().to_owned(),
            worker_key.clone(),
            worker.clone(),
        );
        async move {
            let profile = Profile::open_in(&home, "boss").unwrap();
            let mut config = AgentConfig::new("boss", key);
            config.network = Network::Local;
            config.bind = Some("127.0.0.1:0".parse().unwrap());
            config.trust.allow(trust("worker", &worker_key, false));
            config.task_ids = Some(profile.task_ids_path());
            config.task_grace = Duration::from_secs(3600);
            let (boss, events) = Agent::bind(config).await.unwrap();
            let info = UiInfo {
                profile,
                network: Network::Local,
                serving: false,
                access: Access::ReadOnly,
                workspace: home.clone(),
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
            boss.connect(worker.addr()).await.unwrap();
            tokio::time::timeout(wait(), async {
                while boss.peers().is_empty() {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("the worker connects");
            let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
            let (port, token) = rest.split_once("/#t=").unwrap();
            (boss, port.parse::<u16>().unwrap(), token.to_owned())
        }
    };
    let call = |port: u16, token: String, method: &'static str, path: String| async move {
        let host = format!("127.0.0.1:{port}");
        request(port, method, &path, &host, Some(&token), None).await
    };
    let listed = |port: u16, token: String, name: &'static str| async move {
        let all = call(port, token, "GET", "/api/schedules".into())
            .await
            .json();
        all["schedules"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == name)
            .cloned()
            .unwrap_or_else(|| panic!("no schedule {name}: {all}"))
    };
    let checks = |state: &Value| -> Vec<Value> {
        state["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| t["step"] == "check")
            .cloned()
            .collect()
    };
    let kept = || {
        std::fs::read_dir(&in_progress)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| std::fs::read(e.path()).ok().map(|b| (e.path(), b)))
            .filter_map(|(p, b)| Some((p, serde_json::from_slice::<Value>(&b).ok()?)))
            .collect::<Vec<_>>()
    };
    let ran_checks = || {
        let started = worked.started.lock().unwrap();
        started.iter().filter(|p| *p == "check").count()
    };

    let (boss, port, token) = start_boss().await;
    let host = format!("127.0.0.1:{port}");
    let body = json!({ "name": "nightly", "when": "every 1h", "plan": "check @worker check" });
    let added = request(
        port,
        "POST",
        "/api/schedules",
        &host,
        Some(&token),
        Some(&body.to_string()),
    )
    .await;
    assert_eq!(added.status, 200, "{}", added.body);
    let ran = call(
        port,
        token.clone(),
        "POST",
        "/api/schedules/nightly/run".into(),
    )
    .await;
    assert_eq!(ran.status, 200, "{}", ran.body);
    tokio::time::timeout(wait(), async {
        while ran_checks() == 0 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the scheduled step started on the worker");
    let (checkpoint, file) = kept().pop().expect("the run is kept while it goes");
    let run_id = file["run_id"].as_str().unwrap().to_owned();
    let plan = file["plan"].as_u64().unwrap();
    assert_eq!(file["via"], "Schedule", "{file}");
    assert_eq!(file["schedule"]["name"], "nightly", "{file}");
    let row = listed(port, token.clone(), "nightly").await;
    assert_eq!(row["live_plan_id"], plan);
    assert_eq!(row["last_run_unix"], file["schedule"]["run_unix"]);
    let store = ScheduleStore::load(&schedules).unwrap();
    let nightly = store.get("nightly").unwrap();
    assert_eq!(nightly.active_run_id.as_deref(), Some(run_id.as_str()));
    assert_eq!(nightly.last_run_id, None);
    let before = call(port, token.clone(), "GET", "/api/state".into())
        .await
        .json();
    let task = checks(&before).pop().expect("the step shows on Tasks");
    assert_eq!(
        (task["plan"].as_u64(), &task["via"]),
        (Some(plan), &json!("Schedule"))
    );
    let task_id = task["id"].as_u64().unwrap();

    // The boss stops while the step runs. Give both checkpoints the same fixed start second.
    boss.shutdown().await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let last_run_unix = 1_700_000_000;
    let created_unix = last_run_unix - 3600;
    ScheduleStore::update(&schedules, |store| {
        let nightly = store.get_mut("nightly").unwrap();
        assert_eq!(
            nightly.last_result.as_deref(),
            Some("running"),
            "{nightly:?}"
        );
        nightly.created_unix = created_unix;
        // Keep the next hourly boundary well past the tick that skips the overdue slots.
        nightly.anchor_unix = Some(nightly.last_run_unix.unwrap() - 2 * 3600);
        nightly.last_run_unix = Some(last_run_unix);
        // A schedule that is due too and can't start (no such peer): a tick records it.
        let mut probe = Schedule::new("probe", "every 1h", "probe @nobody probe", "test").unwrap();
        probe.created_unix = created_unix;
        store.add(probe);
        Ok(())
    })
    .unwrap();
    let (_, mut file) = kept().pop().unwrap();
    assert_eq!(file["run_id"], run_id.as_str(), "the same run is kept");
    file["started"] = json!(last_run_unix);
    file["schedule"]["created_unix"] = json!(created_unix);
    file["schedule"]["run_unix"] = json!(last_run_unix);
    std::fs::write(&checkpoint, file.to_string()).unwrap();
    let stale_plan = task_id + 1;
    let stale = json!({
        "plan": stale_plan, "run_id": "run-a", "started": last_run_unix,
        "text": file["text"], "via": "Schedule", "schedule": file["schedule"],
        "steps": { "check": stale_plan + 1 },
        "finished": { "check": { "status": "skipped", "reason": "earlier run stopped" } }
    });
    let stale_path = in_progress.join(format!("{stale_plan}.json"));
    std::fs::write(&stale_path, stale.to_string()).unwrap();

    let (boss, port, token) = start_boss().await;
    let now = call(port, token.clone(), "GET", "/api/state".into())
        .await
        .json();
    let feed = now["feed"].to_string();
    assert!(
        feed.contains(&format!("Plan run {run_id} goes on after the restart")),
        "{feed}"
    );
    assert!(
        feed.contains("Plan run run-a went on after the restart, but isn't recorded on schedule"),
        "{feed}"
    );
    let task = checks(&now).pop().expect("the step still shows on Tasks");
    assert_eq!(task["id"].as_u64(), Some(task_id));
    assert_eq!(
        (task["plan"].as_u64(), &task["via"]),
        (Some(plan), &json!("Schedule"))
    );
    assert_ne!(task["status"], "cancelled", "{task}");
    let nightly = listed(port, token.clone(), "nightly").await;
    assert_eq!(nightly["live_plan_id"], plan);
    assert_eq!(nightly["last_run_unix"], last_run_unix);
    assert_eq!(
        (&nightly["running"], &nightly["last_status"]),
        (&json!(true), &json!("running")),
        "{nightly}"
    );
    let again = call(
        port,
        token.clone(),
        "POST",
        "/api/schedules/nightly/run".into(),
    )
    .await;
    assert_eq!(again.status, 400, "{}", again.body);
    assert!(again.body.contains("already running"), "{}", again.body);

    // Wait for the stale run to try recording its result as well as the first due tick.
    let (p, t) = (port, token.clone());
    let probe = tokio::time::timeout(wait(), async {
        loop {
            let probe = listed(p, t.clone(), "probe").await;
            if probe["last_result"].is_string() && !stale_path.exists() {
                return probe;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await
    .expect("the stale run finished and a tick ran the due schedules");
    assert!(
        probe["last_result"]
            .as_str()
            .unwrap()
            .starts_with("not run yet"),
        "{probe}"
    );
    let nightly = listed(port, token.clone(), "nightly").await;
    assert_eq!(nightly["running"], true, "{nightly}");
    assert_eq!(nightly["last_result"], "running", "{nightly}");
    assert!(nightly["last_run_id"].is_null(), "{nightly}");
    let store = ScheduleStore::load(&schedules).unwrap();
    let active = store.get("nightly").unwrap().active_run_id.as_deref();
    assert_eq!(active, Some(run_id.as_str()));
    assert_eq!(nightly["last_run_unix"], last_run_unix, "not started again");
    let skipped = nightly["last_skip"].clone();
    assert_eq!(skipped["reason"], "the run before was still going");
    assert_eq!(nightly["live_plan_id"], plan, "a skip keeps the live plan");
    assert_eq!(
        skipped["due_unix"],
        nightly["next_unix"].as_i64().unwrap() - 3600
    );
    let now = call(port, token.clone(), "GET", "/api/state".into())
        .await
        .json();
    assert_eq!(checks(&now).len(), 1, "{now}");
    assert!(
        !now["feed"]
            .to_string()
            .contains("Scheduled plan 'nightly' started"),
        "{}",
        now["feed"]
    );
    let files = kept();
    assert_eq!(files.len(), 1, "one run is kept");
    assert_eq!(
        (files[0].1["run_id"].as_str(), files[0].1["plan"].as_u64()),
        (Some(run_id.as_str()), Some(plan))
    );
    assert_eq!(ran_checks(), 1, "the worker ran the step once");

    // The step ends: the schedule records the run's verdict and links to its evidence run.
    gate.add_permits(1);
    let (p, t) = (port, token.clone());
    let nightly = tokio::time::timeout(wait(), async {
        loop {
            let nightly = listed(p, t.clone(), "nightly").await;
            if nightly["running"] == false && nightly["last_result"] != "running" {
                return nightly;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the scheduled run ended");
    let verdict = nightly["last_result"].as_str().unwrap();
    assert!(verdict.contains("1/1 steps done"), "{nightly}");
    assert_eq!(nightly.get("live_plan_id"), Some(&Value::Null));
    assert_eq!(nightly["last_run_id"], run_id.as_str(), "{nightly}");
    let store = ScheduleStore::load(&schedules).unwrap();
    assert_eq!(store.get("nightly").unwrap().active_run_id, None);
    assert_eq!(nightly["last_run_unix"], last_run_unix);
    assert_eq!(nightly["last_skip"], skipped, "the verdict keeps the skip");
    let detail = call(port, token.clone(), "GET", format!("/api/runs/{run_id}")).await;
    assert_eq!(detail.status, 200, "{}", detail.body);
    assert_eq!(detail.json()["verdict"], verdict);
    let runs = call(port, token.clone(), "GET", "/api/runs".into())
        .await
        .json();
    let runs = runs["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 2, "each run saved once: {runs:?}");
    assert!(runs.iter().any(|run| run["id"] == "run-a"));
    assert!(runs.iter().any(|run| run["id"] == run_id.as_str()));
    assert_eq!(ran_checks(), 1);
    assert!(kept().is_empty(), "nothing kept once it ended");

    // Free again, the schedule starts as usual.
    gate.add_permits(1);
    let next = call(
        port,
        token.clone(),
        "POST",
        "/api/schedules/nightly/run".into(),
    )
    .await;
    assert_eq!(next.status, 200, "{}", next.body);
    let (p, t) = (port, token.clone());
    let nightly = tokio::time::timeout(wait(), async {
        loop {
            let nightly = listed(p, t.clone(), "nightly").await;
            if nightly["last_run_id"].is_string() && nightly["last_run_id"] != run_id.as_str() {
                return nightly;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the next scheduled run ended");
    assert!(
        nightly["last_result"]
            .as_str()
            .unwrap()
            .contains("1/1 steps done"),
        "{nightly}"
    );
    assert!(nightly["last_run_unix"].as_i64().unwrap() > last_run_unix);
    assert_eq!(ran_checks(), 2);
    boss.shutdown().await;
}

#[test]
fn schedules_show_agent_time_and_explain_skipped_slots_without_losing_the_run() {
    plan_editor_case("tests/schedules.test.cjs", "times");
}

#[test]
fn schedules_without_claims_show_and_filter_by_failed_or_passed_steps() {
    plan_editor_case("tests/schedules.test.cjs", "claimless");
}

/// Issue #4569: a scheduled run that ended done with no claims shows as "done · nothing proven",
/// apart from a passed and a failed run by its words and icon as well as its color.
#[test]
fn a_scheduled_run_that_proved_nothing_shows_apart_from_passed_and_failed_runs() {
    plan_editor_case("tests/schedules.test.cjs", "unverified");
}

#[test]
fn running_schedules_show_agent_start_time_and_link_only_to_their_own_live_plan() {
    plan_editor_case("tests/schedules.test.cjs", "live");
}

#[test]
fn schedule_actions_keep_focus_on_the_toggle_or_the_next_card_or_heading() {
    plan_editor_case("tests/schedules.test.cjs", "focus");
}

#[test]
fn the_schedule_dialog_names_its_fields_and_focuses_and_describes_invalid_input() {
    plan_editor_case("tests/schedules.test.cjs", "fields");
}

#[test]
fn the_schedule_dialog_keeps_refused_edits_and_shows_warnings_on_save() {
    plan_editor_case("tests/schedules.test.cjs", "check");
}

#[test]
fn a_plan_that_waits_for_a_person_is_scheduled_only_once_its_warning_is_confirmed() {
    plan_editor_case("tests/schedules.test.cjs", "waits");
}

#[test]
fn a_plan_whose_sign_off_is_delegated_is_scheduled_at_once_with_its_warning() {
    plan_editor_case("tests/schedules.test.cjs", "delegated");
}

#[test]
fn a_draft_started_from_the_schedule_dialog_says_it_is_for_a_schedule() {
    plan_editor_case("tests/schedules.test.cjs", "draft");
}

#[test]
fn the_schedules_panel_says_how_runs_resume_and_who_answers_sign_offs_linked_to_each_setting() {
    plan_editor_case("tests/schedules.test.cjs", "settings");
}

/// Following each link of the Schedules panel opens Settings with its card scrolled into view,
/// its heading focused and only it marked; Back shows the main page again with the focus on the
/// link followed, or on the gear when that link no longer shows or didn't open Settings.
#[test]
fn each_schedules_link_opens_its_settings_card_and_back_returns_to_schedules() {
    plan_editor_case("tests/schedules.test.cjs", "links");
}

/// Issue #4019: live schedule refreshes and actions on the whole page, with held replies.
#[test]
fn live_schedule_reads_coalesce_and_late_replies_preserve_pauses_and_finished_runs() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/schedules-refresh.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the web UI's schedule refresh tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
}
