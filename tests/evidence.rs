//! The claims gate, scripts/evidence.py, refuses claims without an id of their own.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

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
/// has nextest only when FAKE_NEXTEST is `installed`, lists the tests in list.json for
/// `nextest list` (and fails, as when they don't build, without it), writes junit.xml where
/// nextest writes its JUnit file (and fails, as nextest does, when a test in it failed), and
/// prints cargo-test.log for `cargo test`.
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
    if args[1:2] == ["list"]:
        listing = os.path.join(here, "list.json")
        if not os.path.exists(listing):
            print("error: could not compile `proofkin`", file=sys.stderr)
            sys.exit(101)
        with open(listing) as saved:
            sys.stdout.write(saved.read())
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

/// The tests in each part of a split by time, and each part's seconds.
type Split = (Vec<Vec<(String, String)>>, Vec<f64>);

/// The tests split_by_time in scripts/evidence.py puts in each of `parts` parts, and each part's
/// seconds, for `tests` (binary id, name) with the recorded `times` (binary id, name, seconds):
/// None when it splits nothing. None (and a note) when there is no Python.
fn split_by_time(
    tests: &[(&str, &str)],
    times: &[(&str, &str, f64)],
    parts: usize,
) -> Option<Option<Split>> {
    let Some(python) = python() else {
        eprintln!("skipping: no python3 or python on PATH to run scripts/evidence.py");
        return None;
    };
    let script = "import json, sys\n\
                  sys.path.insert(0, sys.argv[1])\n\
                  import evidence\n\
                  given = json.load(sys.stdin)\n\
                  tests = [tuple(test) for test in given['tests']]\n\
                  times = {(b, n): s for b, n, s in given['times']}\n\
                  print(json.dumps(evidence.split_by_time(tests, times, given['parts'])))\n";
    let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts");
    let given = serde_json::json!({"tests": tests, "times": times, "parts": parts});
    let mut child = Command::new(python)
        .arg("-c")
        .arg(script)
        .arg(&scripts)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(given.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Some(serde_json::from_slice(&out.stdout).unwrap())
}

/// Issue #2883: split_by_time, which splits the Windows tests by main's recorded times, gives
/// parts within 2 minutes of each other on a spread of times like the Windows tests' (a few
/// over 80 s, most under a second), puts every test in exactly one part, counts a test without
/// a recorded time as the median of the others, and splits nothing when no test has a time,
/// so the parts split by name.
#[test]
fn the_tests_split_by_time_into_parts_within_two_minutes_each_test_once_and_new_ones_at_the_median()
{
    // 900 tests, as many binaries' worth: a few slow, many quick, and 40 without a time.
    let names: Vec<(String, String)> = (0..900)
        .map(|i| (format!("proofkin::t{}", i % 7), format!("test_{i:03}")))
        .collect();
    let tests: Vec<(&str, &str)> = names
        .iter()
        .map(|(b, n)| (b.as_str(), n.as_str()))
        .collect();
    let mut seed: u64 = 2883;
    let mut times = Vec::new();
    for (i, (binary, name)) in tests.iter().enumerate() {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let draw = (seed >> 33) as f64 / (1u64 << 31) as f64;
        let secs = match i % 100 {
            0 | 1 => 80.0 + 58.0 * draw,
            2..=11 => 5.0 + 25.0 * draw,
            _ => 2.0 * draw,
        };
        if i % 23 != 5 {
            times.push((*binary, *name, secs));
        }
    }
    let Some(split) = split_by_time(&tests, &times, 3) else {
        return;
    };
    let (groups, loads) = split.expect("a split by time");
    assert_eq!(groups.len(), 3);
    let mut each: Vec<(String, String)> = groups.concat();
    each.sort();
    let mut all = names.clone();
    all.sort();
    assert_eq!(each, all, "every test in exactly one part");

    let mut known: Vec<f64> = times.iter().map(|(_, _, secs)| *secs).collect();
    known.sort_by(f64::total_cmp);
    let median = (known[(known.len() - 1) / 2] + known[known.len() / 2]) / 2.0;
    for (group, load) in groups.iter().zip(&loads) {
        let sum: f64 = group
            .iter()
            .map(|(b, n)| {
                times
                    .iter()
                    .find(|(tb, tn, _)| tb == b && tn == n)
                    .map_or(median, |(_, _, secs)| *secs)
            })
            .sum();
        assert!((sum - load).abs() < 1e-6, "{sum} {load}");
    }
    let most = loads.iter().copied().fold(f64::MIN, f64::max);
    let least = loads.iter().copied().fold(f64::MAX, f64::min);
    assert!(most - least <= 120.0, "{loads:?}");

    // a 10 s, b 20 s, c 30 s, and d new, at the median, 20 s: the longest first, each to the
    // part with the least time so far. Counted as 0 s, d would join c.
    let few = [("p", "a"), ("p", "b"), ("p", "c"), ("p", "d")];
    let few_times = [("p", "a", 10.0), ("p", "b", 20.0), ("p", "c", 30.0)];
    let (groups, loads) = split_by_time(&few, &few_times, 2).unwrap().unwrap();
    let pair = |a: &str, b: &str| {
        [a, b]
            .map(|name| ("p".to_owned(), name.to_owned()))
            .to_vec()
    };
    assert_eq!(groups, [pair("c", "a"), pair("b", "d")]);
    assert_eq!(loads, [40.0, 40.0]);

    // No recorded time for any of the tests, as before main's first run records them, or only
    // for tests no longer there: no split by time.
    assert_eq!(split_by_time(&few, &[], 2), Some(None));
    assert_eq!(split_by_time(&few, &[("p", "gone", 5.0)], 2), Some(None));
}

/// Issue #4336: windows.yml's five parts, split by uneven times (one test of 4 minutes, a few
/// over a minute in one binary, most under 2 s), have every test exactly once, those without a
/// recorded time too, and recorded times within 5% of each other.
#[test]
fn five_parts_have_every_test_once_new_ones_too_and_even_times_for_uneven_tests() {
    let names: Vec<(String, String)> = (0..1500)
        .map(|i| (format!("proofkin::t{}", i / 300), format!("test_{i:04}")))
        .collect();
    let tests: Vec<(&str, &str)> = names
        .iter()
        .map(|(b, n)| (b.as_str(), n.as_str()))
        .collect();
    let is_new = |i: usize| i % 25 == 7;
    let times: Vec<(&str, &str, f64)> = tests
        .iter()
        .enumerate()
        .filter(|(i, _)| !is_new(*i))
        .map(|(i, (binary, name))| {
            let secs = match i {
                0 => 240.0,
                1..=30 => 60.0 + 2.5 * i as f64,
                _ => 0.1 + (i * 37 % 190) as f64 / 100.0,
            };
            (*binary, *name, secs)
        })
        .collect();
    let Some(split) = split_by_time(&tests, &times, 5) else {
        return;
    };
    let (groups, _) = split.expect("a split by time");
    assert_eq!(groups.len(), 5);
    let mut each: Vec<(String, String)> = groups.concat();
    each.sort();
    assert_eq!(each, names, "every test in exactly one part");

    let recorded: std::collections::HashMap<(&str, &str), f64> =
        times.iter().map(|(b, n, secs)| ((*b, *n), *secs)).collect();
    let loads: Vec<f64> = groups
        .iter()
        .map(|group| {
            group
                .iter()
                .filter_map(|(b, n)| recorded.get(&(b.as_str(), n.as_str())))
                .sum()
        })
        .collect();
    let most = loads.iter().copied().fold(f64::MIN, f64::max);
    let least = loads.iter().copied().fold(f64::MAX, f64::min);
    assert!(most <= least * 1.05, "{loads:?}");
}

/// The four tests of [`NEXTEST_JUNIT`] as `cargo nextest list --message-format json` lists them,
/// with an ignored one, which no part runs.
const NEXTEST_LIST: &str = r#"{"rust-build-meta": {}, "test-count": 5, "rust-suites": {
  "proofkin": {"binary-id": "proofkin", "testcases": {
    "shares::tests::a_share_is_listed": {"ignored": false, "filter-match": {"status": "matches"}}}},
  "proofkin::bin/proofkin": {"binary-id": "proofkin::bin/proofkin", "testcases": {
    "tests::parses_args": {"ignored": false, "filter-match": {"status": "matches"}}}},
  "proofkin::agents": {"binary-id": "proofkin::agents", "testcases": {
    "a_quick_one": {"ignored": false, "filter-match": {"status": "matches"}},
    "a_slow_one": {"ignored": false, "filter-match": {"status": "matches"}},
    "an_ignored_one": {"ignored": true,
                       "filter-match": {"status": "mismatch", "reason": "ignored"}}}}
}}"#;

