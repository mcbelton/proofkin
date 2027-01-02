//! Issue #1940: a step's or round's model runs the tests it names, and loops one, through its
//! checks tool (`proofkin task-checks`), outside its shell's sandbox, which on Windows stops the
//! sh.exe Git starts for a clone over a local path. Each test here starts the tool as a worker
//! starts it for a step with full access in a folder whose test command is `cargo test`, and
//! calls it as a model does, on a small crate whose tests/pull_reviews.rs and
//! tests/azure_repos.rs stand for Proofkin's own: they run no Git, so these tests run inside the
//! sandbox too.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use proofkin::checks_mcp::{self, Offers};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdout, Command};
use tokio::time::timeout;

/// How long a call may take here: the first one builds the crate.
const WAIT: Duration = Duration::from_secs(600);

const MANIFEST: &str = r#"[package]
name = "checks-fixture"
version = "0.1.0"
edition = "2021"

[workspace]
"#;

const LIB: &str = r#"pub fn answer() -> u32 {
    42
}

pub mod azure_repos {
    #[cfg(test)]
    mod tests {
        #[test]
        fn shares_a_name() {
            panic!("the library's unit test ran");
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn answers() {
        assert_eq!(super::answer(), 42);
    }
}
"#;

const PULL_REVIEWS: &str = r#"#[test]
fn a_review_round_passes() {
    assert_eq!(checks_fixture::answer(), 42);
}

#[test]
fn a_review_round_breaks() {
    assert_eq!(checks_fixture::answer(), 41, "the answer is off");
}

#[test]
fn fails_every_second_run() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("runs.txt");
    let runs = std::fs::read_to_string(&path).map_or(0, |text| text.trim().parse::<u32>().unwrap());
    let runs = runs + 1;
    std::fs::write(&path, runs.to_string()).unwrap();
    assert!(runs % 2 == 1, "run {runs} failed, as every second one does");
}
"#;

const AZURE_REPOS: &str = r#"#[test]
fn queues_a_build_validation() {
    assert_eq!(checks_fixture::answer(), 42);
}

#[test]
fn takes_a_second() {
    std::thread::sleep(std::time::Duration::from_secs(1));
}

#[test]
fn outlasts_the_limit() {
    std::thread::sleep(std::time::Duration::from_secs(30));
}

#[test]
fn shares_a_name() {}
"#;

/// A crate that builds offline, with a unit test and integration test targets pull_reviews and
/// azure_repos; a folder Cargo builds it in, and a Proofkin home of its own for the tool's check
/// slots.
struct Fixture {
    dir: tempfile::TempDir,
    target: tempfile::TempDir,
    home: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in [
            (".cargo/config.toml", "[net]\noffline = true\n"),
            ("Cargo.toml", MANIFEST),
            ("src/lib.rs", LIB),
            ("tests/pull_reviews.rs", PULL_REVIEWS),
            ("tests/azure_repos.rs", AZURE_REPOS),
        ] {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        Self {
            dir,
            target: tempfile::tempdir().unwrap(),
            home: tempfile::tempdir().unwrap(),
        }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    /// Builds the tests of target `name` before a call, so a short limit isn't spent building.
    fn build(&self, name: &str) {
        let out = std::process::Command::new("cargo")
            .args(["test", "--test", name, "--no-run"])
            .current_dir(self.path())
            .env("CARGO_TARGET_DIR", self.target.path())
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{err}");
    }
}

/// The checks tool a worker gives a step with full access, in a folder whose check `test` is
/// `cargo test`, and a model's calls of it.
struct Tool {
    child: Child,
    replies: Lines<BufReader<ChildStdout>>,
    calls: u64,
}

impl Tool {
    /// Starts it as a worker does for a step checked with `test` in `fixture` (see
    /// [`checks_mcp::server`]), with `more` arguments.
    fn start(fixture: &Fixture, more: &[&str]) -> Self {
        let checks = [("test".to_owned(), "cargo test".to_owned())];
        Self::start_with(fixture, &checks, more)
    }

    /// Starts it as a worker does for a step checked with `checks` in `fixture`, a folder whose
    /// check `test` is `cargo test`, with `more` arguments.
    fn start_with(fixture: &Fixture, checks: &[(String, String)], more: &[&str]) -> Self {
        let dir = fixture.path();
        let folder = BTreeMap::from([("test".to_owned(), "cargo test".to_owned())]);
        let offers = Offers::full_access(None, dir, dir, &folder);
        assert!(offers.named_tests);
        Self::start_offering(fixture, checks, &offers, more)
    }

