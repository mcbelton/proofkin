use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use proofkin::images::NewImage;
use proofkin::llm::Bridge;
use proofkin::llm::bridge::{ARG_DENY_FEATURE, ARG_RULES_FEATURE, IMAGES_FEATURE};
use proofkin::mcp::{ArgRule, McpServer};
use proofkin::{Access, LlmTask, Provider};
use serde_json::{Value, json};

fn fake_bridge() -> Bridge {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake_bridge.mjs");
    Bridge::spawn_node(&script, Vec::new()).expect("node must be installed to run bridge tests")
}

#[tokio::test]
async fn sends_task_fields_and_returns_text() {
    let bridge = fake_bridge();
    let task = LlmTask::new(Provider::Codex, "fix the build");
    let out = bridge
        .run(&task, Path::new("."), Access::WorkspaceWrite)
        .await
        .unwrap();
    assert_eq!(out.output, "codex|workspace-write|true|fix the build");
    // The reply names the model that answered: the one asked for, else the SDK's.
    assert_eq!(out.model.as_deref(), Some("codex-default-model"));
    let mut chosen = LlmTask::new(Provider::Claude, "review it");
    chosen.model = Some("claude-opus-5.5".into());
    let out = bridge
        .run(&chosen, Path::new("."), Access::ReadOnly)
        .await
        .unwrap();
    assert_eq!(out.model.as_deref(), Some("claude-opus-5.5"));
    assert_eq!(out.effort, None, "no effort asked for: the model's own");
    // The reasoning effort goes to the bridge, and the reply says the one it took.
    chosen.effort = Some("max".into());
    let out = bridge
        .run(&chosen, Path::new("."), Access::ReadOnly)
        .await
        .unwrap();
    assert_eq!(out.effort.as_deref(), Some("max"));
    assert_eq!(
        out.shown_model().as_deref(),
        Some("claude-opus-5.5 (max reasoning)")
    );
    // An older bridge's reply, without a model, still reads.
    let older = bridge
        .run(
            &LlmTask::new(Provider::Claude, "cancelled?"),
            Path::new("."),
            Access::ReadOnly,
        )
        .await
        .unwrap();
    assert_eq!(older.model, None);
    assert_eq!(older.usage, None, "no usage reported: none, not zero");
    // The usage the SDK reported comes back; figures that aren't ones are dropped,
    // and never fail the task.
    let used = bridge
        .run(
            &LlmTask::new(Provider::Claude, "usage"),
            Path::new("."),
            Access::ReadOnly,
        )
        .await
        .unwrap();
    assert_eq!(
        used.usage,
        Some(proofkin::Usage {
            input_tokens: Some(1200),
            cached_input_tokens: Some(1000),
            output_tokens: Some(80),
            premium_requests: None,
            cost_usd: Some(0.0123),
            context_window: None,
            context_tier: None,
        })
    );
    let bad = bridge
        .run(
            &LlmTask::new(Provider::Codex, "bad usage"),
            Path::new("."),
            Access::ReadOnly,
        )
        .await
        .unwrap();
    assert_eq!((bad.output.as_str(), bad.usage), ("used", None));
}

#[tokio::test]
async fn bridge_tasks_ask_for_their_context_window_and_say_the_one_they_ran_on() {
    let bridge = fake_bridge();
    let mut task = LlmTask::new(Provider::Claude, "context");
    task.model = Some("claude-opus-5.5".into());
    let out = bridge
        .run(&task, Path::new("."), Access::ReadOnly)
        .await
        .unwrap();
    assert_eq!(out.output, "none", "no window asked for: none sent");
    task.context_window = Some("max".into());
    let out = bridge
        .run(&task, Path::new("."), Access::ReadOnly)
        .await
        .unwrap();
    assert_eq!(out.output, "max");
    assert_eq!(
        out.shown_model().as_deref(),
        Some("claude-opus-5.5 (1M context)")
    );
    assert_eq!(
        out.usage.and_then(|u| u.context_window),
        Some(1_000_000),
        "the usage records the window"
    );
    // A window the bridge says that isn't one is dropped, and never fails the task.
    let mut bad = LlmTask::new(Provider::Codex, "bad context");
    bad.model = Some("gpt-9".into());
    let out = bridge
        .run(&bad, Path::new("."), Access::ReadOnly)
        .await
        .unwrap();
    assert_eq!((out.output.as_str(), out.context.as_ref()), ("ran", None));
    assert_eq!(out.shown_model().as_deref(), Some("gpt-9"));
}

