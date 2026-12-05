//! `proofkin plan draft` end to end: the binary, against a profiles home of its own whose
//! profile is signed in to Claude, with a stand-in bridge (tests/fixtures/plan_bridge.mjs)
//! as its model.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const EXE: &str = env!("CARGO_BIN_EXE_proofkin");

struct Drafted {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// `proofkin plan draft <args>` for profile planner in `home`, on Claude.
fn draft(home: &Path, args: &[&str]) -> Drafted {
    let bridge = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/plan_bridge.mjs");
    let out = Command::new(EXE)
        .env("PROOFKIN_HOME", home)
        .env("PROOFKIN_SECRET_STORE", "file")
        .env("PROOFKIN_BRIDGE", bridge)
        .stdin(Stdio::null())
        .args(["plan", "draft"])
        .args(args)
        .args(["--using", "claude", "--wait", "0", "--profile", "planner"])
        .output()
        .unwrap();
    Drafted {
        code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

fn planner_profile(home: &Path) -> PathBuf {
    let dir = home.join("profiles").join("planner");
    std::fs::create_dir_all(dir.join("secrets")).unwrap();
    std::fs::write(
        dir.join("profile.json"),
        r#"{
            "claude": {"source": "api-key"},
            "models": {"claude": {
                "allowed": ["fake-planner", "claude-sonnet-5.5"], "efforts": ["low", "medium"]
            }}
        }"#,
    )
    .unwrap();
    std::fs::write(dir.join("secrets").join("claude"), "sk-ant-test-key").unwrap();
    dir
}

/// The profile's model writes the plan: `plan draft` prints it (the prose around its fenced
/// block dropped), then its problems, and exits 1 while errors remain; `--out` writes it to
/// a file, and `--from` with `--note` has it changed. Each draft is in the audit, and none
/// starts a task or a run.
#[test]
fn plan_draft_prints_the_plan_then_its_problems_and_fails_while_errors_remain() {
    let home = tempfile::tempdir().unwrap();
    let dir = planner_profile(home.path());
    let ok = draft(home.path(), &["Ship the release notes"]);
    assert_eq!(ok.code, Some(0), "{}{}", ok.stdout, ok.stderr);
    assert_eq!(
        ok.stdout,
        "// Drafted by claude (fake-planner): Ship the release notes\nok approve @me Ship it?\n"
    );
    assert!(ok.stderr.contains("is writing the plan"), "{}", ok.stderr);
    assert!(!ok.stderr.contains("error:"), "{}", ok.stderr);
    assert!(
        !ok.stderr.contains("The draft doesn't track"),
        "{}",
        ok.stderr
    );

    let bad = draft(home.path(), &["Fix the bug on ghost's app"]);
    assert_eq!(bad.code, Some(1), "{}{}", bad.stdout, bad.stderr);
    assert_eq!(
        bad.stdout,
        "// Drafted by claude (fake-planner): Fix the bug on ghost's app\nfix @ghost:app Fix the bug\n"
    );
    assert!(bad.stderr.contains("try 3 of 3: fixing"), "{}", bad.stderr);
    assert!(
        bad.stderr
            .contains("error: step fix: ghost is not connected"),
        "{}",
        bad.stderr
    );

    let file = home.path().join("notes.plan");
    let file_arg = file.to_str().unwrap();
    let out = draft(home.path(), &["Ship the release notes", "--out", file_arg]);
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(out.stdout, "");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), ok.stdout);
    let changed = draft(
        home.path(),
        &[
            "--from",
            file_arg,
            "--note",
            "add a second sign-off after it",
            "--out",
            file_arg,
        ],
    );
    assert_eq!(changed.code, Some(0), "{}", changed.stderr);
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "// Drafted by claude (fake-planner): Ship the release notes\nok approve @me Ship it?\n\
         again after ok approve @me Ship it, really?\n"
    );

    let none = draft(home.path(), &[]);
    assert_ne!(none.code, Some(0));
    assert!(
        none.stderr.contains("say what the plan should do"),
        "{}",
        none.stderr
    );

    let audit = std::fs::read_to_string(dir.join("audit.jsonl")).unwrap();
    let drafts: Vec<serde_json::Value> = audit
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .filter(|e: &serde_json::Value| e["origin"] == "a plan draft")
        .collect();
    assert_eq!(drafts.len(), 4, "{audit}");
    assert!(!audit.contains("Ship the release notes"), "{audit}");
    assert!(!dir.join("tasks.json").exists(), "drafting starts no task");
    assert!(
        !dir.join("runs").exists()
            || std::fs::read_dir(dir.join("runs"))
                .unwrap()
                .next()
                .is_none(),
        "drafting starts no run"
    );
}

