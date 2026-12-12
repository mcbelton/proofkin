//! The claims gate, scripts/evidence.py, refuses claims without an id of their own.

use std::path::Path;
use std::process::{Command, Output};

/// The Python the gate runs on: `python3` as CI runs it, else `python`.
fn python() -> Option<&'static str> {
    ["python3", "python"].into_iter().find(|name| {
        Command::new(name)
            .arg("--version")
            .output()
            .is_ok_and(|out| out.status.success())
    })
}

/// Runs a copy of the gate with `args` in a temporary repository whose claims file is `claims`,
/// so it never runs cargo on this repository. None (and a note) when there is no Python.
fn gate(claims: &str, args: &[&str]) -> Option<Output> {
    gate_with(&[("evidence/claims.json", claims)], args)
}

/// [`gate`], in a temporary repository holding `files` (path, content).
fn gate_with(files: &[(&str, &str)], args: &[&str]) -> Option<Output> {
    gate_in(files, args, None).map(|(out, _)| out)
}

/// A stand-in for cargo, run through PROOFKIN_CARGO: it logs its arguments to cargo-args.log,
/// has nextest only when FAKE_NEXTEST is `installed`, writes junit.xml where nextest writes its
/// JUnit file (and fails, as nextest does, when a test in it failed), and prints cargo-test.log
/// for `cargo test`.
const FAKE_CARGO: &str = r#"import os, shutil, sys
here = os.path.dirname(os.path.abspath(__file__))
args = sys.argv[1:]
with open(os.path.join(here, "cargo-args.log"), "a") as log:
    print(" ".join(args), file=log)
if args[:1] == ["nextest"]:
    if os.environ.get("FAKE_NEXTEST") != "installed":
        print("error: no such command: `nextest`", file=sys.stderr)
        sys.exit(101)
    if args[1:] == ["--version"]:
        print("cargo-nextest 0.9.100")
        sys.exit(0)
    junit = os.path.join(os.environ.get("CARGO_TARGET_DIR") or "target", "nextest", "evidence")
    os.makedirs(junit, exist_ok=True)
    shutil.copy(os.path.join(here, "junit.xml"), os.path.join(junit, "junit.xml"))
    with open(os.path.join(here, "junit.xml")) as saved:
        failed = "<failure" in saved.read()
    print("Summary [  40.000s] 1 test failed" if failed else "Summary [  40.000s] all passed")
    sys.exit(100 if failed else 0)
elif args[:1] == ["test"]:
    with open(os.path.join(here, "cargo-test.log")) as out:
        sys.stdout.write(out.read())
else:
    sys.exit(2)
"#;

/// [`gate_with`], also returning the repository. With `nextest` set, the gate runs the
/// [`FAKE_CARGO`] instead of cargo, with nextest installed or not.
fn gate_in(
    files: &[(&str, &str)],
    args: &[&str],
    nextest: Option<bool>,
) -> Option<(Output, tempfile::TempDir)> {
    let Some(python) = python() else {
        eprintln!("skipping: no python3 or python on PATH to run scripts/evidence.py");
        return None;
    };
    let repo = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(repo.path().join("scripts")).unwrap();
    std::fs::create_dir_all(repo.path().join("evidence")).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/evidence.py");
    std::fs::copy(script, repo.path().join("scripts/evidence.py")).unwrap();
    for (path, content) in files {
        let path = repo.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    let mut command = Command::new(python);
    command
        .arg("scripts/evidence.py")
        .args(args)
        .current_dir(repo.path());
    if let Some(nextest) = nextest {
        std::fs::write(repo.path().join("fake_cargo.py"), FAKE_CARGO).unwrap();
        let launcher = if cfg!(windows) {
            let launcher = repo.path().join("cargo.cmd");
            let body = format!("@{python} \"%~dp0fake_cargo.py\" %*\r\n");
            std::fs::write(&launcher, body).unwrap();
            launcher
        } else {
            let launcher = repo.path().join("cargo");
            let body =
                format!("#!/bin/sh\nexec {python} \"$(dirname \"$0\")/fake_cargo.py\" \"$@\"\n");
            std::fs::write(&launcher, body).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755))
                    .unwrap();
            }
            launcher
        };
        command
            .env("PROOFKIN_CARGO", launcher)
            .env(
                "FAKE_NEXTEST",
                if nextest { "installed" } else { "missing" },
            )
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("CARGO_BUILD_BUILD_DIR");
    }
    Some((command.output().unwrap(), repo))
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The same four tests as `cargo test` prints them and as nextest's JUnit file has them.
const CARGO_TEST_OUTPUT: &str = "     Running unittests src/lib.rs (target/debug/deps/proofkin-01)\n\n\
    running 1 test\n\
    test shares::tests::a_share_is_listed ... ok\n\n\
    test result: ok. 1 passed; 0 failed\n\n\
    \x20    Running unittests src/main.rs (target/debug/deps/proofkin-23)\n\n\
    running 1 test\n\
    test tests::parses_args ... ok\n\n\
    test result: ok. 1 passed; 0 failed\n\n\
    \x20    Running tests/agents.rs (target/debug/deps/agents-45)\n\n\
    running 2 tests\n\
    test a_quick_one ... ok\n\
    test a_slow_one ... ok\n\n\
    test result: ok. 2 passed; 0 failed\n";

