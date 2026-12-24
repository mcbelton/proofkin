//! Test only: the routes the web UI's performance fixture (`e2e/perf/`, issue #3185) adds live
//! content through, while the page is open, as the boss's own paths add it: feed lines, task
//! progress from the stand-in peers, stand-in queue items and Inbox items. Only tests and a
//! build with the `test-peers` cargo feature have them, and such a build serves them only while
//! `PROOFKIN_TEST_PEERS` names the stand-in peers, which go only on a throwaway test profile
//! (see [`crate::test_peers`]). Like the API's other routes, they answer only the owner's
//! session.
//!
//! - `POST /api/test/feed` `{"items": [{"level": "info", "text": "…"}]}`: feed lines, as the
//!   agent's own system lines; answers `{"added": n}`.
//! - `POST /api/test/progress` `{"text": "…", "phase": "running"}`: progress every stand-in
//!   reports on each task it runs for this agent (see [`crate::test_peers::push_progress`]);
//!   answers `{"stand_ins": n}`.
//! - `POST /api/test/standin` `{"entry": {…}}`: a question in the stand-in's log, as it decided
//!   it (see [`crate::standin::log::record_entry`]); answers `{"id": "…"}`.
//! - `POST /api/test/inbox` `{"source": "mail", "id": "…", "at": …, "sender": {…}, "where":
//!   "…", "subject": "…", "text": "…"}`: an item that arrives in the Inbox, kept as a source's
//!   are (see [`crate::inbox::Item::keep`]); answers `{"request": "…", "added": "new"}`.

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::routing::post;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiError, AppState, bad_request, internal};
use crate::inbox::{Added, Arrived, Ask, Item, Requests, Sender, Source};
use crate::protocol::{Phase, Progress};

/// The most feed lines one call adds.
const MAX_LINES: usize = 5000;

/// The routes, when this agent serves them: under test, or with stand-in peers.
pub(super) fn routes() -> Router<AppState> {
    let peers = std::env::var_os(crate::test_peers::ENV).is_some_and(|v| !v.is_empty());
    if !cfg!(test) && !peers {
        return Router::new();
    }
    Router::new()
        .route("/api/test/feed", post(feed))
        .route("/api/test/progress", post(progress))
        .route("/api/test/standin", post(standin))
        .route("/api/test/inbox", post(inbox))
}

fn parse<T: serde::de::DeserializeOwned>(body: Value) -> Result<T, ApiError> {
    serde_json::from_value(body).map_err(bad_request)
}

#[derive(Deserialize)]
struct Line {
    level: String,
    text: String,
}

#[derive(Deserialize)]
struct Lines {
    items: Vec<Line>,
}

async fn feed(State(s): State<AppState>, Json(body): Json<Value>) -> Result<Json<Value>, ApiError> {
    let Lines { items } = parse(body)?;
    if items.len() > MAX_LINES {
        return Err(bad_request(format!(
            "at most {MAX_LINES} feed lines a call, not {}",
            items.len()
        )));
    }
    if let Some(line) = items
        .iter()
        .find(|line| !matches!(line.level.as_str(), "info" | "warn" | "error"))
    {
        return Err(bad_request(format!(
            "a feed line's level is info, warn or error, not {:?}",
            line.level
        )));
    }
    if items.iter().any(|line| line.text.trim().is_empty()) {
        return Err(bad_request("a feed line needs its text"));
    }
    let added = items.len();
    for line in items {
        s.system(&line.level, line.text);
    }
    Ok(Json(json!({ "added": added })))
}

#[derive(Deserialize)]
struct Pushed {
    text: String,
    #[serde(default)]
    phase: Phase,
}

async fn progress(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let Pushed { text, phase } = parse(body)?;
    if text.trim().is_empty() {
        return Err(bad_request("progress needs its text"));
    }
    let stand_ins = crate::test_peers::push_progress(s.agent.id(), Progress::new(phase, text));
    Ok(Json(json!({ "stand_ins": stand_ins })))
}

#[derive(Deserialize)]
struct Logged {
    entry: Value,
}

async fn standin(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let Logged { mut entry } = parse(body)?;
    // The log gives it its ID.
    if let Some(fields) = entry.as_object_mut() {
        fields.entry("id").or_insert_with(|| json!(""));
    }
    let entry = parse(entry)?;
    let logged = crate::standin::log::record_entry(&s.profile_now(), entry)
        .map_err(|e| internal(format!("{e:#}")))?;
    Ok(Json(json!({ "id": logged.id })))
}