    /// Starts it as a worker does for a step checked with `checks` that is offered `offers`.
    fn start_offering(
        fixture: &Fixture,
        checks: &[(String, String)],
        offers: &Offers,
        more: &[&str],
    ) -> Self {
        let program = Path::new(env!("CARGO_BIN_EXE_proofkin"));
        let server = checks_mcp::server(program, fixture.path(), checks, None, offers).unwrap();
        let mut child = Command::new(server.command.as_deref().unwrap())
            .args(&server.args)
            .args(more)
            .envs(&server.env)
            .env("PROOFKIN_HOME", fixture.home.path())
            .env("CARGO_TARGET_DIR", fixture.target.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let replies = BufReader::new(child.stdout.take().unwrap()).lines();
        Self {
            child,
            replies,
            calls: 0,
        }
    }

    /// The reply to JSON-RPC request `method` with `params`.
    async fn ask(&mut self, method: &str, params: Value) -> Value {
        self.calls += 1;
        let id = self.calls;
        let message = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let mut line = serde_json::to_vec(&message).unwrap();
        line.push(0x0a);
        let stdin = self.child.stdin.as_mut().unwrap();
        stdin.write_all(&line).await.unwrap();
        stdin.flush().await.unwrap();
        loop {
            let line = timeout(WAIT, self.replies.next_line())
                .await
                .expect("the tool answers in time")
                .unwrap()
                .expect("a JSON-RPC reply");
            let reply: Value = serde_json::from_str(&line).unwrap();
            if reply["id"] == id {
                return reply["result"].clone();
            }
        }
    }

    /// What the tool said to a call with `arguments`, and whether it says that is an error.
    async fn call(&mut self, arguments: Value) -> (String, bool) {
        let params = json!({ "name": checks_mcp::TOOL, "arguments": arguments });
        let result = self.ask("tools/call", params).await;
        let text = result["content"][0]["text"].as_str().unwrap().to_owned();
        (text, result["isError"] == true)
    }
}

fn assert_has(text: &str, parts: &[&str]) {
    for part in parts {
        assert!(text.contains(part), "{part:?} isn't in:\n{text}");
    }
}

#[tokio::test]
async fn module_paths_run_their_whole_integration_target_once() {
    let fixture = Fixture::new();
    let dir = fixture.path();
    std::fs::create_dir_all(dir.join("tests/ui")).unwrap();
    let ui = "#[path = \"ui/pages.rs\"] mod pages;\n#[test]\nfn root() { panic!(\"root ran\") }";
    std::fs::write(dir.join("tests/ui.rs"), ui).unwrap();
    std::fs::write(
        dir.join("tests/web.rs"),
        "#[path = \"ui/pages.rs\"] mod shared;",
    )
    .unwrap();
    let pages = "mod forms;\n#[test]\nfn opens() { panic!(\"page ran\") }";
    std::fs::write(dir.join("tests/ui/pages.rs"), pages).unwrap();
    std::fs::write(dir.join("tests/ui/forms.rs"), "#[test]\nfn saves() {}").unwrap();
    let mut tool = Tool::start(&fixture, &[]);
    let (text, error) = tool
        .call(json!({ "tests": ["tests/ui/pages.rs", "tests/ui/forms.rs"] }))
        .await;
    assert!(error, "{text}");
    assert!(!text.contains("--test web"), "{text}");
    assert_has(
        &text,
        &[
            "`tests/ui/pages.rs`: failed",
            "`tests/ui/forms.rs`: failed",
            "root ran",
            "page ran",
        ],
    );
    assert_eq!(
        text.matches("$ cargo test --no-fail-fast --test ui")
            .count(),
        1,
        "{text}"
    );
}

/// Issue #2781: a shared install's binary newer than the agent that starts it for a task's
/// checks, as an upgrade by another agent of the install leaves it, refuses that agent: it
/// exits nonzero before it answers anything, saying on stderr which versions differ and what
/// to do, so the agent's round can say why it has no checks tool.
#[tokio::test]
async fn a_shared_binary_newer_than_its_agent_refuses_to_serve_its_checks() {
    let fixture = Fixture::new();
    let dir = fixture.path();
    let program = Path::new(env!("CARGO_BIN_EXE_proofkin"));
    let checks = [("test".to_owned(), "cargo test".to_owned())];
    let mut server = checks_mcp::server(program, dir, &checks, None, &Offers::default()).unwrap();
    // The agent runs the release before the binary's.
    let at = server.args.iter().position(|arg| arg == "--agent-version");
    let version = &mut server.args[at.expect("the agent says its version") + 1];
    assert_eq!(version.as_str(), env!("CARGO_PKG_VERSION"));
    "0.0.1".clone_into(version);
    let mut child = Command::new(program)
        .args(&server.args)
        .envs(&server.env)
        .env("PROOFKIN_HOME", fixture.home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let initialize = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} });
    let mut stdin = child.stdin.take().unwrap();
    // It may have exited already, closing its input.
    let _ = stdin.write_all(format!("{initialize}\n").as_bytes()).await;
    drop(stdin);
    let out = timeout(Duration::from_secs(60), child.wait_with_output())
        .await
        .expect("it exits in time")
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty(), "it answered the agent");
    let said = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        said.trim(),
        format!(
            "task-checks v{} refuses agent v0.0.1: restart the agent after the upgrade",
            env!("CARGO_PKG_VERSION")
        )
    );
}