const NEXTEST_JUNIT: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<testsuites name="nextest-run" tests="4" failures="0" errors="0" time="38.9">
  <testsuite name="proofkin" tests="1" disabled="0" errors="0" failures="0">
    <testcase name="shares::tests::a_share_is_listed" classname="proofkin" time="0.120"/>
  </testsuite>
  <testsuite name="proofkin::bin/proofkin" tests="1" disabled="0" errors="0" failures="0">
    <testcase name="tests::parses_args" classname="proofkin::bin/proofkin" time="0.010"/>
  </testsuite>
  <testsuite name="proofkin::agents" tests="2" disabled="0" errors="0" failures="0">
    <testcase name="a_quick_one" classname="proofkin::agents" time="0.250"/>
    <testcase name="a_slow_one" classname="proofkin::agents" time="38.500"/>
  </testsuite>
</testsuites>
"#;

const FOUR_TESTS_CLAIM: &str = r#"{"claims": [{"id": "RUN-1", "area": "a", "claim": "Four tests.",
    "tests": ["lib::shares::a_share_is_listed", "bin::parses_args",
              "agents::a_quick_one", "agents::a_slow_one"]}]}"#;

fn report(repo: &Path) -> serde_json::Value {
    let report = std::fs::read_to_string(repo.join("target/evidence/report.json")).unwrap();
    serde_json::from_str(&report).unwrap()
}