#[derive(Deserialize)]
struct NewItem {
    source: Source,
    id: String,
    at: u64,
    sender: Sender,
    #[serde(rename = "where")]
    place: String,
    #[serde(default)]
    place_name: Option<String>,
    #[serde(default)]
    link: Option<String>,
    #[serde(default)]
    subject: String,
    text: String,
    #[serde(default)]
    ask: Option<Ask>,
}

async fn inbox(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let item: NewItem = parse(body)?;
    if item.id.trim().is_empty() || item.text.trim().is_empty() {
        return Err(bad_request("an Inbox item needs its id and its text"));
    }
    let source = item.source;
    let arrived = Arrived {
        id: item.id,
        at: item.at,
        sender: item.sender,
        place: item.place,
        place_name: item.place_name,
        link: item.link,
        subject: item.subject,
        text: item.text,
        ask: item.ask,
        ..Arrived::default()
    };
    let now = s.clock.secs();
    let added = Requests::update(&s.profile_now(), |requests| {
        Ok(requests.add(Item::keep(source, arrived, now)))
    })
    .map_err(|e| internal(format!("{e:#}")))?;
    let how = match &added {
        Added::New(_) => "new",
        Added::Joined(_) => "joined",
        Added::Seen(_) => "seen",
        Added::Deleted => "deleted",
    };
    Ok(Json(json!({ "request": added.id(), "added": how })))
}

#[cfg(test)]
mod tests {
    use super::super::images::tests::boss;
    use super::*;

    /// Issue #3185: the performance fixture's hooks add what the page shows through the
    /// boss's own paths: feed lines as its system lines, a taken message in the stand-in's
    /// queue under an ID of the log's, an Inbox item as a new request kept as a source's are,
    /// and progress to the stand-ins connected (none here). Each refuses a body it can't use
    /// with the API's JSON error, adding nothing.
    #[tokio::test]
    async fn the_perf_hooks_add_feed_lines_queue_items_and_inbox_items_through_the_real_paths() {
        let boss = boss().await;
        let profile = boss.server.shared.profile_now();
        let lines = json!({ "items": [
            { "level": "info", "text": "Plan 2041 started: 6 steps" },
            { "level": "warn", "text": "builder-two is slow to answer" },
        ] });
        assert_eq!(
            boss.post("/api/test/feed", lines).await,
            (200, json!({ "added": 2 }))
        );
        let texts: Vec<Value> = boss
            .server
            .shared
            .feed
            .lock()
            .unwrap()
            .iter()
            .cloned()
            .collect();
        let last: Vec<(&str, &str)> = texts[texts.len() - 2..]
            .iter()
            .map(|i| (i["level"].as_str().unwrap(), i["text"].as_str().unwrap()))
            .collect();
        assert_eq!(
            last,
            [
                ("info", "Plan 2041 started: 6 steps"),
                ("warn", "builder-two is slow to answer")
            ]
        );
        let (status, body) = boss
            .post(
                "/api/test/feed",
                json!({ "items": [{ "level": "loud", "text": "x" }] }),
            )
            .await;
        assert_eq!(status, 400);
        assert!(
            body["error"].as_str().unwrap().contains("not \"loud\""),
            "{body}"
        );

        let now = boss.server.shared.clock.secs();
        let entry = json!({ "entry": {
            "at": now - 60, "asker": { "id": "ana@example.com", "name": "Ana Example" },
            "where": "19:design@thread.v2", "chat_name": "Design review",
            "question": "Can the login page ship this week?", "decision": "take-message",
            "rule": 7, "reason": "no topic covers it",
            "reply": "Alice is away: I took a message.",
        } });
        let (status, body) = boss.post("/api/test/standin", entry).await;
        assert_eq!(status, 200, "{body}");
        let queue = crate::standin::log::queue(&profile, now).unwrap();
        assert_eq!(queue.len(), 1);
        assert_eq!(queue[0].id, body["id"].as_str().unwrap());
        assert_eq!(queue[0].id.len(), 8);
        assert_eq!(queue[0].question, "Can the login page ship this week?");
        let (status, body) = boss
            .post("/api/test/standin", json!({ "entry": { "at": now } }))
            .await;
        assert_eq!(status, 400);
        assert!(body["error"].is_string(), "{body}");

        let item = json!({
            "source": "mail", "id": "perf-m1", "at": now - 30,
            "sender": { "id": "bob@example.com", "name": "Bob Example" }, "where": "Inbox",
            "subject": "Passkey review",
            "text": "Could you review https://github.com/acme/app/pull/12 before Friday?",
            "ask": "direct_message",
        });
        let (status, body) = boss.post("/api/test/inbox", item.clone()).await;
        assert_eq!(
            (status, body["added"].clone()),
            (200, json!("new")),
            "{body}"
        );
        let id = body["request"].as_str().unwrap().to_owned();
        let requests = Requests::load(&profile).unwrap();
        let request = requests.get(&id).unwrap();
        assert_eq!(request.items[0].subject, "Passkey review");
        assert_eq!(request.items[0].ask, Some(Ask::DirectMessage));
        assert!(!request.items[0].refs.is_empty(), "refs found in its text");
        assert_eq!(
            boss.post("/api/test/inbox", item).await,
            (200, json!({ "request": id, "added": "seen" }))
        );
        let (status, body) = boss
            .post(
                "/api/test/inbox",
                json!({ "source": "fax", "id": "x", "text": "x" }),
            )
            .await;
        assert_eq!(status, 400);
        assert!(body["error"].is_string(), "{body}");
        assert_eq!(Requests::load(&profile).unwrap().requests.len(), 1);

        assert_eq!(
            boss.post(
                "/api/test/progress",
                json!({ "text": "Editing src/login.rs" })
            )
            .await,
            (200, json!({ "stand_ins": 0 }))
        );
    }

