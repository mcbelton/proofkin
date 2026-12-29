//! `proofkin plan draft` end to end: the binary, against a profiles home of its own whose
//! profile is signed in to Claude, with a stand-in bridge (tests/fixtures/plan_bridge.mjs)
//! as its model.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use proofkin::Profile;
use proofkin::profile::GithubAuth;
use proofkin::project::{Project, ProjectStore};
use proofkin::repo_account::{Connected, RepoAccount, RepoAccounts, RepoRef};
use proofkin::tracker::{RepoTrackers, TrackerConfig, TrackerRef};

const EXE: &str = env!("CARGO_BIN_EXE_proofkin");

struct Drafted {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// `proofkin plan draft <args>` for profile planner in `home`, on Claude.
fn draft(home: &Path, args: &[&str]) -> Drafted {
    draft_with(home, args, &[])
}

/// [`draft`] with the environment variables `env` too.
fn draft_with(home: &Path, args: &[&str], env: &[(&str, &OsStr)]) -> Drafted {
    let bridge = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/plan_bridge.mjs");
    let out = Command::new(EXE)
        .env("PROOFKIN_HOME", home)
        .env("PROOFKIN_SECRET_STORE", "file")
        .env("PROOFKIN_BRIDGE", bridge)
        .envs(env.iter().copied())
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

/// The address of corp.ghe.com's issue 497.
const ADDRESS: &str = "https://corp.ghe.com/acme/app/issues/497";
/// The titles of issue 497 of acme/app on each host (tests/fixtures/issue_hosts_gh.cjs).
const PUBLIC: &str = "Cache the public pages";
const CORP: &str = "Rotate the corp signing keys";

fn corp_app() -> RepoRef {
    RepoRef {
        host: "corp.ghe.com".into(),
        slug: "acme/app".into(),
    }
}

/// Profile planner, signed in to github.com as alice, whose tracker is the public acme/app
/// there, and with corp.ghe.com's private acme/app connected as alice_corp.
fn two_hosts_profile(home: &Path) -> Profile {
    planner_profile(home);
    let mut profile = Profile::open_in(&home.join("profiles"), "planner").unwrap();
    profile.config.github = Some(GithubAuth::Gh {
        user: "alice".into(),
        host: "github.com".into(),
    });
    profile.save().unwrap();
    let tracker = serde_json::json!({ "repo": "acme/app", "host": "github.com" });
    let tracker: TrackerConfig = serde_json::from_value(tracker).unwrap();
    tracker.save(&profile.tracker_path()).unwrap();
    let accounts = RepoAccounts {
        accounts: vec![Connected {
            repo: corp_app(),
            account: RepoAccount::GhAuth {
                user: "alice_corp".into(),
            },
        }],
    };
    let accounts = serde_json::to_vec(&accounts).unwrap();
    std::fs::write(RepoAccounts::path(&profile.dir), accounts).unwrap();
    profile
}

/// Saves project `name` of `repos`, which names no tracker.
fn save_project(profile: &Profile, name: &str, repos: &[&str]) {
    let repos: Vec<String> = repos.iter().map(|repo| (*repo).to_owned()).collect();
    let project = Project::new(name, &repos, &[], None).unwrap();
    ProjectStore::update(&profile.projects_path(), |store| {
        store.set(project);
        Ok(())
    })
    .unwrap();
}

/// A program in `home` that runs tests/fixtures/issue_hosts_gh.cjs as gh.
fn two_hosts_gh(home: &Path) -> PathBuf {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/issue_hosts_gh.cjs");
    let (script, log) = (script.display(), home.join("gh.log"));
    let log = log.display();
    if cfg!(windows) {
        let launcher = home.join("gh.cmd");
        std::fs::write(&launcher, format!("@node \"{script}\" \"{log}\" %*\r\n")).unwrap();
        return launcher;
    }
    let launcher = home.join("gh");
    let body = format!("#!/bin/sh\nexec node \"{script}\" \"{log}\" \"$@\"\n");
    std::fs::write(&launcher, body).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    launcher
}

/// Drafts with `args` in `home` of [`two_hosts_profile`], where the model writes `plan`. Gives
/// what the drafter printed and every prompt it gave a model, if any.
fn draft_for_issue(home: &Path, args: &[&str], plan: &str) -> (Drafted, Option<String>) {
    let (gh, prompts) = (two_hosts_gh(home), home.join("prompts.txt"));
    let _ = std::fs::remove_file(&prompts);
    let env = [
        ("PROOFKIN_GH", gh.as_os_str()),
        ("PLAN_BRIDGE_PLAN", OsStr::new(plan)),
        ("PLAN_BRIDGE_PROMPTS", prompts.as_os_str()),
    ];
    let drafted = draft_with(home, args, &env);
    (drafted, std::fs::read_to_string(prompts).ok())
}

/// A drafted plan's lines without the one that says who drafted it.
fn plan_lines(drafted: &Drafted) -> Vec<&str> {
    drafted
        .stdout
        .lines()
        .filter(|line| !line.starts_with("// Drafted by"))
        .collect()
}

/// The requests the hosts got: each one's host and the token it was asked with.
fn requests(home: &Path) -> Vec<(String, String)> {
    let log = std::fs::read_to_string(home.join("gh.log")).unwrap_or_default();
    log.lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter(|call| !call["query"].is_null())
        .map(|call| (call["host"].clone(), call["token"].clone()))
        .map(|(host, token)| {
            (
                host.as_str().unwrap().into(),
                token.as_str().unwrap().into(),
            )
        })
        .collect()
}

/// However the issue is named, with or without a project, the model reads the one of that host
/// (never the other host's of the same repository and number), and the plan names that same one
/// in `track:` or `issue=`, whichever way the model wrote it. Each host is asked with its own
/// account.
#[test]
fn a_draft_reads_its_issue_where_it_is_and_its_plan_names_that_one() {
    let home = tempfile::tempdir().unwrap();
    let profile = two_hosts_profile(home.path());
    save_project(&profile, "shop", &["corp.ghe.com/acme/app"]);
    let short = "corp.ghe.com/acme/app#497";
    for (issue, in_shop, corp) in [
        (ADDRESS, false, true),
        (short, false, true),
        (ADDRESS, true, true),
        (short, true, true),
        ("acme/app#497", true, true),
        ("#497", true, true),
        ("acme/app#497", false, false),
        ("#497", false, false),
    ] {
        let mut args = vec!["--issue", issue];
        let mut project = Vec::new();
        if in_shop {
            args.extend(["--project", "shop"]);
            project.push("project: shop".to_owned());
        }
        let (title, other) = if corp { (CORP, PUBLIC) } else { (PUBLIC, CORP) };
        let check = |body: &str, code: i32, lines: &[String]| {
            let plan = [&project[..], &[body.to_owned()]].concat().join("\n");
            let (drafted, prompts) = draft_for_issue(home.path(), &args, &plan);
            let at = format!("{issue} {in_shop} {body}\n{}", drafted.stderr);
            assert_eq!(drafted.code, Some(code), "{at}");
            assert_eq!(plan_lines(&drafted), [&project[..], lines].concat(), "{at}");
            let prompts = prompts.expect("a model ran");
            assert!(prompts.contains(title), "{at}");
            assert!(!prompts.contains(other), "{at}");
        };

        let named = if corp { short } else { "acme/app#497" };
        let sign_off = "ok approve @me Ship it?";
        check(
            &format!("track: acme/app#497\n{sign_off}"),
            0,
            &[format!("track: {named}"), sign_off.to_owned()],
        );
        for written in ["acme/app#497", "#497"] {
            // The tracker without a project is github.com's acme/app, where both name its issue.
            let named = if corp { short } else { written };
            let tracker = (corp && !in_shop).then(|| "tracker: corp.ghe.com/acme/app".to_owned());
            let step = format!("fix @ghost:app issue={named} Fix it");
            let lines: Vec<String> = tracker.into_iter().chain([step]).collect();
            // ghost isn't connected: the plan's only error a draft can't fix.
            check(&format!("fix @ghost:app issue={written} Fix it"), 1, &lines);
        }
    }
    let asked = requests(home.path());
    assert!(!asked.is_empty());
    for (host, token) in asked {
        let own = match host.as_str() {
            "corp.ghe.com" => "corp-token",
            _ => "gh-token",
        };
        assert_eq!(token, own, "{host}");
    }
}

/// An issue that could be in several of the project's repositories is asked about, each one
/// listed as the reference to write, before a model runs or a host is asked.
#[test]
fn a_draft_asks_which_issue_when_its_project_doesnt_settle_it() {
    let home = tempfile::tempdir().unwrap();
    let profile = two_hosts_profile(home.path());
    save_project(&profile, "pair", &["corp.ghe.com/acme/app", "acme/site"]);
    let both = ["corp.ghe.com/acme/app", "github.com/acme/app"];
    save_project(&profile, "twins", &both);
    let hosts = ["corp.ghe.com/acme/app#497", "github.com/acme/app#497"];
    for (project, issue, options) in [
        (
            "pair",
            "#497",
            ["corp.ghe.com/acme/app#497", "acme/site#497"],
        ),
        ("twins", "#497", hosts),
        ("twins", "acme/app#497", hosts),
    ] {
        let args = ["--issue", issue, "--project", project];
        let (drafted, prompts) = draft_for_issue(home.path(), &args, "ok approve @me Ship it?");
        let said = &drafted.stderr;
        assert_ne!(drafted.code, Some(0), "{project} {issue}: {said}");
        assert_eq!(drafted.stdout, "", "{project} {issue}");
        assert!(said.contains("write which issue you mean"), "{said}");
        for option in options {
            assert!(said.contains(option), "{project} {issue}: {said}");
        }
        assert_eq!(prompts, None, "{project} {issue}: a model ran");
    }
    assert_eq!(requests(home.path()), []);
}

/// The plan for a private issue isn't tracked in the profile's public tracker, though the model
/// says so: it goes to the issue's own repository, on another host or on the tracker's.
#[test]
fn a_private_issues_plan_is_never_tracked_in_a_public_repository() {
    let home = tempfile::tempdir().unwrap();
    two_hosts_profile(home.path());
    let hosts = serde_json::json!({
        "github.com": { "accounts": { "alice": "gh-token" }, "repos": {
            "acme/app": { "visibility": "PUBLIC", "issues": {} },
            "acme/secret": { "visibility": "PRIVATE", "issues": {
                "497": { "title": "Move the vault" },
            } },
        } },
        "corp.ghe.com": { "accounts": { "alice_corp": "corp-token" }, "repos": {
            "acme/app": { "visibility": "PRIVATE", "issues": { "497": { "title": CORP } } },
        } },
    });
    std::fs::write(home.path().join("hosts.json"), hosts.to_string()).unwrap();
    for repo in ["corp.ghe.com/acme/app", "acme/secret"] {
        let issue = format!("{repo}#497");
        let args = ["--issue", issue.as_str()];
        let run = format!("tracker: acme/app\ntrack: {issue}\nok approve @me Ship it?");
        let (drafted, _) = draft_for_issue(home.path(), &args, &run);
        assert_eq!(drafted.code, Some(0), "{issue}: {}", drafted.stderr);
        assert_eq!(
            plan_lines(&drafted),
            [
                format!("track: {issue}").as_str(),
                "ok approve @me Ship it?"
            ]
        );

        let step = format!("fix @ghost:app issue={issue} Fix it");
        let plan = format!("tracker: acme/app\n{step}");
        let (drafted, _) = draft_for_issue(home.path(), &args, &plan);
        assert_eq!(
            plan_lines(&drafted),
            [format!("tracker: {repo}"), step],
            "{}",
            drafted.stderr
        );
    }
}

/// When the owner mapped the private issue's repository to no tracker, its plan isn't tracked,
/// and says which issue it is for and why.
#[test]
fn a_private_issues_plan_that_no_tracker_may_have_says_why_it_isnt_tracked() {
    let home = tempfile::tempdir().unwrap();
    let profile = two_hosts_profile(home.path());
    RepoTrackers::update(&profile, |trackers| {
        trackers.map(corp_app(), TrackerRef::Off, None);
        Ok(())
    })
    .unwrap();
    let plan = "tracker: acme/app\ntrack: acme/app#497\nok approve @me Ship it?";
    let (drafted, _) = draft_for_issue(home.path(), &["--issue", ADDRESS], plan);
    assert_eq!(drafted.code, Some(0), "{}", drafted.stderr);
    assert_eq!(
        plan_lines(&drafted),
        [
            "// Not tracked on GitHub: the plan is for corp.ghe.com/acme/app#497, and the owner \
             mapped corp.ghe.com/acme/app to no tracker (off)",
            "track: off",
            "ok approve @me Ship it?",
        ]
    );

    // A step for a member says which work repository's issue its words may tell of, by which
    // the plan check and the run keep it on managed machines.
    let unnamed = "put issue=corp.ghe.com/acme/app#497 on the step that does its work";
    for (issue, missing) in [("", true), ("issue=acme/app#497 ", false)] {
        let plan = format!("track: off\nfix @ghost:app {issue}Rotate the corp keys");
        let plan = format!("// Not tracked on GitHub: the owner mapped it to off\n{plan}");
        let (drafted, prompts) = draft_for_issue(home.path(), &["--issue", ADDRESS], &plan);
        assert_eq!(
            drafted.stderr.contains(unnamed) || drafted.stdout.contains(unnamed),
            missing,
            "{}{}",
            drafted.stdout,
            drafted.stderr
        );
        let told = "corp.ghe.com/acme/app is a work repository, and any step's words may tell";
        assert!(prompts.unwrap().contains(told));
    }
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

/// Runs git in `dir`, and answers what it printed.
fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "core.autocrlf=false", "-c", "core.safecrlf=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// Links acme/app, acme/web and acme/docs to profile planner, as folders app, web and docs.
/// The first two have plan conventions, whose text says CONVENTIONS-OF-APP and
/// CONVENTIONS-OF-WEB. Project shop is of acme/app, and project site of acme/docs.
/// Answers the line a draft's header has for app's conventions, then for web's.
fn linked_with_projects(home: &Path) -> [String; 2] {
    use proofkin::github::{Repo, RepoStore};
    use proofkin::project::{Project, ProjectStore};

    planner_profile(home);
    let profile = proofkin::Profile::open_in(&home.join("profiles"), "planner").unwrap();
    let link = |name: &str, conventions: Option<&str>| {
        let path = home.join("clones").join(name);
        std::fs::create_dir_all(path.join(".proofkin")).unwrap();
        std::fs::write(path.join("README.md"), name).unwrap();
        if let Some(text) = conventions {
            std::fs::write(path.join(proofkin::plan::conventions::FILE), text).unwrap();
        }
        git(&path, &["init", "-q"]);
        git(&path, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        git(&path, &["add", "-A"]);
        git(&path, &["commit", "-q", "-m", "Start"]);
        Repo {
            name: name.into(),
            slug: format!("acme/{name}"),
            host: "github.com".into(),
            path,
            branch: "main".into(),
        }
    };
    let app = link(
        "app",
        Some("---\nchecks: ci\nverify: fmt\n---\nCONVENTIONS-OF-APP\n"),
    );
    let web = link("web", Some("---\nverify: lint\n---\nCONVENTIONS-OF-WEB\n"));
    let header = [&app, &web].map(|repo| {
        let commit = git(&repo.path, &["rev-parse", "HEAD"]);
        format!(
            "// Drafted with the plan conventions of {} at {} (main)\n",
            repo.slug,
            &commit[..7]
        )
    });
    RepoStore {
        repos: vec![app, web, link("docs", None)],
    }
    .save(&profile.repos_path())
    .unwrap();
    ProjectStore::update(&profile.projects_path(), |store| {
        for (name, repo) in [("shop", "acme/app"), ("site", "acme/docs")] {
            store.set(Project::new(name, &[repo.to_owned()], &[], None)?);
        }
        Ok(())
    })
    .unwrap();
    header
}

const GHOST_GOAL: &str = "Fix the bug on ghost's app";
const GHOST_FIRST: &str = "// Drafted by claude (fake-planner): Fix the bug on ghost's app\n";
const APP_APPLIED: &str =
    "// Plan conventions of app (acme/app, .proofkin/plan-conventions.md) applied\n";

/// Issue #4421: the profile links repositories with plan conventions, and the draft is for a
/// project of another, which has none. Neither the prompt, the draft's first lines nor its
/// steps have anything of theirs, though the step's folder has the name of one of them. Nor
/// when only the plan to change names the project, whose line the draft keeps.
#[test]
fn a_draft_for_a_project_without_conventions_has_none_of_the_other_linked_repositories() {
    let home = tempfile::tempdir().unwrap();
    linked_with_projects(home.path());
    let drafted = draft(home.path(), &[GHOST_GOAL, "--project", "site"]);
    assert_eq!(
        drafted.stdout,
        format!("{GHOST_FIRST}project: site\nfix @ghost:app Fix the bug\n"),
        "{}",
        drafted.stderr
    );

    let file = home.path().join("site.plan");
    std::fs::write(&file, "project: site\nfix @ghost:app Fix the bug\n").unwrap();
    let file = file.to_str().unwrap();
    let changed = draft(
        home.path(),
        &[GHOST_GOAL, "--from", file, "--note", "Say it shorter"],
    );
    assert_eq!(
        changed.stdout,
        format!("{GHOST_FIRST}project: site\nfix @ghost:app Fix the bug\n"),
        "{}",
        changed.stderr
    );
}

/// Issue #4421: a note that asks to drop the plan's project gets a plan in no project, drafted
/// with every linked repository's plan conventions, and no warning that the line went.
#[test]
fn a_redraft_told_to_drop_its_project_is_drafted_in_none() {
    let home = tempfile::tempdir().unwrap();
    let [app, web] = linked_with_projects(home.path());
    let file = home.path().join("site.plan");
    std::fs::write(&file, "project: site\nfix @ghost:app Fix the bug\n").unwrap();
    let file = file.to_str().unwrap();
    let note = "Drop the project line";
    let changed = draft(home.path(), &[GHOST_GOAL, "--from", file, "--note", note]);
    assert_eq!(
        changed.stdout,
        format!(
            "{GHOST_FIRST}{app}{web}// told CONVENTIONS-OF-APP\n// told CONVENTIONS-OF-WEB\n\
             {APP_APPLIED}checks: ci\nfix @ghost:app verify=fmt Fix the bug\n"
        ),
        "{}",
        changed.stderr
    );
    assert!(
        !changed.stderr.contains("The redraft dropped"),
        "{}",
        changed.stderr
    );
}

/// Issue #4421: a draft for a project whose repository has plan conventions follows those,
/// and has none of the other linked repository's.
#[test]
fn a_draft_for_a_project_follows_the_conventions_of_its_own_repository_only() {
    let home = tempfile::tempdir().unwrap();
    let [app, _] = linked_with_projects(home.path());
    let drafted = draft(home.path(), &[GHOST_GOAL, "--project", "shop"]);
    assert_eq!(
        drafted.stdout,
        format!(
            "{GHOST_FIRST}{app}project: shop\n// told CONVENTIONS-OF-APP\n\
             {APP_APPLIED}checks: ci\nfix @ghost:app verify=fmt Fix the bug\n"
        ),
        "{}",
        drafted.stderr
    );
}

/// Issue #4421: a draft for no project is told every linked repository's plan conventions, as
/// before, though the profile has projects.
#[test]
fn a_draft_for_no_project_is_told_the_conventions_of_every_linked_repository() {
    let home = tempfile::tempdir().unwrap();
    let [app, web] = linked_with_projects(home.path());
    let drafted = draft(home.path(), &[GHOST_GOAL]);
    assert_eq!(
        drafted.stdout,
        format!(
            "{GHOST_FIRST}{app}{web}// told CONVENTIONS-OF-APP\n// told CONVENTIONS-OF-WEB\n\
             {APP_APPLIED}checks: ci\nfix @ghost:app verify=fmt Fix the bug\n"
        ),
        "{}",
        drafted.stderr
    );
}

/// Adds project far, of acme/far on `host`, which only peers hold: profile planner links no
/// clone of it (see [`linked_with_projects`] for those it links).
fn with_far_project(home: &Path, host: &str) {
    use proofkin::project::{Project, ProjectStore};

    linked_with_projects(home);
    let profile = proofkin::Profile::open_in(&home.join("profiles"), "planner").unwrap();
    ProjectStore::update(&profile.projects_path(), |store| {
        store.set(Project::new(
            "far",
            &[format!("{host}/acme/far")],
            &[],
            None,
        )?);
        Ok(())
    })
    .unwrap();
}

/// Connect a repository's own copy of acme/far on `host`, as folder app, with plan
/// `conventions` on origin's main only: its working copy is a commit behind, and has none.
/// Answers the commit origin's main is at.
fn far_copy(home: &Path, host: &str, conventions: Option<&str>) -> String {
    use proofkin::github::{Repo, RepoStore};

    let reading = home.join("profiles/planner/repo-connect/reading");
    let path = reading.join("repos").join("app");
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(path.join("README.md"), "far").unwrap();
    git(&path, &["init", "-q"]);
    git(&path, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    git(&path, &["add", "-A"]);
    git(&path, &["commit", "-q", "-m", "Start"]);
    if let Some(text) = conventions {
        std::fs::create_dir_all(path.join(".proofkin")).unwrap();
        std::fs::write(path.join(proofkin::plan::conventions::FILE), text).unwrap();
        git(&path, &["add", "-A"]);
        git(&path, &["commit", "-q", "-m", "Conventions"]);
    }
    let commit = git(&path, &["rev-parse", "HEAD"]);
    git(&path, &["update-ref", "refs/remotes/origin/main", &commit]);
    if conventions.is_some() {
        git(&path, &["reset", "-q", "--hard", "HEAD~1"]);
    }
    RepoStore {
        repos: vec![Repo {
            name: "app".into(),
            slug: "acme/far".into(),
            host: host.into(),
            path,
            branch: "main".into(),
        }],
    }
    .save(&reading.join("repos.json"))
    .unwrap();
    commit
}

const FAR_UNREAD: &str =
    "// Drafted without the plan conventions of acme/far, which weren't read: ";

/// Issue #4421: only peers hold the project's repository. The draft follows the plan
/// conventions of the copy Connect a repository reads, at origin's commit, which its first
/// lines name. The same draft for no project has nothing of that copy, as before.
#[test]
fn a_draft_for_a_repository_only_peers_hold_follows_the_conventions_of_connects_copy() {
    let home = tempfile::tempdir().unwrap();
    with_far_project(home.path(), "github.com");
    let commit = far_copy(
        home.path(),
        "github.com",
        Some("---\nverify: spell\n---\nCONVENTIONS-OF-FAR\n"),
    );
    let drafted = draft(home.path(), &[GHOST_GOAL, "--project", "far"]);
    assert_eq!(
        drafted.stdout,
        format!(
            "{GHOST_FIRST}// Drafted with the plan conventions of acme/far at {} (origin/main)\n\
             project: far\n// told CONVENTIONS-OF-FAR\n\
             // Plan conventions of app (acme/far, .proofkin/plan-conventions.md) applied\n\
             fix @ghost:app verify=spell Fix the bug\n",
            &commit[..7]
        ),
        "{}",
        drafted.stderr
    );

    let none = draft(home.path(), &[GHOST_GOAL]);
    assert!(
        none.stdout.contains("CONVENTIONS-OF-APP") && !none.stdout.contains("acme/far"),
        "{}",
        none.stdout
    );
    assert!(!none.stderr.contains("acme/far"), "{}", none.stderr);
}

/// Issue #4421: Connect's copy of the repository only peers hold was read and has no plan
/// conventions. The draft has none, of the linked repositories' neither, and doesn't say that
/// any weren't read.
#[test]
fn a_draft_for_a_repository_only_peers_hold_that_has_no_conventions_says_nothing_of_them() {
    let home = tempfile::tempdir().unwrap();
    with_far_project(home.path(), "github.com");
    far_copy(home.path(), "github.com", None);
    let drafted = draft(home.path(), &[GHOST_GOAL, "--project", "far"]);
    assert_eq!(
        drafted.stdout,
        format!("{GHOST_FIRST}project: far\nfix @ghost:app Fix the bug\n"),
        "{}",
        drafted.stderr
    );
}

/// Issue #4421: with no copy to read of the repository only peers hold, the draft goes on and
/// its first lines say its plan conventions weren't read, and why; so when Connect's folder of
/// it is gone. A draft that changes that plan says it once, not twice.
#[test]
fn a_draft_for_a_repository_only_peers_hold_says_when_there_was_no_copy_to_read() {
    let home = tempfile::tempdir().unwrap();
    with_far_project(home.path(), "github.com");
    let no_copy = format!(
        "{GHOST_FIRST}{FAR_UNREAD}no clone of it is linked here, and Connect a repository has \
         no copy of it\nproject: far\nfix @ghost:app Fix the bug\n"
    );
    let drafted = draft(home.path(), &[GHOST_GOAL, "--project", "far"]);
    assert_eq!(drafted.stdout, no_copy, "{}", drafted.stderr);

    far_copy(home.path(), "github.com", None);
    let copy = home
        .path()
        .join("profiles/planner/repo-connect/reading/repos/app");
    std::fs::rename(&copy, home.path().join("moved")).unwrap();
    let gone = draft(home.path(), &[GHOST_GOAL, "--project", "far"]);
    assert_eq!(gone.stdout, no_copy, "{}", gone.stderr);

    let file = home.path().join("far.plan");
    std::fs::write(&file, &drafted.stdout).unwrap();
    let file = file.to_str().unwrap();
    let changed = draft(
        home.path(),
        &[GHOST_GOAL, "--from", file, "--note", "Say it shorter"],
    );
    assert_eq!(
        changed.stdout.matches(FAR_UNREAD).count(),
        1,
        "{}{}",
        changed.stdout,
        changed.stderr
    );
}

/// Issue #4421: plan conventions that are there but can't be used, and a work repository's copy
/// on a personal machine, which no one may read there (#2311), aren't taken for none: the
/// draft's first lines say they weren't read, and its warnings say why in full.
#[test]
fn a_draft_says_when_connects_copy_of_a_repository_only_peers_hold_couldnt_be_read() {
    for (host, conventions, said, warned) in [
        (
            "github.com",
            "---\nchecks: sometimes\n---\nCONVENTIONS-OF-FAR\n",
            "its .proofkin/plan-conventions.md can't be used",
            "Plan conventions left out: app (acme/far): .proofkin/plan-conventions.md: checks:",
        ),
        (
            "corp.ghe.com",
            "---\nverify: spell\n---\nCONVENTIONS-OF-FAR\n",
            "Connect a repository's copy of it can't be read on this machine",
            "Plan conventions left out: corp.ghe.com/acme/far is a work repository",
        ),
    ] {
        let home = tempfile::tempdir().unwrap();
        with_far_project(home.path(), host);
        proofkin::Profile::open_in(&home.path().join("profiles"), "planner")
            .unwrap()
            .set_device(Some(proofkin::device::Management::Personal))
            .unwrap();
        far_copy(home.path(), host, Some(conventions));
        let drafted = draft(home.path(), &[GHOST_GOAL, "--project", "far"]);
        assert_eq!(
            drafted.stdout,
            format!("{GHOST_FIRST}{FAR_UNREAD}{said}\nproject: far\nfix @ghost:app Fix the bug\n"),
            "{}",
            drafted.stderr
        );
        assert!(drafted.stderr.contains(warned), "{}", drafted.stderr);
    }
}

/// What the check of `plan` says of it, as `schedule add` runs it with no web UI.
fn checked(home: &Path, plan: &str) -> String {
    let file = home.join("checked.plan");
    std::fs::write(&file, plan).unwrap();
    let out = Command::new(EXE)
        .env("PROOFKIN_HOME", home)
        .env("PROOFKIN_SECRET_STORE", "file")
        .stdin(Stdio::null())
        .args(["schedule", "add", "nightly", "--when", "daily 02:00"])
        .args(["--plan", file.to_str().unwrap(), "--profile", "planner"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(stderr.contains("ghost"), "the plan is checked: {stderr}");
    stderr
}

/// Issue #4421: the plan check holds a plan in a project to the plan conventions of that
/// project's repositories only: none for site, and app's for shop, as for the same plan in no
/// project.
#[test]
fn the_check_of_a_plan_uses_the_conventions_of_its_projects_repositories_only() {
    let home = tempfile::tempdir().unwrap();
    linked_with_projects(home.path());
    let warned = |project: &str| {
        let plan = format!("{project}track: off\nchecks: local\nfix @ghost:app Fix the bug\n");
        checked(home.path(), &plan).contains("the plan conventions of app (acme/app)")
    };
    assert!(warned(""), "a plan in no project");
    assert!(warned("project: shop\n"), "a plan in acme/app's project");
    assert!(!warned("project: site\n"), "a plan in another's project");
}

/// Issue #4421: the plan check warns of each repository of the plan's project whose plan
/// conventions weren't read, and why, as a draft's first lines do: with no copy of it, and with
/// a copy whose conventions can't be used, whose error it gives too. It says nothing of them for
/// a plan in no project, nor of a repository that was read and has none.
#[test]
fn the_check_of_a_plan_names_its_projects_repositories_whose_conventions_werent_read() {
    const UNREAD: &str =
        "Warning: Checked without the plan conventions of acme/far, which weren't read: ";
    let home = tempfile::tempdir().unwrap();
    with_far_project(home.path(), "github.com");
    let check = |project: &str| {
        let plan = format!("{project}track: off\nfix @ghost:app Fix the bug\n");
        checked(home.path(), &plan)
    };
    let said = check("project: far\n");
    let no_copy = format!(
        "{UNREAD}no clone of it is linked here, and Connect a repository has no copy of it\n"
    );
    assert_eq!(said.matches(&no_copy).count(), 1, "{said}");
    for project in ["", "project: site\n"] {
        let said = check(project);
        assert!(!said.contains("weren't read"), "{project}{said}");
    }

    far_copy(
        home.path(),
        "github.com",
        Some("---\nchecks: sometimes\n---\n"),
    );
    let copy = home
        .path()
        .join("profiles/planner/repo-connect/reading/repos/app");
    git(&copy, &["reset", "-q", "--hard", "origin/main"]);
    let said = check("project: far\n");
    let unusable = format!("{UNREAD}its .proofkin/plan-conventions.md can't be used\n");
    assert_eq!(said.matches(&unusable).count(), 1, "{said}");
    let why = "Warning: Plan conventions left out: app (acme/far): \
               .proofkin/plan-conventions.md: checks:";
    assert_eq!(said.matches(why).count(), 1, "{said}");
    let said = check("");
    assert!(!said.contains("Plan conventions left out"), "{said}");
}

/// Issue #4421: the plan check of a project whose repository only peers hold reads the shared
/// docs of Connect's copy too: it warns of a step that changes the CHANGELOG.md that
/// repository doesn't have, as for a linked one (#2487).
#[test]
fn the_check_of_a_plan_warns_of_shared_docs_a_repository_only_peers_hold_doesnt_have() {
    let home = tempfile::tempdir().unwrap();
    with_far_project(home.path(), "github.com");
    far_copy(
        home.path(),
        "github.com",
        Some("---\nchecks: local\n---\nCONVENTIONS-OF-FAR\n"),
    );
    let copy = home
        .path()
        .join("profiles/planner/repo-connect/reading/repos/app");
    git(&copy, &["reset", "-q", "--hard", "origin/main"]);
    let said = checked(
        home.path(),
        "project: far\ntrack: off\nfix @ghost:app Add an entry to CHANGELOG.md\n",
    );
    assert!(
        said.contains("changes CHANGELOG.md, which acme/far's branch doesn't have"),
        "{said}"
    );
}