fn cargo_args(repo: &Path) -> Vec<String> {
    std::fs::read_to_string(repo.join("cargo-args.log"))
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn the_gate_reads_nextests_junit_results_with_the_same_test_ids_and_lists_the_slowest() {
    let files = [
        ("evidence/claims.json", FOUR_TESTS_CLAIM),
        ("junit.xml", NEXTEST_JUNIT),
        ("cargo-test.log", CARGO_TEST_OUTPUT),
    ];
    let Some((out, repo)) = gate_in(&files, &["--no-gates"], Some(true)) else {
        return;
    };
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    assert_eq!(
        cargo_args(repo.path()),
        [
            "nextest --version",
            "nextest run --locked --no-fail-fast --profile evidence --color never",
        ],
        "{text}"
    );
    // The claim names the ids `cargo test` gives, and every test proves it.
    assert!(
        text.contains("PASS: 1/1 claims proven, 4/4 tests passed"),
        "{text}"
    );
    assert!(!text.contains("ORPHAN"), "{text}");
    let report = report(repo.path());
    assert_eq!(report["meta"]["test_runner"], "cargo-nextest 0.9.100");
    let slowest: Vec<&str> = report["slowest_tests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|test| test["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        slowest,
        [
            "agents::a_slow_one",
            "agents::a_quick_one",
            "lib::shares::a_share_is_listed",
            "bin::parses_args",
        ]
    );
    assert_eq!(report["slowest_tests"][0]["seconds"], 38.5);
    assert!(text.contains("The 4 slowest tests:"), "{text}");
    assert!(text.contains("38.50 s  agents::a_slow_one"), "{text}");
    let markdown = std::fs::read_to_string(repo.path().join("target/evidence/report.md")).unwrap();
    assert!(markdown.contains("## Slowest tests"), "{markdown}");
    assert!(
        markdown.contains("| `agents::a_slow_one` | 38.50 |"),
        "{markdown}"
    );

    // A failed test in a saved JUnit file is a TEST FAILED line with its id and output.
    let failing = NEXTEST_JUNIT.replace(
        r#"<testcase name="a_slow_one" classname="proofkin::agents" time="38.500"/>"#,
        r#"<testcase name="a_slow_one" classname="proofkin::agents" time="38.500">
      <failure type="test failure">thread 'a_slow_one' panicked at tests/agents.rs:9:5</failure>
      <system-err>left: 1, right: 2</system-err>
    </testcase>"#,
    );
    let files = [
        ("evidence/claims.json", FOUR_TESTS_CLAIM),
        ("junit.xml", failing.as_str()),
    ];
    let args = ["--no-gates", "--test-output", "junit.xml"];
    let Some(out) = gate_with(&files, &args) else {
        return;
    };
    let text = stdout(&out);
    assert!(!out.status.success(), "{text}");
    assert!(
        text.contains("TEST FAILED            agents::a_slow_one"),
        "{text}"
    );
    assert!(text.contains("---- a_slow_one stdout ----"), "{text}");
    assert!(
        text.contains("thread 'a_slow_one' panicked at tests/agents.rs:9:5"),
        "{text}"
    );
    assert!(text.contains("left: 1, right: 2"), "{text}");
    assert!(text.contains("3/4 tests passed"), "{text}");
}

#[test]
fn the_gate_runs_nextest_where_installed_and_falls_back_to_cargo_test() {
    let files = [
        ("evidence/claims.json", FOUR_TESTS_CLAIM),
        ("junit.xml", NEXTEST_JUNIT),
        ("cargo-test.log", CARGO_TEST_OUTPUT),
    ];
    let cargo_test = "test --locked --no-fail-fast --color never";
    let Some((out, repo)) = gate_in(&files, &["--no-gates"], Some(false)) else {
        return;
    };
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    assert_eq!(
        cargo_args(repo.path()),
        ["nextest --version", cargo_test],
        "{text}"
    );
    assert!(
        text.contains("PASS: 1/1 claims proven, 4/4 tests passed"),
        "{text}"
    );
    assert!(!text.contains("slowest tests"), "{text}");
    assert_eq!(report(repo.path())["meta"]["test_runner"], "cargo test");
    let markdown = std::fs::read_to_string(repo.path().join("target/evidence/report.md")).unwrap();
    assert!(
        markdown.contains("Not timed: `cargo test` doesn't time each test"),
        "{markdown}"
    );

    // --cargo-test runs `cargo test` even where nextest is installed.
    let (out, repo) = gate_in(&files, &["--no-gates", "--cargo-test"], Some(true)).unwrap();
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    assert_eq!(cargo_args(repo.path()), [cargo_test], "{text}");
    assert!(
        text.contains("PASS: 1/1 claims proven, 4/4 tests passed"),
        "{text}"
    );
}

/// The four tests of [`NEXTEST_JUNIT`] in the JUnit files of two halves of them, as nextest's
/// `--partition count:1/2` and `count:2/2` write them: the library's test and one of agents'
/// in the first, the binary's and the other in the second.
const FIRST_HALF_JUNIT: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<testsuites name="nextest-run" tests="2" failures="0" errors="0" time="1.2">
  <testsuite name="proofkin" tests="1" disabled="0" errors="0" failures="0">
    <testcase name="shares::tests::a_share_is_listed" classname="proofkin" time="0.120"/>
  </testsuite>
  <testsuite name="proofkin::agents" tests="1" disabled="0" errors="0" failures="0">
    <testcase name="a_quick_one" classname="proofkin::agents" time="0.250"/>
  </testsuite>
</testsuites>
"#;

const SECOND_HALF_JUNIT: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<testsuites name="nextest-run" tests="2" failures="0" errors="0" time="38.6">
  <testsuite name="proofkin::bin/proofkin" tests="1" disabled="0" errors="0" failures="0">
    <testcase name="tests::parses_args" classname="proofkin::bin/proofkin" time="0.010"/>
  </testsuite>
  <testsuite name="proofkin::agents" tests="1" disabled="0" errors="0" failures="0">
    <testcase name="a_slow_one" classname="proofkin::agents" time="38.500"/>
  </testsuite>
</testsuites>
"#;

/// `junit` with its test `name` failed, panicking as `thread '<name>' panicked`.
fn failed_in(junit: &str, name: &str) -> String {
    let start = junit
        .find(&format!("<testcase name=\"{name}\""))
        .unwrap_or_else(|| panic!("{name} in {junit}"));
    let end = start + junit[start..].find("/>").unwrap();
    format!(
        "{}><failure type=\"test failure\">thread '{name}' panicked</failure></testcase>{}",
        &junit[..end],
        &junit[end + 2..]
    )
}

/// The gates report.json lists, with whether each passed.
fn gates(report: &serde_json::Value) -> Vec<(String, bool)> {
    report["gates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|gate| {
            let name = gate["gate"].as_str().unwrap().to_owned();
            (name, gate["ok"].as_bool().unwrap())
        })
        .collect()
}