/// Issue #3052: a task one of whose checks has a name the checks tool can't serve, as one with
/// a space, still gets the tool for its other checks: it starts as the worker's probe of it
/// expects, lists and runs the others by name, and its description names the check it left
/// out and why, as the worker's note for the task's progress does.
#[tokio::test]
async fn a_check_whose_name_the_tool_refuses_is_left_out_and_the_others_are_served() {
    let fixture = Fixture::new();
    let checks = [
        ("failing tests".to_owned(), "git --version".to_owned()),
        ("quick".to_owned(), "git --version".to_owned()),
    ];
    let left = "check \"failing tests\": a check's name has only letters, digits, '-', '_' and '.'";
    assert_eq!(
        checks_mcp::left_out(&checks),
        [format!("checks tool left out {left}")]
    );
    let program = Path::new(env!("CARGO_BIN_EXE_proofkin"));
    let mut server =
        checks_mcp::server(program, fixture.path(), &checks, None, &Offers::default()).unwrap();
    let home = fixture.home.path().display().to_string();
    server.env.insert("PROOFKIN_HOME".to_owned(), home);
    assert_eq!(checks_mcp::probe(&server).await, None, "the tool starts");

    let mut tool = Tool::start_with(&fixture, &checks, &[]);
    let listed = tool.ask("tools/list", json!({})).await;
    let listed = &listed["tools"][0];
    assert_eq!(
        listed["inputSchema"]["properties"]["name"]["enum"],
        json!(["quick"])
    );
    let described = listed["description"].as_str().unwrap();
    assert_has(
        described,
        &[
            "checks this step is checked with (quick)",
            &format!("It can't run, and left out: {left}."),
        ],
    );
    let (text, error) = tool.call(json!({ "name": "quick" })).await;
    assert!(!error, "{text}");
    assert!(text.starts_with("check quick passed"), "{text}");
    let (text, error) = tool.call(json!({ "name": "failing tests" })).await;
    assert!(error, "{text}");
    assert!(text.ends_with(&format!("; it left out {left}")), "{text}");
}

/// Issue #1940: a step whose model's shell runs in the sandbox (full access) is told, and its
/// tool says, that it runs tests named as TARGET::NAME, the ones that need what the sandbox
/// blocks (Git's sh.exe on Windows) among them. Named pull_reviews:: and azure_repos:: tests,
/// and a lib:: unit test as the claims name it, run outside the sandbox, a run of each target
/// once its list has them, and the answer says how each went, with what the failure printed.
#[tokio::test]
async fn a_sandboxed_steps_named_runs_of_pull_reviews_and_azure_repos_tests_return_their_results() {
    let fixture = Fixture::new();
    let folder = BTreeMap::from([("test".to_owned(), "cargo test".to_owned())]);
    let offers = Offers::full_access(None, fixture.path(), fixture.path(), &folder);
    let told = checks_mcp::sandbox_guidance(&offers).unwrap();
    assert_has(
        &told,
        &[
            "On Windows the sandbox also stops Git's sh.exe, which a git clone, fetch or push \
             over a local path starts",
            "as TARGET::NAME (a test in tests/TARGET.rs)",
            "give it alone with repeat N",
        ],
    );

    let mut tool = Tool::start(&fixture, &[]);
    let listed = tool.ask("tools/list", json!({})).await;
    let listed = &listed["tools"][0];
    let described = listed["description"].as_str().unwrap();
    assert_has(
        described,
        &[
            "Name a Rust test in a target as TARGET::NAME",
            "refuses a name it doesn't list",
            "give it alone with repeat N (at most 100)",
        ],
    );
    assert_eq!(
        listed["inputSchema"]["properties"]["repeat"]["maximum"],
        100
    );

    let (text, error) = tool
        .call(json!({ "tests": [
            "pull_reviews::a_review_round_passes",
            "azure_repos::queues_a_build_validation",
            "pull_reviews::a_review_round_breaks",
            "lib::answers",
        ] }))
        .await;
    assert!(error, "{text}");
    assert!(text.starts_with("tests failed ("), "{text}");
    assert_has(
        &text,
        &[
            "; 9 of 10 runs left\n",
            "\n- `pull_reviews::a_review_round_passes`: passed\n",
            "\n- `azure_repos::queues_a_build_validation`: passed\n",
            "\n- `pull_reviews::a_review_round_breaks`: failed\n",
            "\n- `lib::answers`: passed\n",
            "$ cargo test --no-fail-fast --test pull_reviews -- --exact a_review_round_passes \
             a_review_round_breaks\n",
            "the answer is off",
        ],
    );

    let (text, error) = tool
        .call(json!({ "tests": ["azure_repos::queues_a_build_validation"] }))
        .await;
    assert!(!error, "{text}");
    assert!(text.starts_with("tests passed (2 runs, "), "{text}");
    assert_has(
        &text,
        &[
            "; 8 of 10 runs left\n",
            "- `azure_repos::queues_a_build_validation`: passed\n",
        ],
    );
}