/// The times of [`NEXTEST_JUNIT`]'s tests as `--save-times` writes them.
const SAVED_TIMES: &str = r#"{"tests": {
  "proofkin": {"shares::tests::a_share_is_listed": 0.12},
  "proofkin::agents": {"a_quick_one": 0.25, "a_slow_one": 38.5},
  "proofkin::bin/proofkin": {"tests::parses_args": 0.01}}}"#;

const NEXTEST_CONFIG: &str =
    "[profile.evidence]\nfail-fast = false\n\n[profile.evidence.junit]\npath = \"junit.xml\"\n";

/// The Linux build writes the filters once, alongside the archive, from the times the
/// previous join saved. Require an exact split and successful jobs even with complete JUnit.
#[test]
fn linux_splits_the_archive_from_the_joined_results_and_rejects_a_cancelled_part() {
    let ci = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join(".github/workflows/ci.yml"),
    )
    .unwrap()
    .replace("\r\n", "\n");
    let split = ci
        .split_once("python3 - <<'PY'\n")
        .unwrap()
        .1
        .split_once("\n          PY\n")
        .unwrap()
        .0
        .lines()
        .map(|line| line.strip_prefix("          ").unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n");
    let slow = r#"<testsuite name="proofkin::agents"><testcase name="a_slow_one" time="38.5"/></testsuite>"#;
    let quick = r#"<testsuite name="proofkin::agents"><testcase name="a_quick_one" time="0.25"/></testsuite>"#;
    let rest = r#"<testsuites>
      <testsuite name="proofkin"><testcase name="shares::tests::a_share_is_listed" time="0.12"/></testsuite>
      <testsuite name="proofkin::bin/proofkin"><testcase name="tests::parses_args" time="0.01"/></testsuite>
    </testsuites>"#;
    let files = [
        ("evidence/claims.json", FOUR_TESTS_CLAIM),
        ("target/evidence/tests.json", NEXTEST_LIST),
        (".config/nextest.toml", NEXTEST_CONFIG),
        (
            "target/results/linux-results-build/tests.json",
            NEXTEST_LIST,
        ),
        ("target/results/linux-results-1/junit.xml", slow),
        ("target/results/linux-results-2/junit.xml", quick),
        ("target/results/linux-results-3/junit.xml", rest),
    ];
    let join = ci.split_once("python3 scripts/evidence.py ").unwrap().1;
    let args = join
        .split_once("\n      - ")
        .unwrap()
        .0
        .replace("\\\n", " ")
        .replace('"', "")
        .replace("$FMT", "success")
        .replace("$CLIPPY", "success")
        .replace("$GATES", "success")
        .replace("$BUILD", "success");
    let run = |parts: &str, files: &[(&str, &str)]| {
        let args = args.replace("$PARTS", parts);
        gate_in(files, &args.split_whitespace().collect::<Vec<_>>(), None)
    };
    let Some((out, repo)) = run("success", &files) else {
        return;
    };
    assert!(out.status.success(), "{}", stdout(&out));
    let joined = report(repo.path());
    assert_eq!(joined["meta"]["tests_passed"], 4);
    assert_eq!(joined["claims"][0]["status"], "proven");
    let build = repo.path().join("linux-tests");
    std::fs::create_dir(&build).unwrap();
    let out = Command::new(python().unwrap())
        .current_dir(repo.path())
        .env("RUNNER_TEMP", repo.path())
        .args(["-c", &split])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    for (part, names) in [
        (1, vec!["a_slow_one"]),
        (2, vec!["a_quick_one"]),
        (
            3,
            vec!["shares::tests::a_share_is_listed", "tests::parses_args"],
        ),
    ] {
        let config = std::fs::read_to_string(build.join(format!("part-{part}.toml"))).unwrap();
        assert_eq!(config.matches("test(=").count(), names.len(), "{config}");
        for name in names {
            assert!(config.contains(&format!("test(={name})")), "{config}");
        }
    }
    for result in ["failure", "cancelled", "skipped", "timed_out"] {
        let (out, _) = run(result, &files).unwrap();
        assert!(!out.status.success(), "{}", stdout(&out));
        assert!(stdout(&out).contains(&format!("test-part (it ran elsewhere: {result})")));
    }
    let (out, _) = run("success", &files[..files.len() - 1]).unwrap();
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(stdout(&out).contains("NO TEST RESULTS"));

    // All claims still pass if a part repeats another's test. The listing must catch it.
    let mut overlap = files;
    overlap.last_mut().unwrap().1 = NEXTEST_JUNIT;
    let (out, repo) = run("success", &overlap).unwrap();
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(stdout(&out).contains("2 extra or repeated test(s)"));
    assert!(!repo.path().join("target/test-times/linux.json").exists());

    // A new test that hasn't even been claimed yet must not disappear from every part.
    let extra = NEXTEST_LIST.replace("a_quick_one", "a_new_one\": {}, \"a_quick_one");
    let mut incomplete = files;
    incomplete[3].1 = &extra;
    let (out, _) = run("success", &incomplete).unwrap();
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(stdout(&out).contains("1 missing test(s), first: proofkin::agents::a_new_one"));
}

