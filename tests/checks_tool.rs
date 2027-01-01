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
        let program = Path::new(env!("CARGO_BIN_EXE_proofkin"));
        let server = checks_mcp::server(program, dir, checks, None, &offers).unwrap();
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