#[test]
fn plan_draft_prints_the_untracked_notice_without_changing_the_plan() {
    let home = tempfile::tempdir().unwrap();
    planner_profile(home.path());
    let out = draft(home.path(), &["Keep this run off GitHub"]);
    assert_eq!(out.code, Some(0), "{}{}", out.stdout, out.stderr);
    assert_eq!(
        out.stdout,
        "// Drafted by claude (fake-planner): Keep this run off GitHub\n\
         // Not tracked: the owner asked.\ntrack: off\nok approve @me Ship it?\n"
    );
    let notice = "The draft doesn't track the run on GitHub (track: off): no issues, and no \
                  results there. To track it, pick New issue under Track on GitHub.";
    assert!(
        out.stderr.lines().any(|line| line == notice),
        "{}",
        out.stderr
    );
}

#[test]
fn plan_draft_passes_the_model_and_effort_flags_to_the_bridge_and_refuses_bad_values() {
    let home = tempfile::tempdir().unwrap();
    let dir = planner_profile(home.path());
    let goal = "Ship the release notes";
    let ok = draft(
        home.path(),
        &[goal, "--model", "claude-sonnet-5.5", "--effort", "medium"],
    );
    assert_eq!(ok.code, Some(0), "{}{}", ok.stdout, ok.stderr);
    assert_eq!(
        ok.stdout.lines().next(),
        Some("// Drafted by claude (claude-sonnet-5.5): Ship the release notes")
    );
    let audit = proofkin::audit::AuditLog::read(&dir.join("audit.jsonl"), 10).unwrap();
    assert_eq!(audit.len(), 1);
    assert_eq!(
        audit[0].model.as_deref(),
        Some("claude-sonnet-5.5 (medium reasoning)")
    );

    for (flag, value, message) in [
        (
            "--model",
            "not-allowed",
            "not-allowed isn't a model allowed here: fake-planner, claude-sonnet-5.5",
        ),
        ("--effort", "turbo", "isn't a reasoning effort: use one of"),
    ] {
        // Even when an issue is named, the choice is refused before looking it up.
        let refused = draft(home.path(), &["--issue", "42", flag, value]);
        assert_ne!(refused.code, Some(0));
        assert!(refused.stderr.contains(message), "{}", refused.stderr);
    }
}

#[test]
fn plans_keep_awake_round_trips_the_profile_setting() {
    use proofkin::profile::KeepAwake;

    let home = tempfile::tempdir().unwrap();
    let profile = proofkin::Profile::open_in(&home.path().join("profiles"), "boss").unwrap();
    profile.set_auto_resume(false).unwrap();
    assert_eq!(
        profile.reload().unwrap().config.keep_awake,
        KeepAwake::PluggedIn
    );
    for (setting, mode) in [
        ("always", KeepAwake::Always),
        ("off", KeepAwake::Off),
        ("plugged-in", KeepAwake::PluggedIn),
    ] {
        let output = Command::new(EXE)
            .envs([("PROOFKIN_HOME", home.path())])
            .args(["plans", "keep-awake", setting, "--profile", "boss"])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let saved = profile.reload().unwrap().config;
        assert_eq!(saved.keep_awake, mode);
        assert!(
            saved.auto_resume_off,
            "the CLI preserves other profile settings"
        );
    }
}

#[test]
fn plans_auto_resume_changes_the_live_profile_setting() {
    let home = tempfile::tempdir().unwrap();
    let profile = proofkin::Profile::open_in(&home.path().join("profiles"), "boss").unwrap();
    profile.save().unwrap();
    assert!(!profile.config.auto_resume_off);
    for (setting, off) in [("off", true), ("on", false)] {
        let output = Command::new(EXE)
            .envs([("PROOFKIN_HOME", home.path())])
            .args(["plans", "auto-resume", setting, "--profile", "boss"])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(profile.reload().unwrap().config.auto_resume_off, off);
    }
}