/// Issue #2059: as windows.yml's test-windows runs it, the gate matches the claims on both
/// halves' JUnit files (`--test-output` once for each) as on one file with all the tests, and
/// reports fmt and clippy, which ran in a job of their own, as its gates (`--gate`). A test
/// that failed in the first half, or in the second, fails it with the test's id and output.
#[test]
fn the_claims_are_checked_on_both_halves_results_and_a_test_failed_in_either_half_fails_them() {
    let args = [
        "--no-gates",
        "--gate",
        "fmt=success",
        "--gate",
        "clippy=success",
        "--test-output",
        "half-1.xml",
        "--test-output",
        "half-2.xml",
    ];
    let halves = |first: &str, second: &str| {
        vec![
            ("evidence/claims.json", FOUR_TESTS_CLAIM.to_owned()),
            ("half-1.xml", first.to_owned()),
            ("half-2.xml", second.to_owned()),
        ]
    };
    let run = |files: &[(&str, String)], args: &[&str]| {
        let files: Vec<(&str, &str)> = files.iter().map(|(p, c)| (*p, c.as_str())).collect();
        gate_in(&files, args, None)
    };
    let Some((out, repo)) = run(&halves(FIRST_HALF_JUNIT, SECOND_HALF_JUNIT), &args) else {
        return;
    };
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    assert!(
        text.contains("PASS: 1/1 claims proven, 4/4 tests passed"),
        "{text}"
    );
    assert!(!text.contains("ORPHAN"), "{text}");
    let passed = report(repo.path());
    assert_eq!(
        passed["meta"]["test_runner"],
        "cargo-nextest (2 saved JUnit files)"
    );
    let all_passed = [("fmt", true), ("clippy", true), ("tests", true)];
    assert_eq!(gates(&passed), all_passed.map(|(g, ok)| (g.to_owned(), ok)));
    // The slowest tests of both halves.
    assert_eq!(passed["slowest_tests"][0]["id"], "agents::a_slow_one");
    assert_eq!(passed["slowest_tests"].as_array().unwrap().len(), 4);

    for (first, second, failed, id) in [
        (
            failed_in(FIRST_HALF_JUNIT, "a_quick_one"),
            SECOND_HALF_JUNIT.to_owned(),
            "a_quick_one",
            "agents::a_quick_one",
        ),
        (
            FIRST_HALF_JUNIT.to_owned(),
            failed_in(SECOND_HALF_JUNIT, "tests::parses_args"),
            "tests::parses_args",
            "bin::parses_args",
        ),
    ] {
        let (out, repo) = run(&halves(&first, &second), &args).unwrap();
        let text = stdout(&out);
        assert!(!out.status.success(), "{text}");
        assert!(
            text.contains(&format!("TEST FAILED            {id}")),
            "{text}"
        );
        assert!(
            text.contains(&format!("thread '{failed}' panicked")),
            "{text}"
        );
        assert!(text.contains("3/4 tests passed"), "{text}");
        let report = report(repo.path());
        let failed_ids: Vec<&str> = report["failed_tests"]
            .as_array()
            .unwrap()
            .iter()
            .map(|test| test["id"].as_str().unwrap())
            .collect();
        assert_eq!(failed_ids, [id]);
        assert_eq!(gates(&report)[2], ("tests".to_owned(), false));
    }

    // clippy failed in its job: the gate fails, naming it.
    let mut failing = args;
    failing[4] = "clippy=failure";
    let (out, repo) = run(&halves(FIRST_HALF_JUNIT, SECOND_HALF_JUNIT), &failing).unwrap();
    let text = stdout(&out);
    assert!(!out.status.success(), "{text}");
    assert!(
        text.contains("GATE FAILED            clippy (it ran elsewhere: failure)"),
        "{text}"
    );
    assert_eq!(gates(&report(repo.path()))[1], ("clippy".to_owned(), false));
}