/// Issue #1940: the tool runs only names it has checked. A flag, a name with an argument or a
/// shell character, an argument the tool doesn't take, and repeat without one test are
/// refused before anything runs, and no run is counted. A TARGET::NAME its target doesn't
/// list is refused once the target's list is read: no test of the call runs.
#[tokio::test]
async fn the_tool_refuses_a_name_its_target_doesnt_list_a_flag_or_an_argument() {
    let fixture = Fixture::new();
    let mut tool = Tool::start(&fixture, &[]);
    for (arguments, why) in [
        (
            json!({ "tests": ["--nocapture"] }),
            "starts with -, as an option does",
        ),
        (
            json!({ "tests": ["pull_reviews::a_review_round_passes --nocapture"] }),
            "has a space",
        ),
        (
            json!({ "tests": ["pull_reviews::a_review_round_passes;echo"] }),
            "has ';'",
        ),
        (
            json!({ "tests": ["pull_reviews::a_review_round_passes"], "args": ["--ignored"] }),
            "the tool takes no argument \"args\"",
        ),
        (
            json!({ "tests": ["pull_reviews::a_review_round_passes"], "repeat": "3; echo" }),
            "a whole number from 1 to 100",
        ),
        (
            json!({ "tests": ["pull_reviews::a_review_round_passes"], "repeat": 101 }),
            "a whole number from 1 to 100",
        ),
        (
            json!({
                "tests": ["pull_reviews::a_review_round_passes", "lib::answers"],
                "repeat": 3,
            }),
            "repeat runs one test again and again, and this call names 2",
        ),
        (
            json!({ "name": "test", "repeat": 3 }),
            "repeat goes with tests",
        ),
    ] {
        let (text, error) = tool.call(arguments.clone()).await;
        assert!(error, "{arguments}: {text}");
        assert!(
            text.starts_with("refused, nothing ran: ") && text.contains(why),
            "{arguments}: {text}"
        );
    }

    let (text, error) = tool
        .call(json!({ "tests": [
            "pull_reviews::no_such_test",
            "azure_repos::queues_a_build_validation",
        ] }))
        .await;
    assert!(error, "{text}");
    assert!(text.starts_with("tests refused, none ran ("), "{text}");
    assert_has(
        &text,
        &[
            "; 9 of 10 runs left\n",
            "\n- `pull_reviews::no_such_test`: refused: test target pull_reviews lists no test \
             of this name (it lists 3)\n",
            "\n- `azure_repos::queues_a_build_validation`: didn't run: the call names a test \
             that can't run, so none did\n",
        ],
    );
    assert!(!text.contains("--exact"), "{text}");
}

/// Issue #1940: a unit test's full name as the test harness and CI's log print it,
/// `azure_repos::tests::shares_a_name` for a test in the library's module azure_repos, runs
/// that unit test, not test `shares_a_name` of tests/azure_repos.rs, whose name is the same
/// only once the `tests` module is left out.
#[tokio::test]
async fn a_unit_tests_full_name_runs_the_librarys_test_not_a_targets_of_the_same_name() {
    let fixture = Fixture::new();
    let mut tool = Tool::start(&fixture, &[]);
    let (text, error) = tool
        .call(json!({ "tests": ["azure_repos::tests::shares_a_name"] }))
        .await;
    assert!(error, "{text}");
    assert_has(
        &text,
        &[
            "\n- `azure_repos::tests::shares_a_name`: failed\n",
            "$ cargo test --no-fail-fast --lib -- --exact azure_repos::tests::shares_a_name\n",
            "the library's unit test ran",
        ],
    );
}

/// Issue #1940: one named test runs again and again in one call, and the answer says how many
/// runs it made, how many passed and failed, the slowest, and what the first failure printed.
#[tokio::test]
async fn a_loop_of_a_named_test_reports_its_runs_passes_failures_and_slowest_run() {
    let fixture = Fixture::new();
    let mut tool = Tool::start(&fixture, &[]);
    let (text, error) = tool
        .call(json!({ "tests": ["pull_reviews::fails_every_second_run"], "repeat": 5 }))
        .await;
    assert!(error, "{text}");
    assert!(
        text.starts_with(
            "loop of `pull_reviews::fails_every_second_run` failed: 5 of 5 runs, 3 passed, 2 \
             failed, the slowest "
        ),
        "{text}"
    );
    assert_has(
        &text,
        &[
            "; 9 of 10 runs left\n",
            "\nThe first failure, run 2:\n$ cargo test --no-fail-fast --test pull_reviews -- \
             --exact fails_every_second_run\n",
            "run 2 failed, as every second one does",
        ],
    );
    assert!(!text.contains("run 4 failed"), "{text}");
    let runs = std::fs::read_to_string(fixture.path().join("runs.txt")).unwrap();
    assert_eq!(runs.trim(), "5");

    let (text, error) = tool
        .call(json!({ "tests": ["azure_repos::queues_a_build_validation"], "repeat": 3 }))
        .await;
    assert!(!error, "{text}");
    assert!(
        text.starts_with(
            "loop of `azure_repos::queues_a_build_validation` passed: 3 of 3 runs, 3 passed, 0 \
             failed, the slowest "
        ),
        "{text}"
    );
    assert!(text.contains("; 8 of 10 runs left\n"), "{text}");
}