/// Issue #2883: `--partition time:K/N --times FILE` lists the tests nextest would run and runs
/// part K of their split by the times in FILE, through a copy of the nextest config whose
/// evidence profile's default-filter names exactly that part's tests: the slow test alone in
/// the first part, the two quickest together in the third. Without recorded times (no file, or
/// none for these tests), it splits them by name, nextest's count:K/N. When the tests can't be
/// listed, it fails and runs nothing.
#[test]
fn a_part_split_by_time_runs_exactly_its_tests_and_without_times_the_split_is_by_name() {
    let run_args = "nextest run --locked --no-fail-fast --profile evidence --color never";
    let list_args = "nextest list --locked --profile evidence --color never --message-format json";
    let files = [
        ("evidence/claims.json", FOUR_TESTS_CLAIM),
        ("junit.xml", FIRST_HALF_JUNIT),
        ("list.json", NEXTEST_LIST),
        ("times.json", SAVED_TIMES),
        (".config/nextest.toml", NEXTEST_CONFIG),
    ];
    for (part, filter) in [
        (1, "(binary_id(=proofkin::agents) & (test(=a_slow_one)))"),
        (
            3,
            "(binary_id(=proofkin) & (test(=shares::tests::a_share_is_listed))) | \
             (binary_id(=proofkin::bin/proofkin) & (test(=tests::parses_args)))",
        ),
    ] {
        let spec = format!("time:{part}/3");
        let args = ["--no-gates", "--partition", &spec, "--times", "times.json"];
        let Some((out, repo)) = gate_in(&files, &args, Some(true)) else {
            return;
        };
        let text = stdout(&out);
        assert!(out.status.success(), "{text}");
        assert!(text.contains("4 tests split by time"), "{text}");
        let config = repo
            .path()
            .join("target")
            .join("evidence")
            .join(format!("nextest-part-{part}-of-3.toml"));
        let called = cargo_args(repo.path());
        assert_eq!(called[..2], ["nextest --version", list_args], "{text}");
        let given = called[2]
            .strip_prefix(&format!("{run_args} --config-file "))
            .unwrap_or_else(|| panic!("{text}"));
        assert!(
            given.ends_with(&format!("nextest-part-{part}-of-3.toml")),
            "{given}"
        );
        assert_eq!(called.len(), 3, "{text}");
        let written = std::fs::read_to_string(&config)
            .unwrap()
            .replace("\r\n", "\n");
        assert_eq!(
            written,
            NEXTEST_CONFIG.replace(
                "[profile.evidence]\n",
                &format!("[profile.evidence]\ndefault-filter = \"{filter}\"\n")
            )
        );
    }

    // No times file, or no time for any of these tests: by name, as before.
    let gone = r#"{"tests": {"proofkin::gone": {"an_old_one": 5.0}}}"#;
    for (times, lists) in [(None, false), (Some(gone), true)] {
        let mut files = vec![
            ("evidence/claims.json", FOUR_TESTS_CLAIM),
            ("junit.xml", FIRST_HALF_JUNIT),
            ("list.json", NEXTEST_LIST),
        ];
        files.extend(times.map(|times| ("times.json", times)));
        let args = [
            "--no-gates",
            "--partition",
            "time:2/3",
            "--times",
            "times.json",
        ];
        let (out, repo) = gate_in(&files, &args, Some(true)).unwrap();
        let text = stdout(&out);
        assert!(out.status.success(), "{text}");
        let by_name = format!("{run_args} --partition count:2/3");
        let expected: Vec<&str> = if lists {
            vec!["nextest --version", list_args, &by_name]
        } else {
            vec!["nextest --version", &by_name]
        };
        assert_eq!(cargo_args(repo.path()), expected, "{text}");
        assert!(text.contains("(count:2/3)"), "{text}");
    }

    // The tests don't build, so they can't be listed: the part fails without running.
    let files = [
        ("evidence/claims.json", FOUR_TESTS_CLAIM),
        ("junit.xml", FIRST_HALF_JUNIT),
        ("times.json", SAVED_TIMES),
    ];
    let args = [
        "--no-gates",
        "--partition",
        "time:1/3",
        "--times",
        "times.json",
    ];
    let (out, repo) = gate_in(&files, &args, Some(true)).unwrap();
    let text = stdout(&out);
    assert!(!out.status.success(), "{text}");
    assert_eq!(
        cargo_args(repo.path()),
        ["nextest --version", list_args],
        "{text}"
    );
    assert!(text.contains("could not compile"), "{text}");
}