    /// Issue #3185: the performance fixture (`e2e/perf/fixture.mjs`) writes a profile the boss
    /// reads whole, at about ten times the live boss's data: every task, run, stand-in entry
    /// (200 of them waiting in the queue), Inbox request and Lead message it writes parses as
    /// the boss's own types, none skipped.
    #[test]
    fn the_perf_fixture_writes_a_profile_the_boss_reads_whole() {
        let now = 1_738_324_800_u64;
        let dir = tempfile::tempdir().unwrap();
        let profile = crate::profile::Profile::open_in(dir.path(), "boss").unwrap();
        let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("e2e/perf/fixture.mjs");
        let out = std::process::Command::new("node")
            .env_remove("PROOFKIN_TEST_NOW")
            .arg(&script)
            .arg("--write")
            .arg(&profile.dir)
            .output()
            .expect("node runs");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let counts: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(
            counts,
            json!({
                "tasks": 500, "inbox": 1000, "standin": 500, "standin_waiting": 200,
                "runs": 2000, "feed": 1500, "lead_messages": 2000,
            })
        );

        let clock =
            super::super::clock::Clock::new(Some(now * 1000), true, "127.0.0.1:0".parse().unwrap());
        let (tasks, stopped, next_id) =
            super::super::kept_tasks::load_tasks(&profile.tasks_path(), clock);
        assert_eq!(tasks.len(), 500);
        assert_eq!(stopped.steps + stopped.questions + stopped.others, 0);
        assert!(tasks.iter().all(|t| next_id > t.id));
        assert!(tasks.iter().any(|t| t.plan.is_some()) && tasks.iter().any(|t| t.plan.is_none()));

        let runs = crate::runs::RunRecord::list(&profile.runs_dir()).unwrap();
        assert_eq!(runs.len(), 2000);
        // Without signed evidence no run passes: some finished every step, some didn't.
        assert!(runs.iter().all(|r| !r.passed));
        assert!(runs.iter().any(|r| r.steps_done == r.steps));
        assert!(runs.iter().any(|r| r.steps_done < r.steps));

        let retention = crate::standin::DEFAULT_RETENTION_DAYS as u64 * 86_400;
        let log = crate::standin::log::entries(&profile, now, retention, None).unwrap();
        assert_eq!(log.len(), 500);
        assert_eq!(
            crate::standin::log::queue(&profile, now).unwrap().len(),
            200
        );

        let requests = Requests::load(&profile).unwrap().requests;
        assert_eq!(requests.len(), 1000);
        assert!(requests.iter().any(|r| r.items.len() > 1));

        let sessions = crate::develop::Sessions::of(&profile).list().unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].created_ms, now * 1000 - 2000 * 90_000);
        assert_eq!(sessions[0].messages.len(), 2000);
        assert!(sessions[0].messages.iter().any(|m| !m.tools.is_empty()));

        // The session the UX check's seed starts after the fixture is written (an hour on, here)
        // stays behind it: the page opens the latest changed session, the fixture's.
        let develop = crate::develop::Sessions::of(&profile);
        let seeded = crate::develop::NewSession {
            title: "Passkey sign-in for the login page".to_owned(),
            folder: "app".to_owned(),
            peer: Some("builder-one".to_owned()),
            project: None,
            provider: crate::llm::Provider::Copilot,
            model: None,
            effort: None,
            mode: crate::develop::Mode::default(),
        };
        develop.create(seeded, now * 1000 + 3_600_000).unwrap();
        let ids: Vec<_> = develop.list().unwrap().into_iter().map(|s| s.id).collect();
        assert_eq!(ids.len(), 2);
        assert_eq!(ids[0], "5e5510a1d0c0ffee");
    }
}
