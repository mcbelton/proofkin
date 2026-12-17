//! Real `proofkin task-checks` processes sharing one isolated Proofkin home.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdout, Command};
use tokio::time::{sleep, timeout};

const WAIT: Duration = Duration::from_secs(30);

struct TaskChecks {
    child: Child,
    replies: Lines<BufReader<ChildStdout>>,
}

impl TaskChecks {
    fn start(home: &Path, work: &Path, command: &str) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_proofkin"))
            .args([
                "task-checks",
                "--agent-version",
                env!("CARGO_PKG_VERSION"),
                "--dir",
            ])
            .arg(work)
            .args(["--check", &format!("test={command}")])
            .envs([
                ("PROOFKIN_HOME", home.as_os_str()),
                ("PROOFKIN_CHECK_SLOTS", OsStr::new("1")),
            ])
            .env_remove("PROOFKIN_CHECK_SLOTS_QUICK_SECS")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let replies = BufReader::new(child.stdout.take().unwrap()).lines();
        Self { child, replies }
    }

    async fn send(&mut self, message: Value) {
        let mut line = serde_json::to_vec(&message).unwrap();
        line.push(0x0a);
        self.child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(&line)
            .await
            .unwrap();
    }

    async fn run(&mut self, id: u32) {
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": { "name": "run_check", "arguments": { "name": "test" } } }))
            .await;
    }

    async fn reply(&mut self) -> Value {
        let line = timeout(WAIT, self.replies.next_line())
            .await
            .expect("task-checks replies in time")
            .unwrap()
            .expect("a JSON-RPC reply");
        serde_json::from_str(&line).unwrap()
    }

    async fn close(mut self) {
        drop(self.child.stdin.take());
        assert!(
            timeout(WAIT, self.child.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
    }
}

async fn wait_for_file(path: &Path) {
    timeout(WAIT, async {
        while !path.exists() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{} should exist by now", path.display()));
}

fn hold_first_slot(home: &Path) -> File {
    let dir = home.join("check-slots");
    fs::create_dir_all(&dir).unwrap();
    let slot = File::create(dir.join("slot-1.lock")).unwrap();
    slot.try_lock().unwrap();
    slot
}

#[tokio::test]
async fn one_slot_serializes_task_checks_processes_and_the_tool_reports_its_wait() {
    let home = tempfile::tempdir().unwrap();
    let first_work = tempfile::tempdir().unwrap();
    let second_work = tempfile::tempdir().unwrap();
    let (script, body, first_cmd) = if cfg!(windows) {
        (
            "first.cmd",
            r"@echo off
echo started>first-started
for /L %%i in (1,1,60) do (
    if exist release goto done
    if not exist first-started exit /b 1
    ping -n 2 127.0.0.1 >nul
)
exit /b 1
:done
echo done>first-finished
",
            // Explicitly in the check's folder: with NoDefaultCurrentDirectoryInExePath set (as
            // on some workers), cmd doesn't look for a bare `first.cmd` there.
            r".\first.cmd",
        )
    } else {
        (
            "first.sh",
            r"echo started >first-started
until [ -e release ]; do
    test -e first-started || exit 1
    sleep 0.05
done
echo done >first-finished
",
            "sh first.sh",
        )
    };
    let script = first_work.path().join(script);
    if cfg!(windows) {
        // Use DOS line endings for the batch file (in particular, its goto label).
        let crlf = std::str::from_utf8(&[0x0d, 0x0a]).unwrap();
        fs::write(script, body.replace(char::from(10), crlf)).unwrap();
    } else {
        fs::write(script, body).unwrap();
    }
    let mut first = TaskChecks::start(home.path(), first_work.path(), first_cmd);
    first.run(1).await;
    let first_started = first_work.path().join("first-started");
    tokio::select! {
        () = wait_for_file(&first_started) => {}
        reply = first.reply() => panic!("the first check ended before it started: {reply}"),
    }

    let mut second = TaskChecks::start(
        home.path(),
        second_work.path(),
        "echo started>second-started",
    );
    second.run(2).await;
    wait_for_file(&home.path().join("check-slots").join("ticket-1.lock")).await;
    sleep(Duration::from_millis(150)).await;
    assert!(!second_work.path().join("second-started").exists());

    fs::write(first_work.path().join("release"), "").unwrap();
    let first_reply = first.reply().await;
    assert_eq!(first_reply["result"]["isError"], false, "{first_reply}");
    assert!(first_work.path().join("first-finished").is_file());
    let reply = second.reply().await;
    assert_eq!(reply["id"], 2);
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    assert!(second_work.path().join("second-started").is_file());
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    let (_, waited) = text
        .split_once("; waited ")
        .expect("the tool reports slot wait");
    let (seconds, _) = waited
        .split_once(" s for a check slot on this machine")
        .unwrap();
    assert!(seconds.parse::<f64>().unwrap() >= 0.1, "{text}");
    first.close().await;
    second.close().await;
}

#[tokio::test]
async fn a_check_with_five_quick_runs_starts_with_all_slots_taken() {
    let home = tempfile::tempdir().unwrap();
    let command = "echo ready";
    let mut first = TaskChecks::start(home.path(), home.path(), command);
    for id in 1..=5 {
        first.run(id).await;
        let reply = first.reply().await;
        assert_eq!(reply["result"]["isError"], false, "{reply}");
    }
    first.close().await;

    let holder = hold_first_slot(home.path());
    let work = tempfile::tempdir().unwrap();
    let mut next = TaskChecks::start(home.path(), work.path(), command);
    next.run(1).await;
    let reply = next.reply().await;
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    assert!(!text.contains("; waited "), "{text}");
    assert!(text.contains("9 of 10 runs left"), "{text}");
    drop(holder);
    next.close().await;
}

#[tokio::test]
async fn a_slot_is_available_after_its_holding_process_dies() {
    const HOLDER_HOME: &str = "PROOFKIN_TEST_CHECK_SLOT_HOLDER_HOME";
    if let Some(home) = std::env::var_os(HOLDER_HOME) {
        let home = Path::new(&home);
        let _slot = hold_first_slot(home);
        fs::write(home.join("ready"), "").unwrap();
        std::future::pending::<()>().await;
        return;
    }

    let home = tempfile::tempdir().unwrap();
    let mut holder = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "a_slot_is_available_after_its_holding_process_dies",
        ])
        .envs([(HOLDER_HOME, home.path())])
        .stdout(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    wait_for_file(&home.path().join("ready")).await;
    let mut check = TaskChecks::start(home.path(), home.path(), "echo reclaimed");
    check.run(1).await;
    wait_for_file(&home.path().join("check-slots").join("ticket-1.lock")).await;
    holder.kill().await.unwrap();
    let reply = check.reply().await;
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    assert!(
        home.path()
            .join("check-slots")
            .join("slot-1.lock")
            .is_file()
    );
    check.close().await;
}

#[tokio::test]
async fn a_model_can_cancel_its_slot_wait_without_spending_a_run() {
    let home = tempfile::tempdir().unwrap();
    let slot = hold_first_slot(home.path());
    let mut check = TaskChecks::start(home.path(), home.path(), "echo ready");
    check.run(1).await;
    wait_for_file(&home.path().join("check-slots").join("ticket-1.lock")).await;
    check
        .send(
            json!({ "jsonrpc": "2.0", "method": "notifications/cancelled",
        "params": { "requestId": 1 } }),
        )
        .await;
    // The ping acknowledgement proves the server processed the cancellation.
    check
        .send(json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }))
        .await;
    assert_eq!(check.reply().await["id"], 2);
    drop(slot);

    check.run(3).await;
    let reply = check.reply().await;
    assert_eq!(reply["id"], 3);
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("9 of 10 runs left"), "{text}");
    check.close().await;
}