/// Issue #4567: `--split N --archive DIR` lists the tests once and leaves in DIR what each part
/// needs besides the archive: its nextest config, by the recorded times as `--partition time:K/N
/// --times` writes it, none without times, and the debug information of the test binary whose
/// test reads a backtrace, not of the others (on Windows, 10 GiB together). When the tests can't
/// be listed, it fails with the reason and leaves nothing.
#[test]
fn splitting_a_shared_build_writes_each_parts_tests_and_the_debug_information_one_needs() {
    let list_args = "nextest list --locked --profile evidence --color never --message-format json";
    let args = [
        "--split",
        "3",
        "--archive",
        "shared",
        "--times",
        "times.json",
    ];
    let listing = NEXTEST_LIST
        .replace(
            r#""binary-id": "proofkin::agents","#,
            r#""binary-id": "proofkin::agents", "binary-path": "target/debug/deps/agents-1.exe","#,
        )
        .replace(
            r#""rust-suites": {"#,
            r#""rust-suites": {"proofkin::build_profiles": {"binary-id": "proofkin::build_profiles",
               "binary-path": "target/debug/deps/build_profiles-2.exe", "testcases": {}},"#,
        );
    let files = [
        ("list.json", listing.as_str()),
        ("evidence/claims.json", FOUR_TESTS_CLAIM),
        ("target/debug/deps/agents-1.pdb", "not needed"),
        ("target/debug/deps/build_profiles-2.pdb", "the symbols"),
        (".config/nextest.toml", NEXTEST_CONFIG),
        ("times.json", SAVED_TIMES),
    ];
    let Some((out, repo)) = gate_in(&files, &args, Some(true)) else {
        return;
    };
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    assert_eq!(cargo_args(repo.path()), [list_args], "{text}");
    let shared = repo.path().join("shared");
    for (part, names) in [
        (1, vec!["a_slow_one"]),
        (2, vec!["a_quick_one"]),
        (
            3,
            vec!["shares::tests::a_share_is_listed", "tests::parses_args"],
        ),
    ] {
        let config =
            std::fs::read_to_string(shared.join(format!("part-{part}-of-3.toml"))).unwrap();
        assert_eq!(config.matches("test(=").count(), names.len(), "{config}");
        for name in names {
            assert!(config.contains(&format!("test(={name})")), "{config}");
        }
    }
    let symbols = shared.join("symbols/target/debug/deps");
    assert_eq!(
        std::fs::read_to_string(symbols.join("build_profiles-2.pdb")).unwrap(),
        "the symbols"
    );
    assert_eq!(std::fs::read_dir(&symbols).unwrap().count(), 1);

    // Without times, the parts split by name: no config says otherwise, nor one that an earlier
    // split of the same folder left.
    let mut untimed = files[..5].to_vec();
    untimed.push(("shared/part-1-of-3.toml", NEXTEST_CONFIG));
    let (out, repo) = gate_in(&untimed, &args, Some(true)).unwrap();
    assert!(out.status.success(), "{}", stdout(&out));
    assert!(repo.path().join("shared/symbols").is_dir());
    assert!(!repo.path().join("shared/part-1-of-3.toml").exists());

    let (out, repo) = gate_in(&files[1..], &args, Some(true)).unwrap();
    let text = stdout(&out);
    assert!(!out.status.success(), "{text}");
    assert!(text.contains("could not compile"), "{text}");
    assert!(!repo.path().join("shared").exists(), "{text}");
}