/// Issue #2059: when a half of the tests left no results, as when its tests didn't build, or
/// left a JUnit file cut short, the gate fails and names the file, in its output and in the
/// report and summary, and still matches the claims on the other half's results.
#[test]
fn a_half_that_left_no_results_fails_the_claims_check_naming_its_file() {
    let cut = &SECOND_HALF_JUNIT[..SECOND_HALF_JUNIT.len() / 2];
    for second in [None, Some(cut)] {
        let mut files = vec![
            ("evidence/claims.json", FOUR_TESTS_CLAIM),
            ("half-1.xml", FIRST_HALF_JUNIT),
        ];
        files.extend(second.map(|junit| ("half-2.xml", junit)));
        let args = [
            "--no-gates",
            "--test-output",
            "half-1.xml",
            "--test-output",
            "half-2.xml",
        ];
        let Some((out, repo)) = gate_in(&files, &args, None) else {
            return;
        };
        let text = stdout(&out);
        assert!(!out.status.success(), "{text}");
        assert!(
            text.contains("NO TEST RESULTS        half-2.xml: "),
            "{text}"
        );
        // The first half's two tests passed; the claim lacks the other two.
        assert!(
            text.contains("FAIL: 0/1 claims proven, 2/2 tests passed"),
            "{text}"
        );
        let report = report(repo.path());
        assert_eq!(report["unread_test_outputs"][0]["file"], "half-2.xml");
        assert_eq!(gates(&report), [("tests".to_owned(), false)]);
        let summary = std::fs::read_to_string(repo.path().join("target/evidence/summary.md"))
            .unwrap()
            .replace("\r\n", "\n");
        assert!(
            summary.contains("## Test results not read\n\n- `half-2.xml`: "),
            "{summary}"
        );
    }
}

/// Issue #2059: `--partition` runs that part of the tests with nextest (its `--partition`),
/// with the gate's profile, and matches no claims: it passes when that part's tests passed,
/// and fails with the id of one that failed. Without nextest it runs nothing.
#[test]
fn the_gate_runs_one_part_of_the_tests_with_nextest_and_leaves_the_claims_to_every_parts_results() {
    let args = ["--no-gates", "--partition", "count:1/2"];
    let files = [
        ("evidence/claims.json", FOUR_TESTS_CLAIM),
        ("junit.xml", FIRST_HALF_JUNIT),
    ];
    let Some((out, repo)) = gate_in(&files, &args, Some(true)) else {
        return;
    };
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    assert_eq!(
        cargo_args(repo.path()),
        [
            "nextest --version",
            "nextest run --locked --no-fail-fast --profile evidence --color never \
             --partition count:1/2",
        ],
        "{text}"
    );
    // The claim names two tests of the other half: no claim is matched on one half.
    assert!(
        text.contains("PASS: 2/2 tests passed in part count:1/2"),
        "{text}"
    );
    assert!(
        !text.contains("claims proven") && !text.contains("ORPHAN"),
        "{text}"
    );
    assert!(!repo.path().join("target/evidence/report.json").exists());

    let failed = failed_in(FIRST_HALF_JUNIT, "a_quick_one");
    let files = [
        ("evidence/claims.json", FOUR_TESTS_CLAIM),
        ("junit.xml", failed.as_str()),
    ];
    let (out, _repo) = gate_in(&files, &args, Some(true)).unwrap();
    let text = stdout(&out);
    assert!(!out.status.success(), "{text}");
    assert!(
        text.contains("TEST FAILED            agents::a_quick_one"),
        "{text}"
    );
    assert!(
        text.contains("FAIL: 1/2 tests passed in part count:1/2"),
        "{text}"
    );

    let (out, repo) = gate_in(&files, &args, Some(false)).unwrap();
    let text = stdout(&out);
    assert!(!out.status.success(), "{text}");
    assert_eq!(cargo_args(repo.path()), ["nextest --version"], "{text}");
    assert!(
        text.contains("cargo-nextest, which isn't installed"),
        "{text}"
    );
}