/// Issue #1940: the tool's limits stop its runs. A loop stops when the call's time is up,
/// saying how many runs it made, and a named run that outlasts it has no result; once the
/// task's runs are spent, a named run is refused and nothing runs.
#[tokio::test]
async fn the_tools_limits_stop_a_run_and_a_loop() {
    let fixture = Fixture::new();
    fixture.build("azure_repos");
    let mut tool = Tool::start(&fixture, &["--run-timeout", "15"]);
    let (text, error) = tool
        .call(json!({ "tests": ["azure_repos::takes_a_second"], "repeat": 100 }))
        .await;
    assert!(error, "{text}");
    let head = "loop of `azure_repos::takes_a_second` stopped: ";
    let made: u64 = text
        .strip_prefix(head)
        .and_then(|rest| rest.split_once(" of 100 runs, "))
        .map(|(made, _)| made.parse().unwrap())
        .unwrap_or_else(|| panic!("{text}"));
    assert!((1..100).contains(&made), "{text}");
    assert_has(
        &text,
        &[
            &format!("{made} passed, 0 failed"),
            &format!("\n- stopped after {made} runs: the call's time limit of 15 seconds ran out"),
        ],
    );

    let (text, error) = tool
        .call(json!({ "tests": ["azure_repos::outlasts_the_limit"] }))
        .await;
    assert!(error, "{text}");
    assert!(
        text.contains("\n- `azure_repos::outlasts_the_limit`: no result: timed out after "),
        "{text}"
    );

    let runs = fixture.home.path().join("task.runs");
    std::fs::write(&runs, "10").unwrap();
    let mut spent = Tool::start(&fixture, &["--runs-file", runs.to_str().unwrap()]);
    let (text, error) = spent
        .call(json!({ "tests": ["azure_repos::queues_a_build_validation"], "repeat": 2 }))
        .await;
    assert!(error, "{text}");
    assert!(
        text.starts_with("you ran checks 10 times already, the most a task may"),
        "{text}"
    );
}

/// Stands for scripts/e2e-changed.mjs: it notes what it was given, and ends as the spec's name
/// says, with the report and files of tests/fixtures/e2e, and no browser.
const FAKE_E2E: &str = r#"import fs from "node:fs";
const only = process.env.E2E_ONLY;
fs.appendFileSync("ran.jsonl", `${JSON.stringify({ only, args: process.argv.slice(2) })}\n`);
const end = (code, line) => {
  process.exitCode = code;
  console.error(line);
};
const tested = () => {
  fs.cpSync(`${FIXTURE}/test-results`, "e2e/test-results", { recursive: true });
  const text = fs.readFileSync(`${FIXTURE}/report.json`, "utf8");
  const report = JSON.parse(text.replaceAll('"test-results/', '"e2e/test-results/'));
  const groups = report.suites[0].suites;
  if (only === "passes.spec.mjs" || only === "zero-error.spec.mjs") {
    for (const group of groups) {
      group.specs = group.specs.filter((spec) => spec.tests[0].status === "expected");
    }
    if (only === "zero-error.spec.mjs") report.errors = [{ message: "Error: teardown failed" }];
  } else if (only === "broken.spec.mjs") {
    report.suites = [];
    report.errors = [{ message: "SyntaxError: Unexpected token" }];
  } else {
    const body = Buffer.from("inline").toString("base64");
    const shot = { name: "bad name", contentType: "image/png", body };
    groups[0].specs[0].tests[0].results.at(-1).attachments.push(shot);
  }
  fs.writeFileSync(process.env.PLAYWRIGHT_JSON_OUTPUT_FILE, JSON.stringify(report));
};
if (only === "offline.spec.mjs") end(75, "Missing on this worker: Chromium (ENOTFOUND).");
else if (only === "unbuilt.spec.mjs") end(101, "The test agent didn't build.");
else if (only === "hangs.spec.mjs") setTimeout(() => {}, 60_000);
else if (only === "silent.spec.mjs") end(0, "It says it passed.");
else if (only === "unreported.spec.mjs") end(1, "The report couldn't be written.");
else {
  tested();
  end(only === "passes.spec.mjs" || only.startsWith("zero-") ? 0 : 1, "Playwright ended.");
}
"#;

const E2E_COMMAND: &str = "node scripts/e2e-changed.mjs";

/// A fixture whose check `e2e` is [`FAKE_E2E`], with the specs it knows.
fn e2e_fixture() -> Fixture {
    let fixture = Fixture::new();
    let dir = fixture.path();
    let report = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/e2e");
    let script = FAKE_E2E.replace("${FIXTURE}", &report.to_str().unwrap().replace('\\', "/"));
    std::fs::create_dir_all(dir.join("scripts")).unwrap();
    std::fs::write(dir.join("scripts/e2e-changed.mjs"), script).unwrap();
    std::fs::create_dir_all(dir.join("e2e/tests")).unwrap();
    for name in [
        "passes",
        "fails",
        "broken",
        "offline",
        "unbuilt",
        "hangs",
        "silent",
        "unreported",
        "zero-failed",
        "zero-error",
    ] {
        let spec = dir.join("e2e/tests").join(format!("{name}.spec.mjs"));
        std::fs::write(spec, "").unwrap();
    }
    fixture
}

fn e2e_checks(command: &str) -> Vec<(String, String)> {
    vec![("e2e".to_owned(), command.to_owned())]
}