#[tokio::test]
async fn multiplexes_concurrent_requests() {
    let bridge = fake_bridge();
    let slow = LlmTask::new(Provider::Claude, "slow");
    let fast = LlmTask::new(Provider::Codex, "fast");
    let (slow, fast) = tokio::join!(
        bridge.run(&slow, Path::new("."), Access::ReadOnly),
        bridge.run(&fast, Path::new("."), Access::ReadOnly),
    );
    assert_eq!(slow.unwrap().output, "claude|read-only|true|slow");
    assert_eq!(fast.unwrap().output, "codex|read-only|true|fast");
}

#[tokio::test]
async fn surfaces_provider_errors_and_bridge_exit() {
    let bridge = fake_bridge();
    let err = bridge
        .run(
            &LlmTask::new(Provider::Claude, "fail"),
            Path::new("."),
            Access::ReadOnly,
        )
        .await;
    assert_eq!(err.unwrap_err().to_string(), "boom");

    let exit = bridge
        .run(
            &LlmTask::new(Provider::Claude, "exit"),
            Path::new("."),
            Access::ReadOnly,
        )
        .await;
    assert_eq!(exit.unwrap_err().to_string(), "bridge process exited");
}

#[tokio::test]
async fn cancelling_a_request_tells_the_bridge_to_abort() {
    let bridge = fake_bridge();
    let hang = LlmTask::new(Provider::Claude, "hang");
    // Expiring this short timeout drops the request and triggers cancellation.
    let dropped = tokio::time::timeout(
        std::time::Duration::from_millis(200),
        bridge.run(&hang, Path::new("."), Access::ReadOnly),
    )
    .await;
    assert!(dropped.is_err(), "the hanging request was dropped");
    // The cancel line is written in the background; the bridge sees requests in order.
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let seen = bridge
        .run(
            &LlmTask::new(Provider::Claude, "cancelled?"),
            Path::new("."),
            Access::ReadOnly,
        )
        .await
        .unwrap();
    assert_eq!(seen.output, "1", "bridge received cancel for request 1");
}

#[test]
fn claude_tool_policy_confines_paths_and_tools() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests/fixtures/bridge_policy.mjs"))
        .env("PROOFKIN_BRIDGE_IMPORT_ONLY", "1")
        .output()
        .expect("node must be installed to run bridge tests");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// #4822: Claude's shell commands run or are refused as the Rust policy's tables say. The
/// failure names each row the bridge judges otherwise.
#[test]
fn the_bridge_judges_every_row_of_the_shell_command_tables_as_the_policy_does() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests/fixtures/bridge_shell_commands.mjs"))
        .env("PROOFKIN_BRIDGE_IMPORT_ONLY", "1")
        .output()
        .expect("node must be installed to run bridge tests");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn codex_questions_ignore_user_config_without_changing_tasks() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests/fixtures/bridge_codex.mjs"))
        .env("PROOFKIN_BRIDGE_IMPORT_ONLY", "1")
        .output()
        .expect("node must be installed to run bridge tests");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn claude_and_codex_ask_for_a_larger_context_window_only_where_their_sdk_offers_one() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests/fixtures/bridge_context.mjs"))
        .env("PROOFKIN_BRIDGE_IMPORT_ONLY", "1")
        .output()
        .expect("node must be installed to run bridge tests");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// #2470: the bridge times Claude's and Codex's tool calls by kind and their model turns with
/// the provider's rate-limited retries, and its timing holds no command output or file content.
#[test]
fn the_bridge_times_tool_calls_by_kind_and_model_turns_without_their_output() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests/fixtures/bridge_timing.mjs"))
        .env("PROOFKIN_BRIDGE_IMPORT_ONLY", "1")
        .output()
        .expect("node must be installed to run bridge tests");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// #1401: Claude may read a task's images, and a chat question only those, with Read; Codex's