#[test]
fn duplicate_claim_ids_fail_the_gate_naming_the_id_and_each_claim() {
    let claims = r#"{"claims": [
        {"id": "STAND-6", "area": "a", "claim": "Stand-ins answer from knowledge."},
        {"id": "STAND-7", "area": "a", "claim": "A stand-in proves its behavior with evals."},
        {"id": "STAND-7", "area": "a", "claim": "Stand-in releases keep their history."}
    ]}"#;
    let Some(out) = gate(claims, &[]) else { return };
    let text = stdout(&out);
    assert!(!out.status.success(), "{text}");
    let lines: Vec<&str> = text
        .lines()
        .filter(|l| l.contains("DUPLICATE CLAIM ID"))
        .collect();
    assert_eq!(lines.len(), 2, "{text}");
    assert!(lines.iter().all(|l| l.contains("STAND-7")), "{text}");
    assert!(
        lines[0].contains("A stand-in proves its behavior"),
        "{text}"
    );
    assert!(lines[1].contains("Stand-in releases keep"), "{text}");
    assert!(!text.contains("STAND-6"), "{text}");
    assert!(text.contains("nothing else was run"), "{text}");
    assert!(!text.contains("== "), "the gate ran a step: {text}");
}

#[test]
fn claims_without_an_id_fail_the_gate_naming_the_claim() {
    let claims = r#"{"claims": [
        {"id": "UPG-1", "area": "a", "claim": "Upgrades verify checksums."},
        {"area": "a", "claim": "A claim someone forgot to number."},
        {"id": " ", "area": "a", "claim": "A claim with a blank id."}
    ]}"#;
    let Some(out) = gate(claims, &[]) else { return };
    let text = stdout(&out);
    assert!(!out.status.success(), "{text}");
    let lines: Vec<&str> = text
        .lines()
        .filter(|l| l.contains("CLAIM WITHOUT ID"))
        .collect();
    assert_eq!(lines.len(), 2, "{text}");
    assert!(
        lines[0].contains("claim 2: A claim someone forgot"),
        "{text}"
    );
    assert!(
        lines[1].contains("claim 3: A claim with a blank id"),
        "{text}"
    );
    assert!(!text.contains("== "), "the gate ran a step: {text}");
}

#[test]
fn claims_with_ids_of_their_own_pass_the_id_check() {
    let claims = r#"{"claims": [
        {"id": "STAND-7", "area": "a", "claim": "One."},
        {"id": "STAND-8", "area": "a", "claim": "Two."}
    ]}"#;
    let Some(out) = gate(claims, &["--ids-only"]) else {
        return;
    };
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("PASS: 2 claims"), "{text}");
    assert!(!text.contains("CLAIM"), "{text}");
}

#[test]
fn the_gate_reads_claims_from_claims_json_and_every_file_in_evidence_claims() {
    let files = [
        (
            "evidence/claims.json",
            r#"{"claims": [{"id": "OLD-1", "area": "a", "claim": "One."}]}"#,
        ),
        (
            "evidence/claims/1051-files.json",
            r#"{"claims": [{"id": "NEW-1", "area": "a", "claim": "Two."},
                           {"id": "NEW-2", "area": "a", "claim": "Three."}]}"#,
        ),
        (
            "evidence/claims/1052-other.json",
            r#"{"claims": [{"id": "NEW-3", "area": "a", "claim": "Four."}]}"#,
        ),
        ("evidence/claims/notes.txt", "not a claims file"),
    ];
    let Some(out) = gate_with(&files, &["--ids-only"]) else {
        return;
    };
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    assert!(
        text.contains("PASS: 4 claims in evidence/claims.json, "),
        "{text}"
    );
    assert!(text.contains("evidence/claims/1051-files.json"), "{text}");
    assert!(text.contains("evidence/claims/1052-other.json"), "{text}");
    assert!(!text.contains("notes.txt"), "{text}");
}