/// Issue #4567: `--partition time:K/N --archive DIR` runs part K from the tests built in DIR,
/// unpacked into the repository with their debug information: by the config --split wrote for
/// it, else by name. It never lists the tests, nor passes nextest the Cargo options that would
/// have it build them, though they wouldn't build here.
#[test]
fn a_part_of_a_shared_build_runs_from_it_without_listing_or_compiling_the_tests() {
    let args = [
        "--no-gates",
        "--partition",
        "time:2/3",
        "--archive",
        "shared",
    ];
    let files = [
        ("evidence/claims.json", FOUR_TESTS_CLAIM),
        ("junit.xml", FIRST_HALF_JUNIT),
        (
            "shared/symbols/target/debug/deps/agents-1.pdb",
            "the symbols",
        ),
        ("shared/part-2-of-3.toml", NEXTEST_CONFIG),
    ];
    for (files, split) in [
        (&files[..], "--config-file"),
        (&files[..3], "--partition count:2/3"),
    ] {
        let Some((out, repo)) = gate_in(files, &args, Some(true)) else {
            return;
        };
        let text = stdout(&out);
        assert!(out.status.success(), "{text}");
        let called = cargo_args(repo.path());
        assert_eq!(called.len(), 2, "{called:?}");
        assert_eq!(called[0], "nextest --version");
        let run = "nextest run --no-fail-fast --profile evidence --color never --archive-file ";
        assert!(called[1].starts_with(run), "{called:?}");
        for given in [
            "tests.tar.zst --extract-to ",
            " --extract-overwrite ",
            split,
        ] {
            assert!(called[1].contains(given), "{given:?} in {called:?}");
        }
        assert_eq!(
            called[1].ends_with("part-2-of-3.toml"),
            split == "--config-file",
            "{called:?}"
        );
        assert!(!called[1].contains("--locked"), "{called:?}");
        assert_eq!(
            std::fs::read_to_string(repo.path().join("target/debug/deps/agents-1.pdb")).unwrap(),
            "the symbols"
        );
    }
}

/// Issue #2883: as test-windows runs it, `--save-times FILE` with every part's JUnit file
/// writes each test's time to FILE, by nextest's binary ids and test names, which `--times`
/// reads back. When a part's file is missing, it writes nothing, so a run that lost a part's
/// results never becomes the latest times.
#[test]
fn the_gate_saves_every_parts_test_times_and_nothing_when_a_parts_results_are_missing() {
    let args = [
        "--no-gates",
        "--test-output",
        "part-1.xml",
        "--test-output",
        "part-2.xml",
        "--save-times",
        "target/test-times/windows.json",
    ];
    let files = [
        ("evidence/claims.json", FOUR_TESTS_CLAIM),
        ("part-1.xml", FIRST_HALF_JUNIT),
        ("part-2.xml", SECOND_HALF_JUNIT),
    ];
    let Some((out, repo)) = gate_in(&files, &args, None) else {
        return;
    };
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("saved the times of 4 tests"), "{text}");
    let saved =
        std::fs::read_to_string(repo.path().join("target/test-times/windows.json")).unwrap();
    let saved: serde_json::Value = serde_json::from_str(&saved).unwrap();
    let expected: serde_json::Value = serde_json::from_str(SAVED_TIMES).unwrap();
    assert_eq!(saved, expected);

    let (out, repo) = gate_in(&files[..2], &args, None).unwrap();
    let text = stdout(&out);
    assert!(!out.status.success(), "{text}");
    assert!(
        text.contains("not saving the test times: part-2.xml has none"),
        "{text}"
    );
    assert!(!repo.path().join("target/test-times").exists());
}