/// CLI gets each with its `--image` option, from a question's command or through its SDK.
#[test]
fn claude_reads_its_images_and_codex_gets_each_with_its_image_option() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests/fixtures/bridge_images.mjs"))
        .env("PROOFKIN_BRIDGE_IMPORT_ONLY", "1")
        .output()
        .expect("node must be installed to run bridge tests");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// #1401: the bridge gets a task's images as files in its temp folder, under names of their
/// own, there while the model runs and gone after: Claude's prompt names their paths, Codex
/// gets them for its `--image` option. A bridge from before images never gets any, nor does
/// one past the limits.
#[tokio::test]
async fn a_tasks_images_reach_the_bridge_as_files_in_its_temp_folder_named_in_claudes_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path();
    let temp = std::path::absolute(cwd.join(".proofkin-tmp")).unwrap();
    let png = |fill: u8| {
        let mut data = b"\x89PNG\r\n\x1a\n".to_vec();
        data.resize(64, fill);
        data
    };
    let mut task = LlmTask::new(Provider::Claude, "images");
    task.images = vec![
        NewImage::new("../../secret.png", png(1)),
        NewImage::new("b.png", png(2)),
    ];
    let bridge = bridge_with(Some(IMAGES_FEATURE));
    let seen = |output: &str| -> (String, Vec<PathBuf>) {
        let seen: Value = serde_json::from_str(output).unwrap();
        let images = seen["images"].as_array().unwrap();
        for image in images {
            assert_eq!(image["exists"], true, "there while it runs: {image}");
            assert_eq!(image["size"], 64);
        }
        let paths = images
            .iter()
            .map(|i| PathBuf::from(i["path"].as_str().unwrap()))
            .collect();
        (seen["prompt"].as_str().unwrap().to_owned(), paths)
    };

    let out = bridge.run(&task, cwd, Access::ReadOnly).await.unwrap();
    let (prompt, paths) = seen(&out.output);
    assert_eq!(paths.len(), 2);
    let names: Vec<_> = paths.iter().map(|p| p.file_name().unwrap()).collect();
    assert_eq!(names, ["image-1.png", "image-2.png"]);
    for path in &paths {
        assert!(path.is_absolute() && path.starts_with(&temp), "{path:?}");
        assert!(prompt.contains(&path.display().to_string()), "{prompt}");
    }
    assert!(
        prompt.starts_with("images\n\n## Images sent with this message"),
        "{prompt}"
    );
    assert!(prompt.contains("(secret.png, image/png)"), "{prompt}");
    assert!(!temp.exists(), "they go with the run");

    task.provider = Provider::Codex;
    let out = bridge.run(&task, cwd, Access::ReadOnly).await.unwrap();
    let (prompt, paths) = seen(&out.output);
    assert_eq!((prompt.as_str(), paths.len()), ("images", 2));
    assert!(!temp.exists());

    // A bridge from before images says nothing of them: it gets none.
    let old = bridge_with(Some(ARG_RULES_FEATURE));
    let err = old
        .run(&task, cwd, Access::ReadOnly)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("can't take images") && err.contains("proofkin setup"),
        "{err}"
    );
    task.images
        .push(NewImage::new("notes.txt", b"plain text".to_vec()));
    let err = bridge
        .run(&task, cwd, Access::ReadOnly)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains(proofkin::images::LIMITS), "{err}");
    assert!(!temp.exists());
}