#[test]
fn plans_retro_toggles_the_profile_and_kb_remove_can_delete_one_lesson() {
    let home = tempfile::tempdir().unwrap();
    let profile = proofkin::Profile::open_in(&home.path().join("profiles"), "planner").unwrap();
    profile.save().unwrap();
    let command = |args: &[&str]| {
        let output = Command::new(EXE)
            .envs([("PROOFKIN_HOME", home.path())])
            .args(args)
            .args(["--profile", "planner"])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    for (setting, off) in [("off", true), ("on", false)] {
        command(&["plans", "retro", setting]);
        let settings: serde_json::Value =
            serde_json::from_slice(&std::fs::read(profile.dir.join("plan-retro.json")).unwrap())
                .unwrap();
        assert_eq!(settings["off"], off);
    }
    let kb = profile.knowledge();
    let lines = concat!(
        "- Split large work. (run `r1`, 2026-11-28 00:00:00 UTC) <!-- lesson:id -->\n",
        "- Use quick checks. (run `r2`, 2026-11-28 01:00:00 UTC) <!-- lesson:id -->\n",
    );
    kb.write(proofkin::retro::TOPIC, lines, "").unwrap();
    let id = proofkin::retro::lessons(lines).next().unwrap().id;
    command(&["kb", "remove", proofkin::retro::TOPIC, "--lesson", &id]);
    let text = kb.read(proofkin::retro::TOPIC).unwrap();
    assert_eq!(
        proofkin::retro::lessons(&text)
            .map(|row| row.text)
            .collect::<Vec<_>>(),
        ["Use quick checks."]
    );
}

/// `proofkin kb lesson` gives the owner's say on plan-lessons in the terminal: list shows each
/// lesson's id, counts, the owner's marks and whether the drafter reads it; add takes a
/// lesson in the owner's words (creating the topic) and refuses an empty or repeated one;
/// useful, not-useful, unmark, pin and unpin change one lesson, and an unknown id fails.
#[test]
fn kb_lesson_lists_counts_and_adds_marks_and_pins_lessons() {
    let home = tempfile::tempdir().unwrap();
    let profile = proofkin::Profile::open_in(&home.path().join("profiles"), "planner").unwrap();
    profile.save().unwrap();
    let command = |args: &[&str]| {
        let output = Command::new(EXE)
            .envs([("PROOFKIN_HOME", home.path())])
            .arg("kb")
            .arg("lesson")
            .args(args)
            .args(["--profile", "planner"])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        (output.status.success(), stdout, stderr)
    };
    let ok = |args: &[&str]| {
        let (ok, stdout, stderr) = command(args);
        assert!(ok, "kb lesson {args:?}: {stderr}");
        stdout
    };
    assert!(ok(&["list"]).contains("no planning lessons yet"));
    let added = ok(&["add", "Give", "UI", "steps", "an", "hour."]);
    let id = added
        .trim()
        .strip_prefix("profile 'planner': added lesson ")
        .unwrap_or_else(|| panic!("{added}"))
        .to_owned();
    let (done, _, stderr) = command(&["add", "give ui steps an hour"]);
    assert!(
        !done && stderr.contains("That lesson is already in plan-lessons."),
        "{stderr}"
    );
    let (done, _, stderr) = command(&["add", " "]);
    assert!(
        !done && stderr.contains("Write the lesson in a few words first."),
        "{stderr}"
    );

    let kb = profile.knowledge();
    let lines = kb.read(proofkin::retro::TOPIC).unwrap()
        + "- Use one big step. (run `r2`, 2026-11-28 01:00:00 UTC) \
           <!-- lesson:id confirmed:1 contradicted:3 -->\n";
    kb.write(proofkin::retro::TOPIC, &lines, "").unwrap();
    let big = proofkin::retro::lessons(&lines)
        .find(|row| row.text == "Use one big step.")
        .unwrap()
        .id;
    let listed = ok(&["list"]);
    let mine = format!("{id}  Give UI steps an hour.\n    confirmed 0, contradicted 0; ");
    assert!(listed.contains(&mine), "{listed}");
    assert!(
        listed.contains("the drafter reads it (added by you, "),
        "{listed}"
    );
    let said = format!(
        "{big}  Use one big step.\n    confirmed 1, contradicted 3; the drafter doesn't read \
         it: contradicted more often than confirmed (run r2, 2026-11-28 01:00:00 UTC)"
    );
    assert!(listed.contains(&said), "{listed}");

    let marked = ok(&["useful", &big]);
    assert_eq!(
        marked.trim(),
        format!("profile 'planner': lesson {big} is marked useful")
    );
    assert!(ok(&["list"]).contains("contradicted 3, useful; the drafter reads it (run r2"));
    ok(&["not-useful", &id]);
    let listed = ok(&["list"]);
    assert!(
        listed.contains("not useful; the drafter doesn't read it: not useful (added by you"),
        "{listed}"
    );
    ok(&["pin", &id]);
    assert!(ok(&["list"]).contains("contradicted 0, pinned; the drafter reads it first"));
    ok(&["unpin", &id]);
    ok(&["unmark", &big]);
    let listed = ok(&["list"]);
    assert!(
        listed.contains("contradicted 0; the drafter reads it (added"),
        "{listed}"
    );
    assert!(
        listed.contains("contradicted 3; the drafter doesn't read it"),
        "{listed}"
    );
    let (done, _, stderr) = command(&["pin", "0000000000000000"]);
    assert!(!done, "an unknown id fails");
    assert!(
        stderr.contains("there is no lesson '0000000000000000' in plan-lessons"),
        "{stderr}"
    );
}