#[test]
fn a_claim_id_used_in_two_claims_files_fails_the_gate_naming_both_files() {
    let files = [
        (
            "evidence/claims.json",
            r#"{"claims": [{"id": "OLD-1", "area": "a", "claim": "Kept in the old file."}]}"#,
        ),
        (
            "evidence/claims/1051-a.json",
            r#"{"claims": [{"id": "NEW-1", "area": "a", "claim": "From one pull request."}]}"#,
        ),
        (
            "evidence/claims/1052-b.json",
            r#"{"claims": [{"id": "NEW-2", "area": "a", "claim": "Fine."},
                           {"id": "NEW-1", "area": "a", "claim": "From another pull request."}]}"#,
        ),
    ];
    let Some(out) = gate_with(&files, &[]) else {
        return;
    };
    let text = stdout(&out);
    assert!(!out.status.success(), "{text}");
    let lines: Vec<&str> = text
        .lines()
        .filter(|l| l.contains("DUPLICATE CLAIM ID"))
        .collect();
    assert_eq!(lines.len(), 2, "{text}");
    assert!(
        lines[0].contains("NEW-1 (evidence/claims/1051-a.json, claim 1): From one pull request"),
        "{text}"
    );
    assert!(
        lines[1].contains("NEW-1 (evidence/claims/1052-b.json, claim 2): From another pull"),
        "{text}"
    );
    assert!(text.contains("nothing else was run"), "{text}");
    assert!(!text.contains("== "), "the gate ran a step: {text}");
}

#[test]
fn a_new_test_named_only_in_a_claims_file_of_its_own_passes_the_gate() {
    let output = "     Running tests/evidence.rs (target/debug/deps/evidence-0123)\n\n\
                  running 2 tests\n\
                  test old_test ... ok\n\
                  test new_test ... ok\n\n\
                  test result: ok. 2 passed; 0 failed\n";
    let old = r#"{"claims": [{"id": "OLD-1", "area": "a", "claim": "Old.",
                               "tests": ["evidence::old_test"]}]}"#;
    let new = r#"{"claims": [{"id": "NEW-1", "area": "a", "claim": "New.",
                               "tests": ["evidence::new_test"]}]}"#;
    let args = ["--no-gates", "--test-output", "cargo-test.log"];

    let with_file = [
        ("cargo-test.log", output),
        ("evidence/claims.json", old),
        ("evidence/claims/1051-new.json", new),
    ];
    let Some(out) = gate_with(&with_file, &args) else {
        return;
    };
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    assert!(
        text.contains("PASS: 2/2 claims proven, 2/2 tests passed"),
        "{text}"
    );
    assert!(!text.contains("ORPHAN"), "{text}");

    let without = [("cargo-test.log", output), ("evidence/claims.json", old)];
    let out = gate_with(&without, &args).unwrap();
    let text = stdout(&out);
    assert!(!out.status.success(), "{text}");
    assert!(
        text.contains("ORPHAN TEST            evidence::new_test"),
        "{text}"
    );
}