/// The fake Dev Box and Data Explorer MCP server of tests/fixtures/args_mcp.mjs, recording
/// each call it receives in `log`, with argument rules on its tools.
fn ruled_server(log: &Path) -> McpServer {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let script = root.join("tests/fixtures/args_mcp.mjs");
    let mut server = McpServer::local("node", vec![script.display().to_string()]);
    server
        .env
        .insert("ARGS_MCP_LOG".into(), log.display().to_string());
    server.tools = [
        "devbox_resource",
        "devbox_action",
        "task_resource",
        "kusto_query",
    ]
    .map(String::from)
    .to_vec();
    let allow = [
        "devbox_resource:operation=read",
        "devbox_action:action=start,stop",
        "task_resource:operation=listTasks,getTaskLog,listTaskDefinitions,validateTasks",
    ];
    let deny = ["kusto_query:query=.drop", "kusto_query:query=.set"];
    let rules: Vec<ArgRule> = allow
        .iter()
        .map(|def| ArgRule::parse_allow(def).unwrap())
        .chain(
            deny.iter()
                .map(|def| ArgRule::parse_deny_prefix(def).unwrap()),
        )
        .collect();
    server.add_rules(&rules);
    server.validate("devbox").unwrap();
    server.check_rules_on_allowed_tools("devbox").unwrap();
    server
}

/// The calls the fake server received: `(tool, arguments)`.
fn received(log: &Path) -> Vec<(String, Value)> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(|line| {
            let call: Value = serde_json::from_str(line).unwrap();
            (
                call["name"].as_str().unwrap().to_owned(),
                call["arguments"].clone(),
            )
        })
        .collect()
}

/// What became of each call (`{tool, denied}` or `{tool, ran}`) when a Claude task with
/// `server` as `devbox` makes `calls` (`(tool, arguments)`, by the server's names) through
/// bridge/index.mjs with a fake Claude Agent SDK (tests/fixtures/bridge_mcp_rules.mjs).
fn claude_outcomes(server: &McpServer, calls: &[(&str, &Value)]) -> Vec<Value> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let calls: Vec<Value> = calls
        .iter()
        .map(|(tool, args)| json!([format!("mcp__devbox__{tool}"), args]))
        .collect();
    let out = std::process::Command::new("node")
        .arg(root.join("tests/fixtures/bridge_mcp_rules.mjs"))
        .env("PROOFKIN_BRIDGE_IMPORT_ONLY", "1")
        .env("RULED_MCP", server.to_json().to_string())
        .env("CALLS", Value::from(calls).to_string())
        .output()
        .expect("node must be installed to run bridge tests");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn claude_calls_that_break_argument_rules_never_reach_the_mcp_server() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("calls.jsonl");
    let server = ruled_server(&log);
    let allowed = [
        (
            "devbox_resource",
            json!({"operation": "read", "name": "box-1"}),
        ),
        (
            "devbox_action",
            json!({"action": " start ", "name": "box-1"}),
        ),
        ("devbox_action", json!({"action": "stop", "name": "box-1"})),
        (
            "task_resource",
            json!({"operation": "listTasks", "name": "box-1"}),
        ),
        (
            "kusto_query",
            json!({"query": "// .drop isn't run\nStormEvents | take 1"}),
        ),
        ("kusto_query", json!({"database": "Samples"})),
    ];
    let refused = [
        (
            "devbox_resource",
            json!({"operation": "delete", "name": "box-1"}),
            "--allow-arg devbox_resource:operation=read: operation is \"delete\"",
        ),
        (
            "devbox_resource",
            json!({"name": "box-1"}),
            "--allow-arg devbox_resource:operation=read: the call has no argument \"operation\"",
        ),
        (
            "devbox_action",
            json!({"action": "repair", "name": "box-1"}),
            "--allow-arg devbox_action:action=start,stop: action is \"repair\"",
        ),
        (
            "devbox_action",
            json!({"action": "start", "ACTION": "restart"}),
            "action is \"restart\"",
        ),
        (
            "task_resource",
            json!({"operation": "runTasks", "tasks": ["echo hello"]}),
            "operation is \"runTasks\"",
        ),
        (
            "kusto_query",
            json!({"query": "\n  .drop table StormEvents"}),
            "--deny-arg-prefix kusto_query:query=.drop: query starts with \".drop\"",
        ),
        (
            "kusto_query",
            json!({"query": "// tidy up\r\n.SET-OR-APPEND T <| T"}),
            "--deny-arg-prefix kusto_query:query=.set: query starts with \".set\"",
        ),
    ];
    let unlisted = json!({"action": "listAll"});
    let calls: Vec<(&str, &Value)> = allowed
        .iter()
        .map(|(tool, args)| (*tool, args))
        .chain(refused.iter().map(|(tool, args, _)| (*tool, args)))
        .chain([("schedule_resource", &unlisted)])
        .collect();
    let outcomes = claude_outcomes(&server, &calls);
    assert_eq!(outcomes.len(), allowed.len() + refused.len() + 1);
    for (outcome, (tool, _)) in outcomes.iter().zip(&allowed) {
        let ran = outcome["ran"].as_str();
        assert!(
            ran.is_some_and(|r| r.starts_with(&format!("ran {tool} "))),
            "{outcome}"
        );
    }
    for (outcome, (_, _, why)) in outcomes[allowed.len()..].iter().zip(&refused) {
        let denied = outcome["denied"].as_str().unwrap_or_default();
        assert!(
            denied.starts_with("denied by proofkin: MCP server devbox: "),
            "{outcome}"
        );
        assert!(denied.contains(why), "{denied} names {why}");
    }
    // A tool outside the server's list isn't offered at all.
    assert_eq!(outcomes.last().unwrap()["denied"], "not pre-approved");
    // The server received only the calls the rules allow, with their arguments unchanged.
    let expected: Vec<(String, Value)> = allowed
        .iter()
        .map(|(tool, args)| (tool.to_string(), args.clone()))
        .collect();
    assert_eq!(received(&log), expected);
}

