//! Reads sent together to the Work IQ CLI, against a fake `workiq mcp` whose reads take time
//! (tests/fixtures/workiq_slow_mcp.py): it answers each read after its own delay, out of
//! order, and can throttle, fail and crash on them. Synthetic data only; nothing reaches
//! Microsoft 365. The transport runs up to 3 reads at once and anything else alone (#2757).

use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::future::join_all;
use proofkin::profile::WorkIqBudget;
use proofkin::tool_progress::{ToolCategory, ToolState, ToolSummary, ToolTally};
use proofkin::workiq::audit::{Audit, CallContext};
use proofkin::workiq::stdio::{MAX_IN_FLIGHT, NoToken, StdioTransport};
use proofkin::workiq::{CallEvent, CallPhase, Class, Client, ToolResult, WorkIqError};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

const SCRIPT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/workiq_slow_mcp.py"
);

/// The baseline workload: mail, calendar and three Teams chats, slow and fast in turn, each
/// read with its delay in milliseconds.
const WORKLOAD: [(&str, &str, u64); 5] = [
    ("mail", "/me/messages?$top=10", 800),
    ("calendar", "/me/calendarView?startDateTime=2026-01-05", 200),
    ("chat A", "/chats/19:chat-a@thread.v2/messages", 600),
    ("chat B", "/chats/19:chat-b@thread.v2/messages", 100),
    ("chat C", "/chats/19:chat-c@thread.v2/messages", 400),
];

/// How long [`WORKLOAD`] took before #2757, when the transport sent one message at a time:
/// measured by this file's timing test on the commit before the change.
const BASELINE_MS: u64 = 2134;

fn python() -> &'static str {
    if cfg!(windows) { "python" } else { "python3" }
}

fn plan(state: &Path, plan: Value) {
    std::fs::write(state.join("plan.json"), plan.to_string()).unwrap();
}

fn client(state: &Path) -> Client {
    Client::with_transport(Arc::new(transport(state, None)), Arc::new(NoToken))
}

fn transport(state: &Path, account: Option<&str>) -> StdioTransport {
    StdioTransport::with_command(python(), &[SCRIPT, state.to_str().unwrap()], account)
}

/// A client whose calls' phases are kept, in the order they were said.
fn watched(state: &Path) -> (Client, Arc<Mutex<Vec<CallEvent>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let kept = seen.clone();
    let client = client(state).with_calls(Arc::new(move |event| kept.lock().unwrap().push(event)));
    (client, seen)
}

/// Each call's phases, by the client's number for it.
fn phases_by_call(seen: &Mutex<Vec<CallEvent>>) -> Vec<Vec<CallPhase>> {
    let seen = seen.lock().unwrap();
    let mut calls: Vec<u64> = seen.iter().map(|event| event.call).collect();
    calls.sort_unstable();
    calls.dedup();
    calls
        .iter()
        .map(|call| {
            seen.iter()
                .filter(|event| event.call == *call)
                .map(|event| event.phase)
                .collect()
        })
        .collect()
}

async fn read(client: &Client, key: &str) -> anyhow::Result<ToolResult> {
    client.call_tool("retrieve", json!({ "query": key })).await
}

/// Reads each key at once, in order, and returns their answers in the same order.
async fn read_together(client: &Client, keys: &[&str]) -> Vec<anyhow::Result<ToolResult>> {
    join_all(keys.iter().map(|key| read(client, key))).await
}

fn text(result: &ToolResult) -> &str {
    result.content[0]["text"].as_str().unwrap()
}

/// The most calls the fake had in flight at once.
fn most_in_flight(calls: &[Value]) -> u64 {
    calls
        .iter()
        .filter_map(|call| call["in_flight"].as_u64())
        .max()
        .unwrap_or(0)
}

/// Where the fake recorded `event` for `key` the `nth` time (from 0), in calls.jsonl.
fn at(calls: &[Value], event: &str, key: &str, nth: usize) -> usize {
    calls
        .iter()
        .enumerate()
        .filter(|(_, call)| call["event"] == event && call["key"] == key)
        .nth(nth)
        .unwrap_or_else(|| panic!("no {event} #{nth} of {key}: {calls:?}"))
        .0
}