/// Issue #4336: with `--part-time` for each part, as test-windows runs it, the summary, the
/// report and the saved times have each part's time, on a pull request too, and a part that left
/// none is `not recorded`. On main only, a line names the slowest part, its time and its timeout
/// once it took over 80% of it: not at 80% exactly (40 of 50 minutes), nor below.
#[test]
fn each_parts_time_is_in_the_summary_and_main_says_when_the_slowest_passed_80_percent() {
    const MAIN: &str = "refs/heads/main";
    const LINE: &str = "Close to the timeout";
    let run = |git_ref: &str, seconds: [Option<u32>; 2]| {
        let times = seconds.map(|secs| {
            secs.map(|secs| format!(r#"{{"seconds": {secs}, "timeout_minutes": 50}}"#))
        });
        let mut files = vec![
            ("evidence/claims.json", FOUR_TESTS_CLAIM),
            ("part-1.xml", FIRST_HALF_JUNIT),
            ("part-2.xml", SECOND_HALF_JUNIT),
        ];
        for (path, time) in ["time-1.json", "time-2.json"].into_iter().zip(&times) {
            if let Some(time) = time {
                files.push((path, time));
            }
        }
        let args = [
            "--no-gates",
            "--test-output",
            "part-1.xml",
            "--test-output",
            "part-2.xml",
            "--part-time",
            "time-1.json",
            "--part-time",
            "time-2.json",
            "--ref",
            git_ref,
            "--save-times",
            "saved.json",
        ];
        let (out, repo) = gate_in(&files, &args, None)?;
        let text = stdout(&out);
        assert!(out.status.success(), "{text}");
        let read = |path: &str| {
            let text = std::fs::read_to_string(repo.path().join(path)).unwrap();
            text.replace("\r\n", "\n")
        };
        let summary = read("target/evidence/summary.md");
        let report = read("target/evidence/report.md");
        for other in [&report, &text] {
            assert_eq!(other.contains(LINE), summary.contains(LINE), "{other}");
        }
        let saved: serde_json::Value = serde_json::from_str(&read("saved.json")).unwrap();
        Some((summary, saved))
    };

    let Some((summary, saved)) = run(MAIN, [Some(1500), Some(2401)]) else {
        return;
    };
    assert!(
        summary.contains("| 1 of 2 | 25 min 0 s | 50 min | 50.0% |\n| 2 of 2 | 40 min 1 s |"),
        "{summary}"
    );
    assert!(
        summary.contains(
            "**Close to the timeout:** Tests (part 2 of 2) took 40 min 1 s, over 80% of its \
             50-minute step timeout."
        ),
        "{summary}"
    );
    assert_eq!(saved["parts"][1]["seconds"], 2401.0, "{saved}");

    for seconds in [2400, 2399] {
        let (summary, _) = run(MAIN, [Some(1500), Some(seconds)]).unwrap();
        assert!(!summary.contains(LINE), "{seconds} s: {summary}");
    }

    let (summary, _) = run("refs/pull/5/merge", [Some(2900), Some(1500)]).unwrap();
    assert!(
        summary.contains("| 1 of 2 | 48 min 20 s | 50 min | 96.7% |"),
        "{summary}"
    );
    assert!(!summary.contains(LINE), "{summary}");

    // A part without a time doesn't hide that another came close.
    let (summary, _) = run(MAIN, [None, Some(2900)]).unwrap();
    assert!(
        summary.contains("| 1 of 2 | not recorded | | |"),
        "{summary}"
    );
    assert!(
        summary.contains("Tests (part 2 of 2) took 48 min 20 s"),
        "{summary}"
    );
}

/// A stand-in for gh, run through PROOFKIN_GH: it answers from run.json, the jobs of attempt 2 of
/// run 7 of o/r (null: GitHub fails) and each check run's annotations, and has every job's log.
const FAKE_GH: &str = r#"import json, os, sys
with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "run.json")) as saved:
    run = json.load(saved)
path = next(arg for arg in sys.argv if arg.startswith("repos/o/r/"))[len("repos/o/r/"):]
if path == "actions/runs/7/attempts/2/jobs" and run["jobs"] is not None:
    print(json.dumps({"total_count": len(run["jobs"]), "jobs": run["jobs"]}))
elif path.startswith("check-runs/"):
    print(json.dumps(run["annotations"].get(path.split("/")[1], [])))
elif not path.endswith("/logs"):
    sys.exit("gh: Server Error (HTTP 502)")
"#;

/// GitHub's annotations on a failed job: a step's exit code, and a step it stopped at its time
/// limit, as on part 1 in run 52204533040 (#4336).
const EXIT_CODE: &str = "Process completed with exit code 100.";
const PART_1_TIMED_OUT: &str = "The action 'Tests (part 1 of 5)' has timed out after 50 minutes.";

/// The nextest output of a part GitHub stopped in its 1,695th test: one test failed, one was
/// still running, and a test's own output shows another nextest run.
const STOPPED_PART_LOG: &str = "    Finished `test` profile [unoptimized] target(s) in 9m 12s
    Starting 2069 tests across 41 binaries (8276 tests skipped)
        PASS [   0.018s] (   1/2069) proofkin agent::tests::starts
        SLOW [> 60.000s] (─────────) proofkin::ui the_page_loads
        FAIL [   0.002s] (1/3) fixture tests::fails
        FAIL [   2.104s] (1693/2069) proofkin plan::tests::waits
        PASS [  61.310s] (1694/2069) proofkin::ui the_page_loads
  Cancelling due to interrupt: 1 test still running
      SIGINT [   3.000s] (1695/2069) proofkin::agents a_task_ends
";

/// A job of the fake run: its id, conclusion, annotation, and its steps' names and conclusions.
type RunJob<'a> = (u64, &'a str, &'a str, &'a [(&'a str, &'a str)]);