#[test]
fn the_summary_for_ci_has_the_gates_counts_and_only_unproven_claims_and_stays_small() {
    // As many claims as the repository has, each with a long statement, so the full report
    // passes GitHub's 1024 KB step-summary limit as the repository's does.
    let statement = "A claim that this test makes long, as the repository's are. ".repeat(40);
    let mut cases = String::new();
    let mut claims = Vec::new();
    for i in 0..500_u32 {
        let time = f64::from(i) / 100.0;
        if i == 42 {
            let output: Vec<String> = (1..=50).map(|n| format!("output line {n}")).collect();
            cases += &format!(
                r#"<testcase name="t042" classname="proofkin::agents" time="{time}">
      <failure type="test failure">{}</failure>
    </testcase>
"#,
                output.join("\n")
            );
        } else {
            cases += &format!(
                r#"<testcase name="t{i:03}" classname="proofkin::agents" time="{time}"/>
"#
            );
        }
        claims.push(serde_json::json!({
            "id": format!("SUM-{i:03}"), "area": "a",
            "claim": format!("{i}: {statement}"),
            "tests": [format!("agents::t{i:03}")],
        }));
    }
    cases += r#"<testcase name="orphan" classname="proofkin::agents" time="0"/>"#;
    claims.push(serde_json::json!({
        "id": "SUM-MISSING", "area": "a", "claim": "Names a test that doesn't exist.",
        "tests": ["agents::not_a_test"],
    }));
    claims.push(serde_json::json!({
        "id": "SUM-NONE", "area": "a", "claim": "Has no evidence.",
    }));
    let junit = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<testsuites name="nextest-run">
  <testsuite name="proofkin::agents">
    {cases}
  </testsuite>
</testsuites>
"#
    );
    let claims = serde_json::json!({ "claims": claims }).to_string();
    let files = [
        ("evidence/claims.json", claims.as_str()),
        ("junit.xml", junit.as_str()),
    ];
    let args = ["--no-gates", "--test-output", "junit.xml"];
    let Some((out, repo)) = gate_in(&files, &args, None) else {
        return;
    };
    let text = stdout(&out);
    assert!(!out.status.success(), "{text}");
    let dir = repo.path().join("target/evidence");
    // The script writes the platform's line ends: CRLF on Windows.
    let read = |name: &str| {
        std::fs::read_to_string(dir.join(name))
            .unwrap()
            .replace("\r\n", "\n")
    };
    let report = read("report.md");
    let summary = read("summary.md");
    assert!(report.len() > 1024 * 1024, "{}", report.len());
    assert!(summary.len() < 64 * 1024, "{summary}");

    assert!(
        summary.starts_with("# proofkin evidence summary: FAIL"),
        "{summary}"
    );
    assert!(summary.contains("## Gates"), "{summary}");
    assert!(summary.contains("| tests | **FAIL** |"), "{summary}");
    assert!(summary.contains("| proven | 499 |"), "{summary}");
    assert!(summary.contains("| **unproven** | 3 |"), "{summary}");
    // Only the claims that aren't proven, with their evidence.
    assert!(summary.contains("## Claims not proven"), "{summary}");
    assert!(summary.contains("### SUM-042: 42: "), "{summary}");
    assert!(
        summary.contains("- test `agents::t042`: failed"),
        "{summary}"
    );
    assert!(summary.contains("### SUM-MISSING: "), "{summary}");
    assert!(
        summary.contains("- test `agents::not_a_test`: missing"),
        "{summary}"
    );
    assert!(
        summary.contains("### SUM-NONE: Has no evidence."),
        "{summary}"
    );
    for i in (0..500).filter(|&i| i != 42) {
        assert!(!summary.contains(&format!("SUM-{i:03}")), "{summary}");
    }
    // The failed test's output, cut after 30 lines as report.md cuts it.
    assert!(summary.contains("### `agents::t042`"), "{summary}");
    assert!(summary.contains("---- t042 stdout ----"), "{summary}");
    assert!(summary.contains("output line 29\n```"), "{summary}");
    assert!(!summary.contains("output line 30"), "{summary}");
    assert!(report.contains("output line 29\n```"), "{report}");
    // The 10 slowest tests, and how much evidence proves no claim.
    let slowest: Vec<&str> = summary
        .lines()
        .filter(|line| line.starts_with("| `agents::"))
        .collect();
    assert_eq!(slowest.len(), 10, "{summary}");
    assert_eq!(slowest[0], "| `agents::t499` | 4.99 |", "{summary}");
    assert!(
        summary.contains("1 test and 0 live checks prove no claim"),
        "{summary}"
    );
    let artifact = if cfg!(windows) {
        "evidence-report-windows"
    } else {
        "evidence-report"
    };
    let artifact_line = format!("is `report.md` in the run's `{artifact}` artifact.");
    assert!(
        summary.contains("The full report, every claim with its evidence, "),
        "{summary}"
    );
    assert!(summary.contains(&artifact_line), "{summary}");
}

#[test]
fn the_repositorys_claims_each_have_an_id_of_their_own() {
    let Some(python) = python() else {
        eprintln!("skipping: no python3 or python on PATH to run scripts/evidence.py");
        return;
    };
    let out = Command::new(python)
        .args(["scripts/evidence.py", "--ids-only"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stdout(&out));
}