fn count(calls: &[Value], event: &str) -> usize {
    calls.iter().filter(|call| call["event"] == event).count()
}

/// What the fake recorded in calls.jsonl.
fn calls(state: &Path) -> Vec<Value> {
    std::fs::read_to_string(state.join("calls.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn events<'a>(calls: &'a [Value], event: &str, key: &str) -> Vec<&'a Value> {
    calls
        .iter()
        .filter(|call| call["event"] == event && call["key"] == key)
        .collect()
}

fn answered_key(text: &str) -> String {
    let answer: Value = serde_json::from_str(text).unwrap();
    answer["key"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn the_slow_fixture_answers_reads_sent_together_out_of_order_and_records_them() {
    let state = tempfile::tempdir().unwrap();
    plan(
        state.path(),
        json!({
            "/me/messages": { "delay_ms": 600 },
            "/chats/19:fast@thread.v2/messages": { "delay_ms": 50 },
            "busy": { "throttle": 1, "retry_after": 0.2 },
            "broken": { "fail": "The synthetic read failed." },
        }),
    );
    let mut child = Command::new(python())
        .args([SCRIPT, state.path().to_str().unwrap(), "mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let fetch = |id: u64, url: &str| {
        json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": { "name": "fetch", "arguments": { "entityUrls": [url] } } })
    };
    let retrieve = |id: u64, query: &str| {
        json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": { "name": "retrieve", "arguments": { "query": query } } })
    };
    let messages = [
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
        fetch(2, "/me/messages"),
        fetch(3, "/chats/19:fast@thread.v2/messages"),
        retrieve(4, "busy"),
        retrieve(5, "broken"),
        retrieve(6, "busy"),
    ];
    let mut all = String::new();
    for message in &messages {
        all.push_str(&format!("{message}\n"));
    }
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(all.as_bytes()).await.unwrap();
    stdin.flush().await.unwrap();

    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut answers: Vec<Value> = Vec::new();
    let reading = async {
        while answers.len() < messages.len() {
            let line = lines.next_line().await.unwrap().expect("the fake stopped");
            answers.push(serde_json::from_str(&line).unwrap());
        }
    };
    tokio::time::timeout(Duration::from_secs(20), reading)
        .await
        .expect("the fake answered every message");
    drop(stdin);

    let order: Vec<u64> = answers.iter().map(|a| a["id"].as_u64().unwrap()).collect();
    let at = |id: u64| order.iter().position(|&seen| seen == id).unwrap();
    assert!(at(3) < at(2), "the fast read is answered first: {order:?}");
    assert_eq!(order.last(), Some(&2), "the slow read is answered last");
    let result = |id: u64| &answers[at(id)]["result"];
    assert_eq!(result(2)["isError"], false);
    assert_eq!(
        answered_key(result(2)["content"][0]["text"].as_str().unwrap()),
        "/me/messages"
    );
    assert_eq!(
        result(4)["isError"],
        true,
        "the first busy read is throttled"
    );
    assert_eq!(result(4)["structuredContent"]["errorCode"], "Throttled");
    assert_eq!(result(4)["structuredContent"]["retryAfterSeconds"], 0.2);
    assert_eq!(result(5)["isError"], true);
    assert_eq!(
        result(5)["content"][0]["text"],
        "The synthetic read failed."
    );
    assert_eq!(
        result(6)["isError"],
        false,
        "only the first busy read is throttled"
    );

    let calls = calls(state.path());
    assert_eq!(calls[0]["event"], "start");
    let received = calls.iter().filter(|call| call["event"] == "received");
    assert_eq!(received.count(), 5, "every tools/call is recorded once");
    let fast = events(&calls, "received", "/chats/19:fast@thread.v2/messages");
    assert!(
        fast[0]["in_flight"].as_u64().unwrap() >= 2,
        "the fast read came while the slow one was still waiting: {calls:?}"
    );
    // The two busy reads are answered at once, so their answers are recorded in either order:
    // match each to its request by id.
    let received_busy: Vec<u64> = events(&calls, "received", "busy")
        .into_iter()
        .map(|call| call["id"].as_u64().unwrap())
        .collect();
    assert_eq!(
        received_busy,
        [4, 6],
        "the busy reads came in the order sent"
    );
    let busy: Vec<&Value> = events(&calls, "answered", "busy");
    assert_eq!(busy.len(), 2, "each busy read is answered once: {calls:?}");
    let outcome = |id: u64| {
        let answered = busy.iter().find(|call| call["id"] == id);
        answered.unwrap_or_else(|| panic!("no answer to #{id}: {calls:?}"))["outcome"].clone()
    };
    assert_eq!(outcome(4), "throttled", "the first busy read is throttled");
    assert_eq!(outcome(6), "ok", "only the first busy read is throttled");
    let broken = events(&calls, "answered", "broken");
    assert_eq!(broken[0]["id"], 5);
    assert_eq!(broken[0]["outcome"], "failed");
}

#[tokio::test]
async fn the_cli_transport_waits_out_the_fakes_throttle_and_reports_its_failures() {
    let state = tempfile::tempdir().unwrap();
    plan(
        state.path(),
        json!({
            "busy": { "throttle": 1, "retry_after": 0.2 },
            "broken": { "fail": "The synthetic read failed." },
            "send busy": { "throttle": 1, "retry_after": 0.2 },
        }),
    );
    let client = client(state.path());

    let busy = client
        .call_tool("retrieve", json!({ "query": "busy" }))
        .await
        .unwrap();
    let broken = client
        .call_tool("retrieve", json!({ "query": "broken" }))
        .await
        .unwrap_err();
    let change = client
        .call_tool("send_mail", json!({ "query": "send busy" }))
        .await
        .unwrap_err();

    assert_eq!(
        answered_key(busy.content[0]["text"].as_str().unwrap()),
        "busy"
    );
    let class = |error: &anyhow::Error| error.downcast_ref::<WorkIqError>().unwrap().class.clone();
    assert_eq!(class(&broken), Class::Tool);
    assert_eq!(
        class(&change),
        Class::Throttled(Some(Duration::from_millis(200)))
    );
    let calls = calls(state.path());
    assert_eq!(
        events(&calls, "received", "busy").len(),
        2,
        "sent again after the wait"
    );
    assert_eq!(events(&calls, "received", "broken").len(), 1);
    assert_eq!(
        events(&calls, "received", "send busy").len(),
        1,
        "a throttled change is never sent again"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_of_mail_calendar_and_three_chats_sent_together_get_their_own_answers_and_are_timed()
{
    let state = tempfile::tempdir().unwrap();
    let mut delays = serde_json::Map::new();
    for (_, url, delay) in WORKLOAD {
        delays.insert(url.to_string(), json!({ "delay_ms": delay }));
    }
    plan(state.path(), Value::Object(delays));
    let client = client(state.path());
    // Starts the CLI and its session first, so only the reads are timed.
    client.list_tools().await.unwrap();

    let sum: u64 = WORKLOAD.iter().map(|(_, _, delay)| delay).sum();
    let slowest = WORKLOAD.iter().map(|(_, _, delay)| *delay).max().unwrap();
    // A CI machine can stand still for seconds, which makes a round look slow: time up to
    // three. Reads sent one at a time take at least the sum of their delays in every round.
    let mut round = 0;
    let (elapsed, finished) = loop {
        round += 1;
        let start = Instant::now();
        let reads = WORKLOAD.iter().map(|(_, url, _)| {
            let client = &client;
            async move {
                let result = client
                    .call_tool("fetch", json!({ "entityUrls": [url] }))
                    .await;
                (result, start.elapsed())
            }
        });
        let done = join_all(reads).await;
        let elapsed = start.elapsed();

        let mut finished = Vec::new();
        for ((name, url, _), (result, at)) in WORKLOAD.iter().zip(done) {
            let result = result.unwrap_or_else(|e| panic!("{name}: {e:#}"));
            assert_eq!(
                answered_key(text(&result)),
                *url,
                "{name} gets its own answer"
            );
            finished.push(format!("{name} {} ms", at.as_millis()));
        }
        let calls = calls(state.path());
        for (name, url, _) in WORKLOAD {
            assert_eq!(
                events(&calls, "received", url).len(),
                round,
                "{name} is sent once a round"
            );
        }
        if elapsed < Duration::from_millis(sum) || round == 3 {
            break (elapsed, finished);
        }
    };
    let calls = calls(state.path());
    let starts = calls.iter().filter(|call| call["event"] == "start").count();
    assert_eq!(starts, 1, "one CLI process answers them all");
    let in_flight = most_in_flight(&calls);
    assert!(elapsed >= Duration::from_millis(slowest));
    assert_eq!(
        in_flight, MAX_IN_FLIGHT as u64,
        "the reads overlap, at most {MAX_IN_FLIGHT} at a time"
    );
    assert!(
        elapsed < Duration::from_millis(sum),
        "overlapping reads take less than their delays added up: {elapsed:?}"
    );
    // Before #2757 the transport sent one message at a time: the same reads, each sent once
    // the one before it was answered, on this machine now.
    let start = Instant::now();
    for (name, url, _) in WORKLOAD {
        let result = client
            .call_tool("fetch", json!({ "entityUrls": [url] }))
            .await
            .unwrap_or_else(|e| panic!("{name}, one at a time: {e:#}"));
        assert_eq!(answered_key(text(&result)), url);
    }
    let one_at_a_time = start.elapsed();
    assert!(
        elapsed < one_at_a_time,
        "overlapped {elapsed:?}, one at a time {one_at_a_time:?}"
    );
    println!(
        "AFTER #2757 Work IQ CLI stdio transport: {} reads sent together (mail, calendar \
         and 3 Teams chats) took {} ms; the same reads one at a time, as before #2757, took \
         {} ms here ({BASELINE_MS} ms measured on the commit before #2757); their delays add \
         up to {sum} ms and the slowest is {slowest} ms; at most {in_flight} in flight at the \
         CLI; finished at: {}",
        WORKLOAD.len(),
        elapsed.as_millis(),
        one_at_a_time.as_millis(),
        finished.join(", "),
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn five_reads_sent_together_run_three_at_a_time_and_say_which_wait_for_a_slot() {
    let state = tempfile::tempdir().unwrap();
    let keys = ["r1", "r2", "r3", "r4", "r5"];
    let mut delays = serde_json::Map::new();
    for key in keys {
        delays.insert(key.to_string(), json!({ "delay_ms": 300 }));
    }
    plan(state.path(), Value::Object(delays));
    let (client, seen) = watched(state.path());
    client.list_tools().await.unwrap();

    let done = read_together(&client, &keys).await;

    for (key, result) in keys.iter().zip(done) {
        let result = result.unwrap_or_else(|e| panic!("{key}: {e:#}"));
        assert_eq!(
            answered_key(text(&result)),
            *key,
            "{key} gets its own answer"
        );
    }
    let calls = calls(state.path());
    assert_eq!(
        most_in_flight(&calls),
        MAX_IN_FLIGHT as u64,
        "never more than {MAX_IN_FLIGHT} at the CLI: {calls:?}"
    );
    let phases = phases_by_call(&seen);
    assert_eq!(phases.len(), keys.len(), "one call each: {phases:?}");
    let running = [CallPhase::Running, CallPhase::Finished { ok: true }];
    let queued = [
        CallPhase::Queued,
        CallPhase::Running,
        CallPhase::Finished { ok: true },
    ];
    let waited = phases.iter().filter(|call| call[..] == queued).count();
    let ran = phases.iter().filter(|call| call[..] == running).count();
    assert_eq!(
        (ran, waited),
        (MAX_IN_FLIGHT, keys.len() - MAX_IN_FLIGHT),
        "the first {MAX_IN_FLIGHT} run at once, the others are queued first: {phases:?}"
    );
    let seen = seen.lock().unwrap();
    assert!(seen.iter().all(|event| event.tool == "retrieve"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_sent_among_reads_runs_alone_once_after_the_reads_before_it() {
    let state = tempfile::tempdir().unwrap();
    plan(
        state.path(),
        json!({
            "before 1": { "delay_ms": 300 },
            "before 2": { "delay_ms": 200 },
            "mail": { "delay_ms": 100 },
            "after 1": { "delay_ms": 50 },
            "after 2": { "delay_ms": 50 },
        }),
    );
    let client = client(state.path());
    client.list_tools().await.unwrap();

    let change = client.call_tool("send_mail", json!({ "query": "mail" }));
    let (before, mail, after) = tokio::join!(
        read_together(&client, &["before 1", "before 2"]),
        change,
        read_together(&client, &["after 1", "after 2"]),
    );

    assert_eq!(answered_key(text(&mail.unwrap())), "mail");
    for result in before.into_iter().chain(after) {
        result.unwrap();
    }
    let calls = calls(state.path());
    assert_eq!(
        events(&calls, "received", "mail").len(),
        1,
        "the change is sent once"
    );
    assert_eq!(
        events(&calls, "received", "mail")[0]["in_flight"],
        1,
        "nothing else is in flight with the change: {calls:?}"
    );
    let mail_sent = at(&calls, "received", "mail", 0);
    let mail_done = at(&calls, "answered", "mail", 0);
    for key in ["before 1", "before 2"] {
        assert!(
            at(&calls, "answered", key, 0) < mail_sent,
            "{key}, sent before the change, is answered before it is sent: {calls:?}"
        );
    }
    for key in ["after 1", "after 2"] {
        assert!(
            at(&calls, "received", key, 0) > mail_done,
            "{key}, sent after the change, waits for its answer: {calls:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crash_sends_the_reads_in_flight_again_to_a_new_cli_but_never_a_change() {
    let state = tempfile::tempdir().unwrap();
    plan(
        state.path(),
        json!({
            "slow 1": { "delay_ms": 400 },
            "slow 2": { "delay_ms": 400 },
            "crash": { "exit": true },
            "send crash": { "exit": true },
        }),
    );
    let client = client(state.path());
    client.list_tools().await.unwrap();

    let done = read_together(&client, &["slow 1", "slow 2", "crash"]).await;

    for (key, result) in ["slow 1", "slow 2", "crash"].iter().zip(done) {
        let result = result.unwrap_or_else(|e| panic!("{key}: {e:#}"));
        assert_eq!(answered_key(text(&result)), *key);
    }
    let calls_now = calls(state.path());
    assert_eq!(count(&calls_now, "exit"), 1);
    assert_eq!(count(&calls_now, "start"), 2, "one new CLI for all three");
    assert_eq!(
        count(&calls_now, "initialize"),
        2,
        "the new CLI gets the handshake again"
    );
    assert_eq!(events(&calls_now, "received", "crash").len(), 2);

    let change = client
        .call_tool("send_mail", json!({ "query": "send crash" }))
        .await
        .unwrap_err();
    let failure = change.downcast_ref::<WorkIqError>().unwrap();
    assert_eq!(failure.class, Class::UncertainChange, "{failure}");
    let calls_now = calls(state.path());
    assert_eq!(
        events(&calls_now, "received", "send crash").len(),
        1,
        "a change the CLI may have made is never sent again"
    );
    let after = read(&client, "slow 1").await.unwrap();
    assert_eq!(answered_key(text(&after)), "slow 1");
    assert_eq!(count(&calls(state.path()), "start"), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_sent_again_after_a_crash_says_it_is_retrying_until_the_new_cli_has_it() {
    let state = tempfile::tempdir().unwrap();
    plan(state.path(), json!({ "crash": { "exit": true } }));
    let (client, seen) = watched(state.path());
    client.list_tools().await.unwrap();

    let answer = read(&client, "crash").await.unwrap();

    assert_eq!(answered_key(text(&answer)), "crash");
    assert_eq!(count(&calls(state.path()), "start"), 2);
    let phases = phases_by_call(&seen);
    assert_eq!(
        phases[0],
        [
            CallPhase::Running,
            CallPhase::Retrying,
            CallPhase::Running,
            CallPhase::Finished { ok: true },
        ],
        "{phases:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_nobody_waits_for_keeps_its_slot_until_answered_and_its_answer_reaches_no_one() {
    let state = tempfile::tempdir().unwrap();
    plan(
        state.path(),
        json!({
            "abandoned": { "delay_ms": 900 },
            "q1": { "delay_ms": 200 },
            "q2": { "delay_ms": 200 },
            "q3": { "delay_ms": 200 },
        }),
    );
    let client = client(state.path());
    client.list_tools().await.unwrap();

    let gave_up = tokio::time::timeout(Duration::from_millis(150), read(&client, "abandoned"));
    assert!(gave_up.await.is_err(), "the caller stopped waiting");
    let done = read_together(&client, &["q1", "q2", "q3"]).await;

    for (key, result) in ["q1", "q2", "q3"].iter().zip(done) {
        assert_eq!(answered_key(text(&result.unwrap())), *key);
    }
    let calls_now = calls(state.path());
    assert_eq!(
        most_in_flight(&calls_now),
        MAX_IN_FLIGHT as u64,
        "the abandoned read still counts while the CLI works on it: {calls_now:?}"
    );
    tokio::time::sleep(Duration::from_millis(1000)).await;
    let calls_now = calls(state.path());
    assert_eq!(events(&calls_now, "answered", "abandoned").len(), 1);
    let next = read(&client, "q1").await.unwrap();
    assert_eq!(
        answered_key(text(&next)),
        "q1",
        "the late answer is dropped"
    );
    assert_eq!(
        count(&calls(state.path()), "start"),
        1,
        "the CLI keeps running for the others"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_throttled_read_gives_up_its_slot_while_it_waits_to_be_sent_again() {
    let state = tempfile::tempdir().unwrap();
    plan(
        state.path(),
        json!({
            "busy": { "throttle": 1, "retry_after": 0.3 },
            "f1": { "delay_ms": 1000 },
            "f2": { "delay_ms": 1000 },
            "f3": { "delay_ms": 1000 },
        }),
    );
    let (client, seen) = watched(state.path());
    client.list_tools().await.unwrap();

    let done = read_together(&client, &["busy", "f1", "f2", "f3"]).await;

    for (key, result) in ["busy", "f1", "f2", "f3"].iter().zip(done) {
        assert_eq!(answered_key(text(&result.unwrap())), *key);
    }
    let calls = calls(state.path());
    assert!(
        at(&calls, "received", "f3", 0) < at(&calls, "received", "busy", 1),
        "f3 takes the throttled read's slot while it waits: {calls:?}"
    );
    let phases = phases_by_call(&seen);
    assert_eq!(
        phases[0],
        [
            CallPhase::Running,
            CallPhase::Retrying,
            CallPhase::Queued,
            CallPhase::Running,
            CallPhase::Finished { ok: true },
        ],
        "sent again, it waits for a slot like any other read: {phases:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_sent_together_never_spend_more_than_the_budget() {
    let state = tempfile::tempdir().unwrap();
    let keys = ["b1", "b2", "b3", "b4", "b5"];
    let mut delays = serde_json::Map::new();
    for key in keys {
        delays.insert(key.to_string(), json!({ "delay_ms": 300 }));
    }
    plan(state.path(), Value::Object(delays));
    let budget = WorkIqBudget {
        calls_per_day: Some(3),
        ..WorkIqBudget::default()
    };
    let audit = Audit::new(state.path().join("audit.jsonl"), "alice", budget);
    let client = client(state.path()).with_audit(Arc::new(audit));
    let context = CallContext::command();

    let done = join_all(
        keys.iter()
            .map(|key| client.call_tool_in(&context, "retrieve", json!({ "query": key }))),
    )
    .await;

    let refused = done
        .iter()
        .filter_map(|result| result.as_ref().err())
        .map(|error| error.downcast_ref::<WorkIqError>().unwrap().class.clone())
        .collect::<Vec<_>>();
    assert_eq!(refused, [Class::OverBudget, Class::OverBudget]);
    assert_eq!(count(&calls(state.path()), "received"), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn two_accounts_reads_run_on_their_own_clis_each_with_its_own_slots() {
    let (alice_state, bob_state) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let keys = ["k1", "k2", "k3", "k4"];
    let mut delays = serde_json::Map::new();
    for key in keys {
        delays.insert(key.to_string(), json!({ "delay_ms": 300 }));
    }
    for state in [&alice_state, &bob_state] {
        plan(state.path(), Value::Object(delays.clone()));
    }
    let alice = transport(alice_state.path(), Some("alice@contoso.example"));
    let bob = transport(bob_state.path(), Some("bob@contoso.example"));
    let alice = Client::with_transport(Arc::new(alice), Arc::new(NoToken));
    let bob = Client::with_transport(Arc::new(bob), Arc::new(NoToken));

    let (for_alice, for_bob) =
        tokio::join!(read_together(&alice, &keys), read_together(&bob, &keys),);

    for (account, state, done) in [
        ("alice@contoso.example", &alice_state, for_alice),
        ("bob@contoso.example", &bob_state, for_bob),
    ] {
        for (key, result) in keys.iter().zip(done) {
            let answer: Value = serde_json::from_str(text(&result.unwrap())).unwrap();
            assert_eq!(answer["key"], *key);
            assert_eq!(answer["account"], account, "answered by {account}'s CLI");
        }
        let calls = calls(state.path());
        let starts: Vec<&Value> = calls.iter().filter(|c| c["event"] == "start").collect();
        assert_eq!(starts.len(), 1);
        assert_eq!(starts[0]["account"], account);
        assert_eq!(
            most_in_flight(&calls),
            MAX_IN_FLIGHT as u64,
            "{account} has slots of its own"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_idle_cli_is_stopped_and_the_next_read_starts_one_with_the_handshake_again() {
    let state = tempfile::tempdir().unwrap();
    plan(state.path(), json!({ "long": { "delay_ms": 800 } }));
    let transport = transport(state.path(), None).with_idle_limit(Duration::from_millis(300));
    let client = Client::with_transport(Arc::new(transport), Arc::new(NoToken));

    let first = read(&client, "long").await.unwrap();
    assert_eq!(answered_key(text(&first)), "long");
    assert_eq!(
        count(&calls(state.path()), "start"),
        1,
        "a CLI with a read in flight isn't idle"
    );
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let next = read(&client, "short").await.unwrap();

    assert_eq!(answered_key(text(&next)), "short");
    let calls = calls(state.path());
    assert_eq!(count(&calls, "start"), 2, "the idle CLI was stopped");
    assert_eq!(count(&calls, "initialize"), 2, "{calls:?}");
}

/// One turn's reads of mail, calendar and three chats, fetched together by their paths, each
/// with its delay in milliseconds: three run at once and two wait for a slot at first.
const TURN: [(&str, u64); 5] = [
    ("/me/messages?$top=10", 1200),
    ("/me/calendarView?startDateTime=2026-01-05", 300),
    ("/chats/19:chat-a@thread.v2/messages", 900),
    ("/chats/19:chat-b@thread.v2/messages", 300),
    ("/chats/19:chat-c@thread.v2/messages", 600),
];

#[tokio::test(flavor = "multi_thread")]
async fn a_turns_tool_summary_counts_reads_by_source_running_and_queued_before_they_finish() {
    let state = tempfile::tempdir().unwrap();
    let mut delays = serde_json::Map::new();
    for (path, delay_ms) in TURN {
        delays.insert(path.to_string(), json!({ "delay_ms": delay_ms }));
    }
    plan(state.path(), Value::Object(delays));
    let tally = ToolTally::default();
    let client = client(state.path()).counting_in(&tally);
    client.list_tools().await.unwrap();
    assert_eq!(tally.summary(), None, "listing the tools calls none");

    let mut sent = Vec::new();
    let paths: Vec<[&str; 1]> = TURN.iter().map(|(path, _)| [*path]).collect();
    let reads = join_all(paths.iter().map(|path| client.fetch(path)));
    let done = tally.during(reads, |summary| sent.push(summary)).await;

    for result in done {
        result.unwrap();
    }
    assert!(
        sent.iter()
            .all(|s| s.running as usize <= MAX_IN_FLIGHT && s.queued.is_some()),
        "never more running than the CLI's slots, and the CLI says how many wait: {sent:?}"
    );
    assert!(
        sent.iter()
            .any(|s| s.running as usize == MAX_IN_FLIGHT && s.queued > Some(0)),
        "three run while others wait for a slot: {sent:?}"
    );
    assert!(
        sent.iter()
            .any(|s| s.state == ToolState::Running && s.complete > 0 && s.complete < 5),
        "counts come while the turn runs, before its reads all finish: {sent:?}"
    );
    assert!(
        sent.iter()
            .all(|s| s.running + s.queued.unwrap_or(0) + s.complete + s.failed <= 5),
        "{sent:?}"
    );
    let wire = serde_json::to_string(&sent).unwrap();
    for private in ["/me", "calendarView", "chat-a", "19:", "fetch", "total"] {
        assert!(!wire.contains(private), "{private} in {wire}");
    }
    let sources = vec![
        ToolCategory::Mail,
        ToolCategory::Calendar,
        ToolCategory::Teams,
    ];
    assert_eq!(
        tally.summary().unwrap(),
        ToolSummary {
            category: ToolCategory::Microsoft365,
            sources,
            queued: Some(0),
            running: 0,
            complete: 5,
            failed: 0,
            state: ToolState::Done,
        }
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn each_turns_tool_summary_starts_clean_says_retrying_and_counts_failed_and_stopped_reads() {
    let state = tempfile::tempdir().unwrap();
    plan(
        state.path(),
        json!({
            "busy": { "throttle": 1, "retry_after": 0.6 },
            "broken": { "fail": "no such mailbox" },
            "slow": { "delay_ms": 1500 },
            "next": { "delay_ms": 100 },
        }),
    );
    let first = ToolTally::default();
    let asked = client(state.path()).counting_in(&first);
    asked.list_tools().await.unwrap();

    // A throttled read and one that fails, in the same turn.
    let mut sent = Vec::new();
    let both = async { tokio::join!(read(&asked, "busy"), read(&asked, "broken")) };
    let (busy, broken) = first.during(both, |summary| sent.push(summary)).await;
    busy.unwrap();
    broken.unwrap_err();
    assert!(
        sent.iter()
            .any(|s| s.state == ToolState::Retrying && s.running == 1 && s.failed == 1),
        "the throttled read waits to be sent again, and still counts as running: {sent:?}"
    );
    let summary = first.summary().unwrap();
    assert_eq!(
        (summary.running, summary.complete, summary.failed),
        (0, 1, 1)
    );
    assert_eq!(summary.state, ToolState::Done);

    // The turn is stopped while a read runs: it is neither complete nor failed.
    let stopped = first.during(read(&asked, "slow"), |_| {});
    let stopped = tokio::time::timeout(Duration::from_millis(300), stopped).await;
    assert!(stopped.is_err(), "the turn was stopped");
    let cancelled = first.summary().unwrap();
    assert_eq!(
        (cancelled.running, cancelled.complete, cancelled.failed),
        (0, 1, 1)
    );
    assert_eq!(cancelled.state, ToolState::Cancelled);

    // The next turn counts in a tally of its own, with a client of its own: nothing of the
    // first turn's calls, nor the stopped read's late answer, reaches it.
    let second = ToolTally::default();
    let next = client(state.path()).counting_in(&second);
    assert_eq!(second.summary(), None);
    let mut sent = Vec::new();
    let answer = second.during(read(&next, "next"), |s| sent.push(s)).await;
    answer.unwrap();
    assert!(sent.iter().all(|s| s.complete + s.failed <= 1), "{sent:?}");
    // Counts looks, not time: a CI machine that stands still for seconds uses up only one.
    let mut looks = 0;
    while events(&calls(state.path()), "answered", "slow").is_empty() {
        looks += 1;
        assert!(looks < 100, "the stopped read is never answered");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        first.summary().unwrap(),
        cancelled,
        "the late answer changes nothing"
    );
    assert_eq!(
        second.summary().unwrap(),
        ToolSummary {
            category: ToolCategory::Microsoft365,
            sources: Vec::new(),
            queued: Some(0),
            running: 0,
            complete: 1,
            failed: 0,
            state: ToolState::Done,
        }
    );
}