/// What report-failure's two scripts print for a run with `jobs`: `scripts/evidence.py
/// --what-failed` with report.json and five parts' logs, of which `files` has some, and
/// `scripts/ci_cancelled.py`. None (and a note) when there is no Python.
fn what_failed(jobs: Option<&[RunJob]>, files: &[(&str, &str)]) -> Option<(String, String)> {
    let Some(python) = python() else {
        eprintln!("skipping: no python3 or python on PATH to run scripts/evidence.py");
        return None;
    };
    let dir = tempfile::tempdir().unwrap();
    let write = |path: &str, text: &str| std::fs::write(dir.path().join(path), text).unwrap();
    let annotations: serde_json::Map<_, _> = jobs
        .unwrap_or_default()
        .iter()
        .map(|(id, _, message, _)| (id.to_string(), serde_json::json!([{ "message": message }])))
        .collect();
    let jobs = jobs.map(|jobs| {
        jobs.iter()
            .map(|(id, conclusion, _, steps)| {
                let steps: Vec<_> = steps
                    .iter()
                    .map(|(name, end)| serde_json::json!({ "name": name, "conclusion": end }))
                    .collect();
                serde_json::json!({
                    "id": id, "name": format!("job {id}"), "conclusion": conclusion, "steps": steps,
                })
            })
            .collect::<Vec<_>>()
    });
    let run = serde_json::json!({ "jobs": jobs, "annotations": annotations });
    write("run.json", &run.to_string());
    write("fake_gh.py", FAKE_GH);
    for (path, text) in files {
        write(path, text);
    }
    let launcher = if cfg!(windows) {
        write("gh.cmd", &format!("@{python} \"%~dp0fake_gh.py\" %*\r\n"));
        dir.path().join("gh.cmd")
    } else {
        write(
            "gh",
            &format!("#!/bin/sh\nexec {python} \"$(dirname \"$0\")/fake_gh.py\" \"$@\"\n"),
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(dir.path().join("gh"), mode).unwrap();
        }
        dir.path().join("gh")
    };
    // Only these two, as report-failure checks them out: no claims.
    std::fs::create_dir(dir.path().join("scripts")).unwrap();
    for script in ["scripts/evidence.py", "scripts/ci_cancelled.py"] {
        let from = Path::new(env!("CARGO_MANIFEST_DIR")).join(script);
        std::fs::copy(from, dir.path().join(script)).unwrap();
    }
    let run = |script: &str, args: &[&str]| {
        let out = Command::new(python)
            .arg(script)
            .args(args)
            .current_dir(dir.path())
            .env("PROOFKIN_GH", &launcher)
            .env("GITHUB_REPOSITORY", "o/r")
            .env("GITHUB_RUN_ID", "7")
            .env("GITHUB_RUN_ATTEMPT", "2")
            .env_remove("CANCELLED_ONLY")
            .output()
            .unwrap();
        (out.status.success(), stdout(&out).replace("\r\n", "\n"))
    };
    let mut args = vec!["--what-failed", "--report", "report.json"];
    for log in ["1.log", "2.log", "3.log", "4.log", "5.log"] {
        args.extend(["--part-log", log]);
    }
    let (ok, what) = run("scripts/evidence.py", &args);
    assert!(ok, "{what}");
    Some((what, run("scripts/ci_cancelled.py", &[]).1))
}

/// Issue #4336: a part GitHub stopped at its step's time limit is a timeout, with how far its own
/// output got, on one line. A test it ended with the step is neither done nor failed. The count
/// is known without nextest's counters too, and without the part's output the line ends after
/// the minutes. A step whose job went on after its timeout isn't named.
#[test]
fn a_part_stopped_at_its_time_limit_is_reported_as_a_timeout_with_the_test_it_got_to() {
    const LINE: &str = "Tests (part 1 of 5) timed out after 50 minutes";
    let part = [("Tests (part 1 of 5)", "failure")];
    let jobs = [
        (11, "failure", PART_1_TIMED_OUT, &part[..]),
        (12, "success", "", &[]),
        (13, "failure", EXIT_CODE, &[]),
    ];
    let passed = STOPPED_PART_LOG.replace("FAIL [   2.104s]", "PASS [   2.104s]");
    let other_part = "    Starting 9 tests across 2 binaries\n";
    let Some((what, _)) = what_failed(Some(&jobs), &[("1.log", &passed), ("2.log", other_part)])
    else {
        return;
    };
    assert_eq!(what, format!("{LINE}, at test 1,694 of 2,069\n"));

    // Another step that timed out has a line of its own, without a count.
    let upload = "The action 'Upload the part's results' has timed out after 2 minutes.";
    let two = [jobs[0], (14, "failure", upload, &[])];
    let (what, _) = what_failed(Some(&two), &[("1.log", &passed)]).unwrap();
    assert_eq!(
        what,
        format!(
            "{LINE}, at test 1,694 of 2,069\n\nUpload the part's results timed out after 2 \
             minutes\n"
        )
    );

    let without_counters = "    Starting 3 tests across 1 binary\n        \
                            PASS [   0.018s] proofkin agent::tests::starts\n        \
                            PASS [   0.020s] proofkin agent::tests::stops\n";
    let (what, _) = what_failed(Some(&jobs), &[("1.log", without_counters)]).unwrap();
    assert_eq!(what, format!("{LINE}, at test 2 of 3\n"));

    let (what, _) = what_failed(Some(&jobs), &[]).unwrap();
    assert_eq!(what, format!("{LINE}\n"));

    let went_on = [("Tests (part 1 of 5)", "success")];
    let jobs = [(11, "failure", PART_1_TIMED_OUT, &went_on[..])];
    let (what, _) = what_failed(Some(&jobs), &[("1.log", &passed)]).unwrap();
    assert_eq!(what, "");
}