/// Issue #5195: a model at work runs one browser spec by name with check e2e, and learns each
/// failed assertion and where in its workspace the screenshots and the trace are, also of a
/// screenshot a test attached without a file. Only E2E_ONLY says which spec: the command gets no
/// argument.
#[tokio::test]
async fn a_named_browser_spec_returns_its_failed_assertions_and_where_its_screenshots_are() {
    let fixture = e2e_fixture();
    let dir = fixture.path();
    let mut tool = Tool::start_with(&fixture, &e2e_checks(E2E_COMMAND), &[]);
    let listed = tool.ask("tools/list", json!({})).await;
    let listed = &listed["tools"][0];
    let spec = &listed["inputSchema"]["properties"]["spec"];
    assert_eq!(spec["type"], "string", "{listed}");
    let described = listed["description"].as_str().unwrap();
    assert_has(
        described,
        &["With name e2e and spec, a file's name in e2e/tests"],
    );

    let (text, error) = tool
        .call(json!({ "name": "e2e", "spec": "fails.spec.mjs" }))
        .await;
    assert!(error, "{text}");
    assert!(
        text.starts_with("check e2e on fails.spec.mjs failed (exit code 1, "),
        "{text}"
    );
    let attached = "  screenshot: e2e/test-results/attached/bad-name-";
    assert_has(
        &text,
        &[
            "; 9 of 10 runs left\n\nTests failed: 2 passed, 1 failed, 1 flaky, 1 skipped; ",
            "\n- failed: sign in › rejects a wrong password [chromium-dark], in app.spec.ts\n  \
             Error: expect(locator).toBeVisible() failed\n",
            "  Locator: getByRole('alert')\n  screenshot: e2e/test-results/sign-in-failed.png\n",
            attached,
            "  trace: e2e/test-results/trace.zip\n  video: e2e/test-results/video.webm\n",
            "\n- flaky, it passed on a retry: sign in › signs in with the keyboard",
            "\nScreenshots of the tests that passed:\n- e2e/test-results/home-light.png\n",
        ],
    );
    assert!(!text.contains("Setup failed"), "{text}");
    // A file outside the workspace that the report names isn't given.
    assert!(!text.contains("args_mcp"), "{text}");
    let places: Vec<&str> = text
        .lines()
        .filter_map(|line| line.split_once("e2e/test-results/"))
        .map(|(_, place)| place)
        .collect();
    assert_eq!(places.len(), 6, "{text}");
    for place in places {
        assert!(
            dir.join("e2e/test-results").join(place).is_file(),
            "{place}"
        );
    }
    let (_, rest) = text.split_once(attached).unwrap();
    let name = format!("bad-name-{}", rest.lines().next().unwrap());
    let saved = std::fs::read(dir.join("e2e/test-results/attached").join(name)).unwrap();
    assert_eq!(saved, b"inline");

    let (text, error) = tool
        .call(json!({ "name": "e2e", "spec": "passes.spec.mjs" }))
        .await;
    assert!(!error, "{text}");
    assert!(
        text.starts_with("check e2e on passes.spec.mjs passed (exit code 0, "),
        "{text}"
    );
    assert_has(
        &text,
        &[
            "; 8 of 10 runs left\n\nTests passed: 2 passed; ",
            "\n- e2e/test-results/home-light.png\n",
        ],
    );
    let ran = std::fs::read_to_string(dir.join("ran.jsonl")).unwrap();
    let ran: Vec<Value> = ran
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        ran,
        [
            json!({ "only": "fails.spec.mjs", "args": [] }),
            json!({ "only": "passes.spec.mjs", "args": [] }),
        ]
    );
}

/// Loads tests/fixtures/e2e_tools.cjs, the stand-ins for npm, Cargo and Playwright, into the
/// runner, on a machine whose npm, browsers and plan are in the folder machine.
const STAND_INS: &str = r#"const path = require("node:path");
const machine = path.join(__dirname, "machine");
process.env.E2E_TOOLS = machine;
process.env.PLAYWRIGHT_BROWSERS_PATH = path.join(machine, "browsers");
process.env.PATH = `${path.join(machine, "npm")}${path.delimiter}${process.env.PATH}`;
require(TOOLS).guard();
"#;

