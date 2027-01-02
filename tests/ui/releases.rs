// The tests of releases: releasing automatically, pausing and resuming, protected repositories,
// release notes, and the release cards.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

#[test]
fn release_cards_time_each_stage_and_needs_you_opens_the_held_release() {
    needs_you_cases("releases");
}

/// Runs one section of a release card's cases (tests/release_card.test.cjs, #4743) in node.
fn release_card_cases(section: &str) {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/release_card.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the release card's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #4743: a release's card tells one being fixed from one paused by hand and one that
/// needs its owner, with what failed, what fixes it, what it waits for and what was tried, and
/// names the version that replaces it or that it replaces. Pause and Resume show only where the
/// agent takes them.
#[test]
fn a_release_card_tells_being_fixed_from_paused_by_hand_and_needs_you() {
    release_card_cases("states");
}

/// Issue #4743: Pause and Resume send one request, stay busy across live updates, keep the
/// focus on the card, and show an error on the card that was acted on.
#[test]
fn a_release_cards_pause_and_resume_send_once_and_show_their_error_on_the_card() {
    release_card_cases("buttons");
}

/// Issue #4743: resuming a release whose fix isn't in asks first. Cancel sends nothing; the
/// action sends the token of what was shown, and asks again if what failed changed meanwhile.
#[test]
fn resuming_a_release_without_its_fix_asks_first_and_cancel_sends_nothing() {
    release_card_cases("resume");
}

fn release_fixture() -> TrackerFixture {
    use proofkin::github::{Repo, RepoStore};

    let fixture = TrackerFixture::new();
    RepoStore {
        repos: ["app", "web"]
            .into_iter()
            .map(|name| Repo {
                name: name.into(),
                slug: format!("acme/{name}"),
                host: "github.com".into(),
                path: fixture.home.path().join(name),
                branch: "main".into(),
            })
            .collect(),
    }
    .save(&fixture.profile.repos_path())
    .unwrap();
    fixture
}

async fn release_auto(fixture: &TrackerFixture, args: &[&str]) -> Value {
    let out = fixture
        .command(&["release", "auto", "--repo", "acme/app", "--profile", "boss"])
        .args(args)
        .arg("--json")
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

/// `settings` as the command and the web UI show them for a repository that isn't protected.
fn unprotected(mut settings: Value) -> Value {
    settings["protected"] = json!(false);
    settings["protected_allowed"] = json!(false);
    settings["protected_by"] = Value::Null;
    settings["protected_at"] = Value::Null;
    settings
}

#[tokio::test]
async fn release_auto_parses_one_trigger_and_keeps_other_settings_across_invocations() {
    let fixture = release_fixture();
    let defaults = unprotected(json!({"enabled": false, "trigger": "after-set", "workflows": []}));
    assert_eq!(release_auto(&fixture, &[]).await, defaults);
    let configured = release_auto(
        &fixture,
        &[
            "--after",
            "5",
            "--workflow",
            "ci",
            "--workflow",
            "Windows CI",
        ],
    )
    .await;
    assert_eq!(
        configured,
        unprotected(
            json!({"enabled": false, "trigger": {"after": 5}, "workflows": ["ci", "Windows CI"]})
        )
    );
    let mut enabled = configured.clone();
    enabled["enabled"] = json!(true);
    assert_eq!(release_auto(&fixture, &["on"]).await, enabled);
    assert_eq!(release_auto(&fixture, &["show"]).await, enabled);
    for args in [
        &["--after", "0"][..],
        &["--after-set", "--urgent"],
        &["--after", "3", "--schedule", "every 2h"],
        &["--schedule", "never"],
        &["--workflow", "ci", "--branch-protection"],
        &["show", "--urgent"],
    ] {
        let out = fixture
            .command(&["release", "auto", "--repo", "app", "--profile", "boss"])
            .args(args)
            .output()
            .await
            .unwrap();
        assert!(!out.status.success() && !out.stderr.is_empty(), "{args:?}");
    }
    assert_eq!(release_auto(&fixture, &["off"]).await, configured);
    assert_eq!(
        release_auto(&fixture, &["--urgent"]).await["trigger"],
        "urgent"
    );
    let scheduled = release_auto(&fixture, &["--schedule", "weekdays 08:30"]).await;
    assert_eq!(scheduled["trigger"], json!({"schedule": "weekdays 08:30"}));
    let reset = release_auto(&fixture, &["--after-set", "--branch-protection"]).await;
    assert_eq!(reset, defaults);
}

#[tokio::test]
async fn release_auto_round_trips_between_settings_and_the_cli_only_for_the_linked_repository() {
    let fixture = release_fixture();
    let home = fixture.home.path().join("profiles");
    let (agent, port, token) = ui_of(&home, "boss").await;
    let path = "/api/repos/app/release-auto";
    let call = |method, path, body| call_ui(port, Some(&token), method, path, body);
    let defaults = unprotected(json!({"enabled": false, "trigger": "after-set", "workflows": []}));
    let read = call("GET", path, Value::Null).await;
    assert_eq!(read.status, 200, "{}", read.body);
    assert_eq!(read.json(), defaults);
    let settings = json!({
        "enabled": true, "trigger": {"schedule": "daily 09:00"}, "workflows": ["ci", "ux"]
    });
    let denied = call_ui(port, None, "PUT", path, settings.clone()).await;
    assert_eq!(denied.status, 401);
    let saved = call("PUT", path, settings.clone()).await;
    assert_eq!(saved.status, 200, "{}", saved.body);
    let settings = unprotected(settings);
    assert_eq!(saved.json(), settings);
    let release = "/api/repos/app/release";
    assert_eq!(
        call_ui(port, None, "GET", release, Value::Null)
            .await
            .status,
        401
    );
    let state = call("GET", release, Value::Null).await.json();
    assert_eq!(state["stage"], "trigger");
    assert!(state["entered_ms"].is_number());
    let snapshot = call("GET", "/api/state", Value::Null).await.json();
    assert_eq!(snapshot["releases"][0]["folder"], "app");
    assert_eq!(snapshot["releases"][0]["entered_ms"], state["entered_ms"]);
    assert!(
        call("GET", "/api/repos/web/release", Value::Null)
            .await
            .json()
            .is_null()
    );
    for body in [
        json!({}),
        json!({"enabled": false, "trigger": null}),
        json!({"enabled": false, "trigger": {"after": 0}}),
        json!({"trigger": {"schedule": "every 2m"}}),
        json!({"trigger": {"schedule": "18446744073709551615d"}}),
        json!({"trigger": "unknown"}),
        json!({"workflows": ["ci", " "]}),
        json!({"enabled": false, "workflow": ["ci"]}),
    ] {
        let bad = call("PUT", path, body).await;
        assert_eq!(bad.status, 400, "{}", bad.body);
        assert!(bad.json()["error"].is_string());
    }
    assert_eq!(release_auto(&fixture, &[]).await, settings);
    let off = release_auto(&fixture, &["off"]).await;
    assert_eq!(call("GET", path, Value::Null).await.json(), off);
    let reset = call("PUT", path, json!({"workflows": []})).await;
    assert_eq!(
        reset.json(),
        unprotected(
            json!({"enabled": false, "trigger": {"schedule": "daily 09:00"}, "workflows": []})
        )
    );
    let other = call("GET", "/api/repos/web/release-auto", Value::Null).await;
    assert_eq!(other.json(), defaults);
    let unknown = call("GET", "/api/repos/nope/release-auto", Value::Null).await;
    assert_eq!(unknown.status, 404);
    let mut linked = proofkin::github::RepoStore::load(&fixture.profile.repos_path()).unwrap();
    linked.repos[0].slug = "acme/other".into();
    linked.save(&fixture.profile.repos_path()).unwrap();
    assert_eq!(call("GET", path, Value::Null).await.json(), defaults);
    agent.shutdown().await;
}

/// Issue #4743: the web API and the command line pause and resume a release by hand. One that
/// is being fixed goes on only once the owner confirms what isn't fixed yet.
#[tokio::test]
async fn a_release_pauses_and_resumes_from_the_web_api_and_the_cli_with_a_confirmation() {
    let fixture = release_fixture();
    release_auto(&fixture, &["on"]).await;
    let cli = async |args: &[&str]| {
        let out = fixture
            .command(&["release"])
            .args(args)
            .args(["--repo", "acme/app", "--profile", "boss"])
            .stdin(std::process::Stdio::null())
            .output()
            .await
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout).into_owned();
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        (out.status.success(), said, err)
    };
    let (ok, said, err) = cli(&["pause"]).await;
    assert!(
        ok && said.contains("Paused the next release"),
        "{said}{err}"
    );
    let (ok, _, err) = cli(&["pause"]).await;
    assert!(!ok && err.contains("already paused by boss"), "{err}");
    let (ok, said, err) = cli(&["resume"]).await;
    assert!(
        ok && said.contains("Resumed the next release"),
        "{said}{err}"
    );
    let (ok, _, err) = cli(&["resume"]).await;
    assert!(!ok && err.contains("isn't paused"), "{err}");

    let file = fixture.profile.dir.join("repo-lessons/app.json");
    let read = || -> Value { serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap() };
    let break_it = || {
        let mut store = read();
        store["release_flow"]["paused"] = json!({
            "by_hand": null, "check_again": null, "succeeded_by": null, "replaces": null,
            "for_fix": {"stage": "trigger", "what": "the windows check failed",
                "fixed_by": {"kind": "issue", "number": 12, "url": null},
                "waits_for": "issue #12 to close", "since_ms": 5},
            "repairs": 2, "failed_jobs_rerun": true, "tried": ["re-ran the failed jobs"]
        });
        std::fs::write(&file, store.to_string()).unwrap();
    };
    break_it();
    let before = read();
    let (ok, said, err) = cli(&["resume"]).await;
    assert!(!ok && said.contains("windows check failed"), "{said}");
    assert!(
        err.contains("nothing changed") && err.contains("--yes"),
        "{err}"
    );
    assert_eq!(read(), before);
    let (ok, said, err) = cli(&["resume", "--yes"]).await;
    assert!(ok && said.contains("must run again"), "{said}{err}");
    let paused = read()["release_flow"]["paused"].clone();
    assert!(paused["for_fix"].is_null(), "{paused}");
    assert_eq!(paused["check_again"]["what"], "the windows check failed");

    break_it();
    let home = fixture.home.path().join("profiles");
    let (agent, port, token) = ui_of(&home, "boss").await;
    let call = |path, body| call_ui(port, Some(&token), "POST", path, body);
    let (pause, resume) = (
        "/api/repos/app/release/pause",
        "/api/repos/app/release/resume",
    );
    for path in [pause, resume] {
        let denied = call_ui(port, None, "POST", path, Value::Null).await;
        assert_eq!(denied.status, 401);
    }
    let unknown = call("/api/repos/nope/release/pause", Value::Null).await;
    assert_eq!(unknown.status, 404);
    let off = call("/api/repos/web/release/pause", Value::Null).await;
    assert_eq!(off.status, 409);
    assert!(off.json()["error"].as_str().unwrap().contains("are off"));

    let paused = call(pause, Value::Null).await;
    assert_eq!(paused.status, 200, "{}", paused.body);
    let card = paused.json()["release"].clone();
    assert_eq!(card["status"], "paused_by_hand");
    assert_eq!(card["paused_by_hand"]["from"], "the web API");
    assert_eq!(card["paused_by_hand"]["by"], "boss");
    assert_eq!(card["paused_for_fix"]["fixed_by"]["number"], 12);
    assert_eq!(card["repairs"], 2);
    let snapshot = call_ui(port, Some(&token), "GET", "/api/state", Value::Null).await;
    assert_eq!(
        snapshot.json()["releases"][0]["paused_by_hand"],
        card["paused_by_hand"]
    );

    for body in [Value::Null, json!({}), json!({"confirm": "stale"})] {
        let asked = call(resume, body).await;
        assert_eq!(asked.status, 409, "{}", asked.body);
        let asked = asked.json();
        assert_eq!(asked["confirm"], card["resume_confirm"]);
        assert_eq!(asked["error"], asked["confirm"]["text"]);
        assert!(asked["error"].as_str().unwrap().contains("issue #12"));
        assert!(read()["release_flow"]["paused"]["by_hand"].is_object());
    }
    let resumed = call(resume, json!({"confirm": card["resume_confirm"]["token"]})).await;
    assert_eq!(resumed.status, 200, "{}", resumed.body);
    let resumed = resumed.json();
    assert!(
        resumed["message"]
            .as_str()
            .unwrap()
            .contains("must run again")
    );
    let card = &resumed["release"];
    assert!(card["paused_by_hand"].is_null() && card["paused_for_fix"].is_null());
    assert_eq!(card["check_again"]["stage"], "trigger");
    let again = call(resume, Value::Null).await;
    assert_eq!(again.status, 409);
    assert!(again.json().get("confirm").is_none());
    agent.shutdown().await;
}

/// [`release_fixture`] with the protected repository linked by its name (folder `real`) and by
/// an old one (`alias`), which the fake GitHub answers with id 42, and `role` there.
fn protected_fixture(role: Value) -> TrackerFixture {
    let fixture = release_fixture();
    let mut linked = proofkin::github::RepoStore::load(&fixture.profile.repos_path()).unwrap();
    for (name, slug) in [("real", "mcbelton/proofkin"), ("alias", "acme/alias")] {
        let mut repo = linked.repos[0].clone();
        repo.name = name.into();
        repo.slug = slug.into();
        linked.repos.push(repo);
    }
    linked.save(&fixture.profile.repos_path()).unwrap();
    github_role(&fixture, role);
    fixture
}

fn github_role(fixture: &TrackerFixture, role: Value) {
    let answer = json!({"id": 42, "full_name": "mcbelton/proofkin", "permissions": role});
    let repos = json!({"mcbelton/proofkin": answer, "acme/alias": answer});
    std::fs::write(fixture.home.path().join("repos.json"), repos.to_string()).unwrap();
}

/// #4742: a resume can start a protected repository's release, so only its owner's own session
/// or shell gets as far as whether one is paused. A pause is its owner's too.
#[tokio::test]
async fn only_its_owner_pauses_and_resumes_a_protected_repositorys_release() {
    let fixture = protected_fixture(json!({"admin": true}));
    let (mut child, port, token, _) = fixture.start_ui_with(&[]).await;
    let local = format!("127.0.0.1:{port}");
    let session = new_ui_session(port, &token).await;
    let ask = async |repo: &str, what: &str, bearer: &str| {
        let path = format!("/api/repos/{repo}/release/{what}");
        // An empty body that is named JSON, as some clients send.
        let headers = [
            ("Content-Type", "application/json"),
            ("Content-Length", "0"),
        ];
        request_with(port, "POST", &path, &local, Some(bearer), None, &headers).await
    };
    for what in ["pause", "resume"] {
        let other = ask("real", what, &token).await;
        assert_eq!(other.status, 403, "{what}: {}", other.body);
        assert!(other.json()["error"].as_str().unwrap().contains("owner"));
        // Releases are off in both, so no one can pause or resume one.
        for (repo, bearer) in [("real", &session), ("app", &token)] {
            let own = ask(repo, what, bearer).await;
            assert_eq!(own.status, 409, "{what} {repo}: {}", own.body);
        }
    }
    child.kill().await.unwrap();

    let said = async |mut command: tokio::process::Command| {
        let out = command.output().await.unwrap();
        assert!(!out.status.success());
        String::from_utf8(out.stderr).unwrap()
    };
    for what in ["pause", "resume"] {
        let command = ["release", what, "--repo", "real", "--profile", "boss"];
        let mut by_model = fixture.command(&command);
        by_model.env(proofkin::profile::MODEL_SHELL_VAR, "1");
        let refused = format!("may {what} a release of a protected");
        let by_model = said(by_model).await;
        assert!(by_model.contains(&refused), "{by_model}");
        let by_owner = said(fixture.command(&command)).await;
        assert!(!by_owner.contains(&refused), "{by_owner}");
    }
}

/// #4742: the command checks the link, then the role on GitHub, then asks at a terminal, which
/// this test doesn't have: nothing lifts the refusal here. `off` takes a permission back.
#[tokio::test]
async fn release_auto_allows_a_protected_repository_only_after_its_role_and_a_typed_confirmation() {
    use proofkin::release_publish::Role;
    use proofkin::repo_lessons::By;
    use proofkin::repo_lessons::release_auto::Change;

    let admin = json!({"admin": true, "maintain": true});
    let fixture = protected_fixture(admin.clone());
    let run = async |repo: &str, args: &[&str]| {
        let out = fixture
            .command(&["release", "auto", "--repo", repo, "--profile", "boss"])
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .await
            .unwrap();
        let said = String::from_utf8(if out.status.success() {
            out.stdout
        } else {
            out.stderr
        });
        (out.status.success(), said.unwrap())
    };
    let refused = async |repo: &str, args: &[&str], why: &str| {
        let (ok, said) = run(repo, args).await;
        assert!(!ok && said.contains(why), "{repo} {args:?}: {said}");
    };
    let allow = ["on", "--allow-protected"];
    let command = ["release", "auto", "--repo", "real", "--profile", "boss"];
    let by_model = fixture
        .command(&command)
        .args(allow)
        .env(proofkin::profile::MODEL_SHELL_VAR, "1")
        .output()
        .await
        .unwrap();
    let said = String::from_utf8(by_model.stderr).unwrap();
    assert!(
        !by_model.status.success() && said.contains("not a model's shell"),
        "{said}"
    );
    refused("real", &["on"], "--allow-protected").await;
    refused("acme/unlinked", &allow, "acme/unlinked").await;
    refused("app", &allow, "Not Found").await;
    for (setting, why) in [
        ("off", "only while turning its automatic releases on"),
        ("show", "show cannot change the settings"),
    ] {
        refused("real", &[setting, "--allow-protected"], why).await;
    }
    for (repo, last) in [("real", "no terminal"), ("alias", "link mcbelton/proofkin")] {
        github_role(&fixture, json!({"admin": false, "maintain": false}));
        refused(repo, &allow, "neither the admin nor the maintain").await;
        github_role(&fixture, Value::Null);
        refused(repo, &allow, "didn't say").await;
        github_role(&fixture, admin.clone());
        refused(repo, &allow, last).await;
        let (_, shown) = run(repo, &["--json"]).await;
        let shown: Value = serde_json::from_str(&shown).unwrap();
        assert_eq!(shown["enabled"], false);
        assert_eq!(shown["protected_allowed"], false);
        assert_eq!(shown["protected"], repo == "real");
    }
    assert!(run("real", &[]).await.1.contains("releases refused"));

    let linked = proofkin::github::RepoStore::load(&fixture.profile.repos_path()).unwrap();
    let real = linked.repos.iter().find(|r| r.name == "real").unwrap();
    let role = Role {
        id: 42,
        repo: "mcbelton/proofkin".into(),
        allowed: true,
    };
    let by = By {
        name: "ada".into(),
        id: "id".into(),
    };
    Change {
        enabled: Some(true),
        allow_protected: Some(true),
        ..Default::default()
    }
    .save_with(Some(&role), &fixture.profile, real, &by, "test")
    .unwrap();
    let (_, shown) = run("real", &["show"]).await;
    assert!(shown.contains("releases allowed by ada on 20"), "{shown}");

    // What the owner allowed isn't a model's to use.
    let notes = fixture.home.path().join("notes.md");
    std::fs::write(&notes, "Notes").unwrap();
    let published = fixture
        .command(&["release", "publish", "v9.9.9", "--profile", "boss"])
        .args(["--repo", "mcbelton/proofkin", "--notes"])
        .arg(&notes)
        .env(proofkin::profile::MODEL_SHELL_VAR, "1")
        .output()
        .await
        .unwrap();
    let said = String::from_utf8(published.stderr).unwrap();
    assert!(
        !published.status.success() && said.contains("may publish a release of a protected"),
        "{said}"
    );

    // Nor may a model start one by changing its trigger or workflows. It may only turn it off.
    let marked = async |args: &[&str]| {
        fixture
            .command(&command)
            .args(args)
            .env(proofkin::profile::MODEL_SHELL_VAR, "1")
            .output()
            .await
            .unwrap()
    };
    let (_, before) = run("real", &["--json"]).await;
    for args in [
        &["--after", "1"][..],
        &["--workflow", "ci"],
        &["on"],
        &["off", "--after", "1"],
    ] {
        let out = marked(args).await;
        let said = String::from_utf8(out.stderr).unwrap();
        assert!(
            !out.status.success() && said.contains("not a model's shell"),
            "{args:?}: {said}"
        );
    }
    assert_eq!(run("real", &["--json"]).await.1, before);
    let (ok, said) = run("real", &["--after", "2"]).await;
    assert!(ok, "{said}");
    let off = marked(&["off"]).await;
    let off = String::from_utf8(off.stdout).unwrap();
    assert!(off.contains("releases refused"), "{off}");
    refused("real", &["on"], "--allow-protected").await;
}

/// #4742: the notes an owner prepares for a version, by the command alone.
#[tokio::test]
async fn release_notes_set_show_and_clear_are_the_owners_for_a_linked_repository() {
    let fixture = release_fixture();
    let file = fixture.home.path().join("notes.md");
    let run = async |change: &str, repo: &str, model: bool| {
        let args = ["release", "notes", change, "--repo", repo];
        let mut command = fixture.command(&args);
        command.args(["--version", "v1.2.4", "--profile", "boss"]);
        if change == "set" {
            command.arg("--file").arg(&file);
        }
        if model {
            command.env(proofkin::profile::MODEL_SHELL_VAR, "1");
        }
        let out = command.output().await.unwrap();
        let ok = out.status.success();
        let said = String::from_utf8(if ok { out.stdout } else { out.stderr }).unwrap();
        (ok, said)
    };
    let refused = async |change: &str, repo: &str, model: bool, why: &str| {
        let (ok, said) = run(change, repo, model).await;
        assert!(!ok && said.contains(why), "{change} {repo}: {said}");
    };
    let none = "no notes are kept for v1.2.4 of acme/app";
    refused("show", "app", false, none).await;
    refused("clear", "app", false, none).await;
    std::fs::write(&file, "# First\n").unwrap();
    let (ok, said) = run("set", "acme/app", false).await;
    assert!(
        ok && said.starts_with("kept the notes for v1.2.4"),
        "{said}"
    );
    std::fs::write(&file, "# Second\n").unwrap();
    refused("set", "acme/unlinked", false, "no linked repository").await;
    for change in ["set", "clear"] {
        refused(change, "app", true, "not a model's shell").await;
    }
    let first = (true, "# First\n".to_owned());
    assert_eq!(run("show", "app", false).await, first);
    let (ok, said) = run("set", "app", false).await;
    assert!(ok && said.starts_with("replaced the notes"), "{said}");
    std::fs::write(&file, "n".repeat(100_001)).unwrap();
    refused("set", "app", false, "at most 100000 characters").await;
    assert_eq!(run("show", "app", true).await, (true, "# Second\n".into()));
    refused("show", "web", false, "of acme/web").await;
    let (ok, said) = run("clear", "app", false).await;
    assert!(ok, "{said}");
    refused("show", "app", false, none).await;

    // Without these words it is the command it was, with the options it needs.
    for (args, why) in [
        (&["release", "notes"][..], "--profile"),
        (
            &["release", "notes", "--profile", "boss"],
            "tracks no repository",
        ),
    ] {
        let out = fixture.command(args).output().await.unwrap();
        let said = String::from_utf8(out.stderr).unwrap();
        assert!(!out.status.success() && said.contains(why), "{said}");
    }
}

/// #4742: the running web UI can't see which shell asks it, so the command refuses a model's
/// before it asks there to resume a protected release's stopped bump.
#[tokio::test]
async fn pr_retry_of_a_protected_releases_bump_asks_the_web_ui_only_outside_a_models_shell() {
    use axum::routing::{get, post};
    use proofkin::plan::Plan;
    use proofkin::runs::RunRecord;

    let fixture = protected_fixture(json!({"admin": true}));
    let text = "track: off\nbump @w:real Bump\nship after bump pr @w:real Ship";
    let plan = Plan::parse(text).unwrap();
    let mut run = RunRecord::new("boss", "id", text, &plan, &Default::default(), 0);
    run.id = "run-1".into();
    run.via = Some("Automatic release".into());
    run.save(&fixture.profile.runs_dir()).unwrap();
    let receipts = fixture.profile.pull_retries_dir();
    std::fs::create_dir_all(&receipts).unwrap();
    std::fs::write(receipts.join("1.live"), "").unwrap();
    let receipt = json!({"run": "run-1", "step": "ship", "task": 1, "pull": {
        "number": 17, "url": "https://github.com/mcbelton/proofkin/pull/17"}});
    std::fs::write(receipts.join("1.json"), receipt.to_string()).unwrap();

    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let retry = move || async move {
        count.fetch_add(1, Ordering::SeqCst);
        axum::Json(json!({"message": "resumed"}))
    };
    let app = axum::Router::new()
        .route("/api/state", get(|| async { axum::Json(json!({})) }))
        .route("/api/pr/retry", post(retry));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let link = format!("http://{address}/#t={}", "a".repeat(32));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    std::fs::write(fixture.profile.ui_link_path(), link).unwrap();

    let command = ["pr", "retry", "17", "--profile", "boss"];
    let by_model = fixture
        .command(&command)
        .env(proofkin::profile::MODEL_SHELL_VAR, "1")
        .output()
        .await
        .unwrap();
    let said = String::from_utf8(by_model.stderr).unwrap();
    assert!(
        !by_model.status.success() && said.contains("may resume a release of a protected"),
        "{said}"
    );
    assert_eq!(asked.load(Ordering::SeqCst), 0);
    let by_owner = fixture.command(&command).output().await.unwrap();
    let said = String::from_utf8(by_owner.stderr).unwrap();
    assert!(by_owner.status.success(), "{said}");
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}

/// #4742: only a session of the owner's own allows a protected repository through the web UI,
/// or takes that back by name, and only with the role on GitHub. The audit log names the account
/// that changed a setting, not the agent's owner.
#[tokio::test]
async fn release_auto_route_allows_a_protected_repository_only_from_the_owners_own_session() {
    let fixture = protected_fixture(json!({"admin": false, "maintain": false}));
    let (github, github_url) = FakeGithub::start().await;
    let tunnel = "abc123-7420.usw2.devtunnels.ms";
    for args in [
        ["ui", "hosts", "add", tunnel],
        ["ui", "github-users", "add", "@bob"],
    ] {
        let mut command = fixture.command(&args);
        let out = command.args(["--profile", "boss"]).output().await.unwrap();
        assert!(out.status.success(), "{args:?}");
    }
    let mut command = fixture.command(&["ui", "github-app", "Ov23liFakeClient1234"]);
    let out = command.args(["--profile", "boss"]).output().await.unwrap();
    assert!(out.status.success());
    let (mut child, port, token, _) = fixture
        .start_ui_with(&[
            ("PROOFKIN_TRACKER_SETTLE_SECS", "60"),
            ("PROOFKIN_TEST_GITHUB_URL", &github_url),
            ("PROOFKIN_TEST_GITHUB_API_URL", &github_url),
        ])
        .await;
    let local = format!("127.0.0.1:{port}");
    let session = new_ui_session(port, &token).await;
    let path = "/api/repos/real/release-auto";
    let put = async |host: &str, bearer: Option<&str>, path: &str, body: Value| {
        request(port, "PUT", path, host, bearer, Some(&body.to_string())).await
    };
    let allow = json!({"enabled": true, "allow_protected": true});
    let refuse = json!({"allow_protected": false});
    let read = async |path: &str| {
        let res = request(port, "GET", path, &local, Some(&session), None).await;
        assert_eq!(res.status, 200, "{}", res.body);
        res.json()
    };
    let before = json!({
        "enabled": false, "trigger": "after-set", "workflows": [], "protected": true,
        "protected_allowed": false, "protected_by": null, "protected_at": null,
    });
    assert_eq!(read(path).await, before);

    assert_eq!(put(&local, None, path, allow.clone()).await.status, 401);
    let (_, bob) = sign_in_with_github(port, tunnel, &github, "bob").await;
    let bob = bob.json()["session"].as_str().unwrap().to_owned();
    for (host, bearer) in [(local.as_str(), &token), (tunnel, &bob)] {
        for body in [&allow, &refuse] {
            let other = put(host, Some(bearer), path, body.clone()).await;
            assert_eq!(other.status, 403, "{}", other.body);
            assert!(other.json()["error"].as_str().unwrap().contains("owner"));
        }
    }
    let own = async |body: Value| put(&local, Some(&session), path, body).await;
    for (body, why) in [
        (allow.clone(), "neither the admin nor the maintain"),
        (json!({"enabled": true}), "--allow-protected"),
        (json!({"allow_protected": true}), "turning"),
        (json!({"enabled": true, "allow_protected": null}), "null"),
    ] {
        let bad = own(body).await;
        assert_eq!(bad.status, 400, "{}", bad.body);
        assert!(bad.body.contains(why), "{why}: {}", bad.body);
    }
    assert_eq!(read(path).await, before);

    github_role(&fixture, json!({"admin": false, "maintain": true}));
    let allowed = own(allow.clone()).await;
    assert_eq!(allowed.status, 200, "{}", allowed.body);
    let allowed = allowed.json();
    assert_eq!(allowed["enabled"], true);
    assert_eq!(allowed["protected"], true);
    assert_eq!(allowed["protected_allowed"], true);
    assert_eq!(allowed["protected_by"], "boss");
    assert!(allowed["protected_at"].as_u64().unwrap() > 1_700_000_000_000);
    assert_eq!(read(path).await, allowed);
    let off = own(refuse.clone()).await;
    assert_eq!(off.status, 200, "{}", off.body);
    assert_eq!(off.json(), before);

    // The owner's own GitHub account, at the tunnel; and an old name GitHub resolves.
    let (_, alice) = sign_in_with_github(port, tunnel, &github, "alice").await;
    let alice = alice.json()["session"].as_str().unwrap().to_owned();
    let alias = "/api/repos/alias/release-auto";
    assert_eq!(read(alias).await["protected"], false);
    let refused = put(tunnel, Some(&alice), alias, allow.clone()).await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(
        refused.body.contains("link mcbelton/proofkin"),
        "{}",
        refused.body
    );
    assert_eq!(read(alias).await["protected_allowed"], false);
    let allowed = put(tunnel, Some(&alice), path, allow).await;
    assert_eq!(allowed.status, 200, "{}", allowed.body);
    assert_eq!(allowed.json()["protected_by"], "alice");

    // While it is allowed, only the owner changes its trigger and workflows.
    let before = read(path).await;
    for (host, bearer) in [(local.as_str(), &token), (tunnel, &bob)] {
        for body in [
            json!({"trigger": {"after": 1}}),
            json!({"workflows": ["ci"]}),
            json!({"enabled": true}),
            json!({"enabled": false, "trigger": {"after": 1}}),
        ] {
            let other = put(host, Some(bearer), path, body).await;
            assert_eq!(other.status, 403, "{}", other.body);
        }
    }
    assert_eq!(read(path).await, before);
    let after = json!({"after": 9});
    let changed = put(tunnel, Some(&alice), path, json!({"trigger": after})).await;
    assert_eq!(changed.json()["trigger"], after, "{}", changed.body);

    // Anyone signed in may turn it off, and the audit log says who did.
    let off = put(tunnel, Some(&bob), path, json!({"enabled": false})).await;
    assert_eq!(off.json()["protected_allowed"], false, "{}", off.body);
    let audit = std::fs::read_to_string(fixture.profile.audit_path()).unwrap();
    let last = audit
        .lines()
        .rfind(|line| line.contains("protected"))
        .unwrap();
    assert!(last.contains("bob") && !last.contains("alice"), "{last}");

    // So does a change of whether its merges wait for a worker's review (#4770).
    let wait = json!({"merge_after_peer_review": true});
    let path = "/api/repos/real/merge-after-review";
    let on = put(tunnel, Some(&bob), path, wait).await;
    assert_eq!(on.status, 200, "{}", on.body);
    let audit = std::fs::read_to_string(fixture.profile.audit_path()).unwrap();
    let last = audit
        .lines()
        .rfind(|line| line.contains("only after a worker's review turned on"))
        .unwrap();
    assert!(last.contains("by bob from the web UI"), "{last}");
    child.kill().await.unwrap();
}