#[test]
fn claude_calls_with_a_denied_argument_never_reach_the_mcp_server() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("calls.jsonl");
    let mut server = ruled_server(&log);
    server.add_rules(&[
        ArgRule::parse_deny("kusto_query:cluster").unwrap(),
        ArgRule::parse_deny("kusto_query:subscription").unwrap(),
    ]);
    server.validate("devbox").unwrap();
    let uri = "https://help.kusto.windows.net";
    let allowed = [
        (
            "kusto_query",
            json!({"cluster-uri": uri, "database": "Samples", "query": "T | take 1"}),
        ),
        ("kusto_query", json!({"query": "T | take 1"})),
        // The rule is on kusto_query only.
        (
            "devbox_resource",
            json!({"operation": "read", "cluster": "other"}),
        ),
    ];
    let refused = [
        (
            "kusto_query",
            json!({"cluster-uri": uri, "cluster": "other", "query": "T"}),
            "--deny-arg kusto_query:cluster: the call has the argument \"cluster\"",
        ),
        (
            "kusto_query",
            json!({"cluster-uri": uri, "Subscription": "sub", "query": "T"}),
            "--deny-arg kusto_query:subscription: the call has the argument \"Subscription\"",
        ),
        (
            "kusto_query",
            json!({"query": "T", "CLUSTER": null}),
            "the call has the argument \"CLUSTER\"",
        ),
    ];
    let calls: Vec<(&str, &Value)> = allowed
        .iter()
        .map(|(tool, args)| (*tool, args))
        .chain(refused.iter().map(|(tool, args, _)| (*tool, args)))
        .collect();
    let outcomes = claude_outcomes(&server, &calls);
    assert_eq!(outcomes.len(), allowed.len() + refused.len());
    for (outcome, (tool, _)) in outcomes.iter().zip(&allowed) {
        let ran = outcome["ran"].as_str();
        assert!(
            ran.is_some_and(|r| r.starts_with(&format!("ran {tool} "))),
            "{outcome}"
        );
    }
    for (outcome, (_, _, why)) in outcomes[allowed.len()..].iter().zip(&refused) {
        let denied = outcome["denied"].as_str().unwrap_or_default();
        assert!(
            denied.starts_with("denied by proofkin: MCP server devbox: refused by the rule "),
            "{outcome}"
        );
        assert!(denied.contains(why), "{denied} names {why}");
    }
    let expected: Vec<(String, Value)> = allowed
        .iter()
        .map(|(tool, args)| (tool.to_string(), args.clone()))
        .collect();
    assert_eq!(
        received(&log),
        expected,
        "only the allowed calls, unchanged"
    );
}