/// Issue #5195: this repository's own scripts/e2e-changed.mjs takes the spec the model names and
/// gives the tool its report: the model learns the failed assertion and where the screenshot and
/// trace are, by the whole paths Playwright gives. What the machine lacks is told as that. npm,
/// Cargo and Playwright are stand-ins.
#[tokio::test]
async fn a_named_spec_runs_through_the_real_runner_to_its_assertions_and_screenshots() {
    let fixture = Fixture::new();
    let dir = fixture.path();
    let source = Path::new(env!("CARGO_MANIFEST_DIR"));
    let write = |path: &str, text: &str| {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    let runner = std::fs::read_to_string(source.join("scripts/e2e-changed.mjs")).unwrap();
    write("scripts/e2e-changed.mjs", &runner);
    let tools = json!(source.join("tests/fixtures/e2e_tools.cjs")).to_string();
    write(
        "stand-ins.cjs",
        &STAND_INS.replace("TOOLS)", &format!("{tools})")),
    );
    for npm in ["npm", "npm.cmd", "node_modules/npm/bin/npm-cli.js"] {
        write(&format!("machine/npm/{npm}"), "");
    }
    write("e2e/package.json", "{}");
    let locked = json!({ "version": "1.0.0" });
    let packages = json!({ "node_modules/@playwright/test": locked });
    let lockfile = json!({ "version": "1.0.0", "packages": packages });
    write("e2e/package-lock.json", &lockfile.to_string());
    for spec in ["page-scroll", "plan-card"] {
        write(&format!("e2e/tests/{spec}.spec.mjs"), "");
    }
    let plan = |plan: Value| write("machine/plan.json", &plan.to_string());
    let checks = e2e_checks("node --require ./stand-ins.cjs scripts/e2e-changed.mjs");
    let mut tool = Tool::start_with(&fixture, &checks, &[]);
    let asked = json!({ "name": "e2e", "spec": "page-scroll.spec.mjs" });

    plan(json!({ "test": { "exit": 1, "saves": true } }));
    let (text, error) = tool.call(asked.clone()).await;
    assert!(error, "{text}");
    assert!(
        text.starts_with("check e2e on page-scroll.spec.mjs failed (exit code 1, "),
        "{text}"
    );
    let shot = "e2e/test-results/sign-in-failed.png";
    assert_has(
        &text,
        &[
            "; 9 of 10 runs left\n\nTests failed: ",
            "\n- failed: sign in › rejects a wrong password [chromium-dark]",
            "Error: expect(locator).toBeVisible() failed\n",
            &format!("  screenshot: {shot}\n"),
            "  trace: e2e/test-results/trace.zip\n",
        ],
    );
    assert!(dir.join(shot).is_file());
    let ran = dir.join("machine/ran.json");
    let specs = std::fs::read_to_string(&ran).unwrap();
    assert_eq!(specs, r#"["page-scroll.spec.mjs"]"#);

    std::fs::remove_file(&ran).unwrap();
    plan(json!({
        "launch": { "stderr": "the browser is gone" },
        "install": { "exit": 1, "stderr": "getaddrinfo ENOTFOUND cdn.playwright.dev" },
    }));
    let (text, error) = tool.call(asked).await;
    assert!(error, "{text}");
    assert_has(
        &text,
        &[
            "check e2e on page-scroll.spec.mjs failed (exit code 75, ",
            "; 8 of 10 runs left\n\nSetup failed on this machine, so no test ran.",
            "Missing on this worker: Playwright's Chromium, as the network or proxy failed",
        ],
    );
    // The files of the run before aren't this one's.
    assert!(!text.contains("sign-in-failed"), "{text}");
    assert!(!ran.exists());
}

/// Issue #5195: a spec that no test of ran says so, and why, never that tests failed: what the
/// machine lacks, a test agent that doesn't build, a spec that doesn't load, a pass without a
/// report, and the tool's own time limit. After any other failure without a report, tests may
/// have run, so it doesn't say that the setup failed.
#[tokio::test]
async fn a_browser_spec_that_couldnt_run_is_told_apart_from_failed_tests() {
    let fixture = e2e_fixture();
    let checks = e2e_checks(E2E_COMMAND);
    let mut tool = Tool::start_with(&fixture, &checks, &[]);
    let mut short = Tool::start_with(&fixture, &checks, &["--run-timeout", "3"]);
    for (name, parts) in [
        (
            "offline",
            [
                "failed (exit code 75, ",
                "\n\nSetup failed on this machine, so no test ran.",
                "\nMissing on this worker: Chromium (ENOTFOUND).",
            ],
        ),
        (
            "unbuilt",
            [
                "failed (exit code 101, ",
                "\n\nSetup failed, so no test ran: the test agent didn't build.",
                "\nThe test agent didn't build.",
            ],
        ),
        (
            "broken",
            [
                "failed (exit code 1, ",
                "\n\nNo test failed, but Playwright did, outside the tests",
                "\n- outside the tests: SyntaxError: Unexpected token\n",
            ],
        ),
        (
            "silent",
            [
                "failed (exit code 0, ",
                "\n\nNo test's result: the check ended without a report of its tests",
                "\nIt says it passed.",
            ],
        ),
        (
            "unreported",
            [
                "failed (exit code 1, ",
                "\n\nNo test's result: the check failed without a report of its tests, so whether \
                 any ran or failed isn't known.",
                "\nThe report couldn't be written.",
            ],
        ),
        (
            "hangs",
            [
                "failed (it timed out or couldn't start, ",
                "\n\nNo test's result: the check didn't finish or couldn't start.",
                "\ntimed out after 3s",
            ],
        ),
    ] {
        let tool = if name == "hangs" {
            &mut short
        } else {
            &mut tool
        };
        let spec = format!("{name}.spec.mjs");
        let (text, error) = tool.call(json!({ "name": "e2e", "spec": spec })).await;
        assert!(error, "{text}");
        assert_has(&text, &parts);
        assert!(!text.contains("Tests failed"), "{text}");
        let setup = matches!(name, "offline" | "unbuilt");
        assert_eq!(text.contains("Setup failed"), setup, "{text}");
    }
}

/// Issue #5195: a spec whose report has a failed test, or an error outside the tests, failed,
/// though its check ends with 0.
#[tokio::test]
async fn a_browser_spec_whose_report_has_a_failure_or_an_error_fails_though_it_exits_with_zero() {
    let fixture = e2e_fixture();
    let mut tool = Tool::start_with(&fixture, &e2e_checks(E2E_COMMAND), &[]);
    for (name, parts) in [
        (
            "zero-failed",
            [
                "failed (exit code 0, ",
                "\n\nTests failed: 2 passed, 1 failed, ",
                "\n- failed: sign in › rejects a wrong password",
            ],
        ),
        (
            "zero-error",
            [
                "failed (exit code 0, ",
                "\n\nNo test failed, but Playwright did, outside the tests",
                "\n- outside the tests: Error: teardown failed\n",
            ],
        ),
    ] {
        let spec = format!("{name}.spec.mjs");
        let (text, error) = tool.call(json!({ "name": "e2e", "spec": spec })).await;
        assert!(error, "{text}");
        assert_has(&text, &parts);
        assert!(!text.contains("Tests passed"), "{text}");
    }
}

/// Issue #5195: only the name of a spec in the workspace reaches the check. A path, an option, a
/// shell character, another case, no file, null, an argument or environment of the model's own, and
/// a spec with anything but check e2e are refused before anything runs, and no run is counted. So
/// is a spec where the step has no e2e check, where that check can't run one alone, and where the
/// task lacks full access, whose tool doesn't offer it either.
#[tokio::test]
async fn a_spec_that_isnt_a_name_in_the_workspace_or_has_no_check_is_refused() {
    let fixture = e2e_fixture();
    let checks = e2e_checks(E2E_COMMAND);
    let mut tool = Tool::start_with(&fixture, &checks, &[]);
    let not_a_name = "isn't a spec's file name";
    for (spec, why) in [
        (json!("../tests/fails.spec.mjs"), not_a_name),
        (json!("e2e/tests/fails.spec.mjs"), not_a_name),
        (json!("fails.spec.mjs --headed"), not_a_name),
        (json!("fails.spec.mjs;echo.spec.mjs"), not_a_name),
        (json!("--config=fails.spec.mjs"), not_a_name),
        (json!("fails.spec.mjs\n"), not_a_name),
        (json!("fails"), not_a_name),
        (json!(""), not_a_name),
        (json!("FAILS.spec.mjs"), "isn't a file of e2e/tests"),
        (json!("missing.spec.mjs"), "which has broken.spec.mjs, "),
        (json!(["fails.spec.mjs"]), "one file's name, as text"),
        (json!(null), "one file's name, as text"),
    ] {
        let (text, error) = tool.call(json!({ "name": "e2e", "spec": spec })).await;
        assert!(error, "{spec}: {text}");
        assert!(text.starts_with("refused, nothing ran: "), "{text}");
        assert!(text.contains(why), "{spec}: {text}");
    }
    let alone = "spec goes with name \"e2e\" alone";
    for (arguments, why) in [
        (json!({ "spec": "fails.spec.mjs" }), alone),
        (json!({ "name": "test", "spec": "fails.spec.mjs" }), alone),
        (
            json!({ "name": "e2e", "spec": "fails.spec.mjs", "repeat": 2 }),
            alone,
        ),
        (
            json!({ "name": "e2e", "spec": "fails.spec.mjs", "tests": ["lib::answers"] }),
            alone,
        ),
        (
            json!({ "name": "e2e", "spec": "fails.spec.mjs", "env": { "CI": "" } }),
            "the tool takes no argument \"env\"",
        ),
    ] {
        let (text, error) = tool.call(arguments.clone()).await;
        assert!(error, "{arguments}: {text}");
        assert!(text.starts_with("refused, nothing ran: "), "{text}");
        assert!(text.contains(why), "{arguments}: {text}");
    }

    let test = [("test".to_owned(), "cargo test".to_owned())];
    let whole = e2e_checks("npx playwright test");
    let full = Offers {
        named_tests: true,
        ..Offers::default()
    };
    for (checks, offers, why) in [
        (
            test.as_slice(),
            &full,
            "there is no check \"e2e\"; this step's checks are: test",
        ),
        (&whole, &full, "can't run one spec alone"),
        (&checks, &Offers::default(), "only a task with full access"),
    ] {
        let mut other = Tool::start_offering(&fixture, checks, offers, &[]);
        let listed = other.ask("tools/list", json!({})).await;
        let properties = &listed["tools"][0]["inputSchema"]["properties"];
        assert!(properties.get("spec").is_none(), "{why}: {listed}");
        let (text, error) = other
            .call(json!({ "name": "e2e", "spec": "passes.spec.mjs" }))
            .await;
        assert!(error, "{text}");
        assert!(text.contains(why), "{text}");
    }
    assert!(!fixture.path().join("ran.jsonl").exists());

    let (text, error) = tool
        .call(json!({ "name": "e2e", "spec": "passes.spec.mjs" }))
        .await;
    assert!(!error, "{text}");
    assert!(text.contains("; 9 of 10 runs left\n"), "{text}");
}