/// Issue #4336: a part whose output shows that GitHub stopped it before any test started says so,
/// which tells it from one whose output was lost: stopped as it built the tests, before it wrote
/// anything, or as it listed them to split them by time. Output that shows a finished test but
/// not how many tests run doesn't.
#[test]
fn a_part_stopped_before_any_test_started_says_so() {
    let args = [
        "--no-gates",
        "--partition",
        "time:1/5",
        "--times",
        "times.json",
    ];
    // Without list.json the run ends as it lists the tests, and leaves the log it had then.
    let files = [
        ("evidence/claims.json", FOUR_TESTS_CLAIM),
        ("times.json", SAVED_TIMES),
    ];
    let Some((_, repo)) = gate_in(&files, &args, Some(true)) else {
        return;
    };
    let listing = std::fs::read_to_string(repo.path().join("target/evidence/logs/test.log"))
        .expect("a log from before the tests are listed");

    let jobs = [(11, "failure", PART_1_TIMED_OUT, &[][..])];
    let unstarted = ", before any test started";
    for (log, end) in [
        ("   Compiling proofkin v0.1.0\n", unstarted),
        ("", unstarted),
        (&listing, unstarted),
        (
            "        PASS [   0.018s] proofkin agent::tests::starts\n",
            "",
        ),
    ] {
        let (what, _) = what_failed(Some(&jobs), &[("1.log", log)]).unwrap();
        assert_eq!(
            what,
            format!("Tests (part 1 of 5) timed out after 50 minutes{end}\n"),
            "{log:?}"
        );
    }
}

/// Issue #4336: beside the timeout line, the failing tests are listed as before: the evidence
/// report's, then those only the timed-out part's output names, each once. A test that couldn't
/// start (XFAIL), or that failed and left a process running (FAIL + LEAK), failed too.
#[test]
fn failing_tests_are_listed_beside_a_timed_out_part() {
    let jobs = [(11, "failure", PART_1_TIMED_OUT, &[][..])];
    let report = r#"{"failed_tests": [{"id": "agents::a_step_fails", "output": []}]}"#;
    for result in ["FAIL", "XFAIL", "FAIL + LEAK"] {
        let log = STOPPED_PART_LOG.replace(
            "        FAIL [   2.104s]",
            &format!("{result:>12} [   2.104s]"),
        );
        assert!(log.contains(&format!("{result} [   2.104s]")), "{log}");
        let files = [("1.log", log.as_str()), ("report.json", report)];
        let Some((what, _)) = what_failed(Some(&jobs), &files) else {
            return;
        };
        assert_eq!(
            what,
            "Tests (part 1 of 5) timed out after 50 minutes, at test 1,694 of 2,069\n\n\
             Failing tests:\n\n- `agents::a_step_fails`\n- `lib::plan::waits`\n",
            "{result}"
        );
    }
}

/// Issue #4336: an ordinary failure's issue stays as it was: the report's failing tests, or
/// nothing when it lists none. So do the tests when GitHub can't be read.
#[test]
fn an_ordinary_failure_is_reported_as_before_the_timeouts() {
    let jobs = [(11, "failure", EXIT_CODE, &[][..])];
    let report = r#"{"failed_tests": [{"id": "ui::one", "output": []}, {"id": "lib::two"}]}"#;
    let files = [("1.log", STOPPED_PART_LOG), ("report.json", report)];
    let tests = "Failing tests:\n\n- `ui::one`\n- `lib::two`\n";
    let Some((what, cancelled)) = what_failed(Some(&jobs), &files) else {
        return;
    };
    assert_eq!((what.as_str(), cancelled.as_str()), (tests, ""));
    assert_eq!(what_failed(None, &files).unwrap().0, tests);

    let none = [("report.json", r#"{"failed_tests": []}"#)];
    assert_eq!(what_failed(Some(&jobs), &none).unwrap().0, "");
}

/// Issue #4336: a job GitHub cancelled at the job's time limit keeps its #3120 lines from
/// scripts/ci_cancelled.py, and isn't reported as a timed-out step too.
#[test]
fn a_job_cancelled_at_its_time_limit_is_still_reported_as_cancelled() {
    let limit = "The job has exceeded the maximum execution time of 1h0m0s";
    let jobs = [(11, "cancelled", limit, &[][..])];
    let Some((what, cancelled)) = what_failed(Some(&jobs), &[("1.log", STOPPED_PART_LOG)]) else {
        return;
    };
    assert_eq!(what, "");
    assert_eq!(
        cancelled,
        "Job `job 11` was cancelled after running past its time limit in attempt 2.\n\
         GitHub kept its log: yes\n"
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

/// tests/ui.rs stays split by area (#4944): tests/ui_size.test.cjs fails when it, or a file under
/// tests/ui/, grows over its limit. It runs here so that the list of the UI tests stays as it was.
#[test]
fn the_ui_tests_stay_split_by_area_with_every_file_under_its_line_limit() {
    let cases = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/ui_size.test.cjs");
    let out = Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to check the size of the UI tests' files");
    let said = stdout(&out);
    assert!(
        out.status.success(),
        "{said}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(said.starts_with("tests/ui.rs: "), "{said}");
}