#[tokio::test]
async fn a_bridge_that_cant_enforce_deny_arg_rules_never_gets_a_server_with_them() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = ruled_server(&dir.path().join("log"));
    server.add_rules(&[ArgRule::parse_deny("kusto_query:cluster").unwrap()]);
    let mcp = BTreeMap::from([("devbox".to_owned(), server)]);
    let task = LlmTask::new(Provider::Claude, "mcp");
    let cwd = Path::new(".");

    // A bridge that checks the other rules but not --deny-arg.
    let older = bridge_with(Some(ARG_RULES_FEATURE));
    let err = older
        .run_with(&task, cwd, Access::ReadOnly, &mcp)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("MCP server 'devbox' has --deny-arg rules") && err.contains("proofkin setup"),
        "{err}"
    );
    let err = bridge_with(Some(ARG_DENY_FEATURE))
        .run_with(&task, cwd, Access::ReadOnly, &mcp)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("has argument rules"), "{err}");

    let both = format!("{ARG_RULES_FEATURE} {ARG_DENY_FEATURE}");
    let current = bridge_with(Some(both.as_str()));
    let given = current
        .run_with(&task, cwd, Access::ReadOnly, &mcp)
        .await
        .unwrap();
    let given: Value = serde_json::from_str(&given.output).unwrap();
    assert_eq!(
        given["devbox"]["argRules"][5],
        json!({"rule": "deny", "tool": "kusto_query", "arg": "cluster"})
    );
}

fn bridge_with(features: Option<&str>) -> Bridge {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake_bridge.mjs");
    let env = features
        .map(|f| ("FAKE_BRIDGE_FEATURES".to_owned(), OsString::from(f)))
        .into_iter()
        .collect();
    Bridge::spawn_node(&script, env).expect("node must be installed to run bridge tests")
}

#[tokio::test]
async fn a_bridge_that_cant_enforce_argument_rules_never_gets_a_server_with_them() {
    let dir = tempfile::tempdir().unwrap();
    let ruled = BTreeMap::from([("devbox".to_owned(), ruled_server(&dir.path().join("log")))]);
    let mut plain_server = ruled["devbox"].clone();
    plain_server.arg_rules.clear();
    let plain = BTreeMap::from([("devbox".to_owned(), plain_server)]);
    let ask = |provider| LlmTask::new(provider, "mcp");
    let cwd = Path::new(".");

    // A bridge from before the rules doesn't say it checks them.
    let old = bridge_with(None);
    assert!(old.features().await.unwrap().is_empty());
    let err = old
        .run_with(&ask(Provider::Claude), cwd, Access::ReadOnly, &ruled)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("MCP server 'devbox' has argument rules") && err.contains("proofkin setup"),
        "{err}"
    );
    // Servers without rules still go to it.
    let given = old
        .run_with(&ask(Provider::Claude), cwd, Access::ReadOnly, &plain)
        .await
        .unwrap();
    assert!(given.output.contains("\"devbox\""), "{}", given.output);

    // Codex tasks can't check them, whatever the bridge.
    let new = bridge_with(Some(ARG_RULES_FEATURE));
    let err = new
        .run_with(&ask(Provider::Codex), cwd, Access::ReadOnly, &ruled)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("codex tasks can't enforce"), "{err}");

    // A bridge that checks them gets the server with its rules.
    let given = new
        .run_with(&ask(Provider::Claude), cwd, Access::ReadOnly, &ruled)
        .await
        .unwrap();
    let given: Value = serde_json::from_str(&given.output).unwrap();
    assert_eq!(
        given["devbox"]["argRules"].as_array().map(Vec::len),
        Some(5)
    );
}

#[tokio::test]
async fn the_bridge_says_it_checks_argument_rules() {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("bridge/index.mjs");
    let bridge = Bridge::spawn_node(&script, Vec::new()).expect("node must be installed");
    let features = bridge.features().await.unwrap();
    for feature in [ARG_RULES_FEATURE, ARG_DENY_FEATURE] {
        assert!(features.iter().any(|f| f == feature), "{features:?}");
    }
}
