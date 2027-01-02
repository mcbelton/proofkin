//! Web UI server: access token, Host check, security headers and the task API.

mod common;
#[path = "common/factory.rs"]
mod factory_fixture;
#[path = "ui/support.rs"]
mod support;
#[path = "common/told.rs"]
mod told;
// Never built: rustfmt finds the files it formats by their `mod`, not by `include!`.
#[cfg(false)]
#[path = "ui/access.rs"]
mod access;
#[cfg(false)]
#[path = "ui/approval_messages.rs"]
mod approval_messages;
#[cfg(false)]
#[path = "ui/chats.rs"]
mod chats;
#[cfg(false)]
#[path = "ui/checks.rs"]
mod checks;
#[cfg(false)]
#[path = "ui/documents.rs"]
mod documents;
#[cfg(false)]
#[path = "ui/factory.rs"]
mod factory;
#[cfg(false)]
#[path = "ui/get_started.rs"]
mod get_started;
#[cfg(false)]
#[path = "ui/github.rs"]
mod github;
#[cfg(false)]
#[path = "ui/ideas.rs"]
mod ideas;
#[cfg(false)]
#[path = "ui/inbox.rs"]
mod inbox;
#[cfg(false)]
#[path = "ui/knowledge.rs"]
mod knowledge;
#[cfg(false)]
#[path = "ui/lead_sessions.rs"]
mod lead_sessions;
#[cfg(false)]
#[path = "ui/needs_you.rs"]
mod needs_you;
#[cfg(false)]
#[path = "ui/page_assets.rs"]
mod page_assets;
#[cfg(false)]
#[path = "ui/page_design.rs"]
mod page_design;
#[cfg(false)]
#[path = "ui/page_updates.rs"]
mod page_updates;
#[cfg(false)]
#[path = "ui/peers.rs"]
mod peers;
#[cfg(false)]
#[path = "ui/people.rs"]
mod people;
#[cfg(false)]
#[path = "ui/performance_budgets.rs"]
mod performance_budgets;
#[cfg(false)]
#[path = "ui/plan_cards.rs"]
mod plan_cards;
#[cfg(false)]
#[path = "ui/plan_controls.rs"]
mod plan_controls;
#[cfg(false)]
#[path = "ui/plan_editor.rs"]
mod plan_editor;
#[cfg(false)]
#[path = "ui/plan_resumes.rs"]
mod plan_resumes;
#[cfg(false)]
#[path = "ui/plan_sign_offs.rs"]
mod plan_sign_offs;
#[cfg(false)]
#[path = "ui/plan_views.rs"]
mod plan_views;
#[cfg(false)]
#[path = "ui/plans.rs"]
mod plans;
#[cfg(false)]
#[path = "ui/plugins_and_tools.rs"]
mod plugins_and_tools;
#[cfg(false)]
#[path = "ui/releases.rs"]
mod releases;
#[cfg(false)]
#[path = "ui/remote_access.rs"]
mod remote_access;
#[cfg(false)]
#[path = "ui/repositories.rs"]
mod repositories;
#[cfg(false)]
#[path = "ui/runs.rs"]
mod runs;
#[cfg(false)]
#[path = "ui/schedules.rs"]
mod schedules;
#[cfg(false)]
#[path = "ui/settings.rs"]
mod settings;
#[cfg(false)]
#[path = "ui/standin.rs"]
mod standin;
#[cfg(false)]
#[path = "ui/standin_api.rs"]
mod standin_api;
#[cfg(false)]
#[path = "ui/standin_messages.rs"]
mod standin_messages;
#[cfg(false)]
#[path = "ui/standin_places.rs"]
mod standin_places;
#[cfg(false)]
#[path = "ui/standin_setup.rs"]
mod standin_setup;
#[cfg(false)]
#[path = "ui/standin_try.rs"]
mod standin_try;
#[cfg(false)]
#[path = "ui/tasks.rs"]
mod tasks;
#[cfg(false)]
#[path = "ui/trackers.rs"]
mod trackers;
#[cfg(false)]
#[path = "ui/workiq.rs"]
mod workiq;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use common::wait;
use iroh::{Endpoint, endpoint::presets};
use proofkin::audit::{AuditEntry, AuditLog};
use proofkin::invite::{self, Invite};
use proofkin::models::Offered;
use proofkin::peer_usage::Caps;
use proofkin::repo_access::{Own, Permissions, RepoAccess, RepoPermission};
use proofkin::shares::ShareStore;
use proofkin::trust::GithubAccount;
use proofkin::ui::{self, UiInfo};
use proofkin::{
    Access, Agent, AgentConfig, Executor, LlmTask, Network, Profile, Provider, Ran, SecretKey,
    TaskContext, TrustedPeer,
};
use serde_json::{Value, json};
use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System, UpdateKind};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::TcpStream;
use tokio::sync::Semaphore;

use support::*;

// Each area's tests (#4944), included rather than modules so that their names stay
// `ui::<test>`, as the claims, CI's gates and its recorded test times have them.
include!("ui/access.rs");
include!("ui/approval_messages.rs");
include!("ui/chats.rs");
include!("ui/checks.rs");
include!("ui/documents.rs");
include!("ui/factory.rs");
include!("ui/get_started.rs");
include!("ui/github.rs");
include!("ui/ideas.rs");
include!("ui/inbox.rs");
include!("ui/knowledge.rs");
include!("ui/lead_sessions.rs");
include!("ui/needs_you.rs");
include!("ui/page_assets.rs");
include!("ui/page_design.rs");
include!("ui/page_updates.rs");
include!("ui/peers.rs");
include!("ui/people.rs");
include!("ui/performance_budgets.rs");
include!("ui/plan_cards.rs");
include!("ui/plan_controls.rs");
include!("ui/plan_editor.rs");
include!("ui/plan_resumes.rs");
include!("ui/plan_sign_offs.rs");
include!("ui/plan_views.rs");
include!("ui/plans.rs");
include!("ui/plugins_and_tools.rs");
include!("ui/releases.rs");
include!("ui/remote_access.rs");
include!("ui/repositories.rs");
include!("ui/runs.rs");
include!("ui/schedules.rs");
include!("ui/settings.rs");
include!("ui/standin.rs");
include!("ui/standin_api.rs");
include!("ui/standin_messages.rs");
include!("ui/standin_places.rs");
include!("ui/standin_setup.rs");
include!("ui/standin_try.rs");
include!("ui/tasks.rs");
include!("ui/trackers.rs");
include!("ui/workiq.rs");

// These tests stay here: each reads a file with `include_str!`, whose path is relative to the
// file the test is in, so it can't move to its area as it is.

#[tokio::test]
async fn ui_shows_health_knowledge_and_fills_in_playbooks() {
    use proofkin::ops::{IncidentEvent, IncidentKind, Monitor, MonitorStore, Sample};
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "solo").unwrap();
    let app = tempfile::tempdir().unwrap();
    let mut shares = ShareStore::with_data(home.path().join("data"));
    let checks = [
        ("health".to_owned(), "exit 0".to_owned()),
        ("ping".to_owned(), "exit 0".to_owned()),
    ]
    .into();
    shares
        .add_with("app", app.path(), Access::Full, checks, false)
        .unwrap();
    let mut monitors = MonitorStore::default();
    let monitor = Monitor {
        name: "api".into(),
        share: "app".into(),
        check: "health".into(),
        every_secs: 60,
        fail_after: 3,
        slo: 99.0,
    };
    monitors.set(monitor.clone(), &shares).unwrap();
    let web = Monitor {
        name: "web".into(),
        check: "ping".into(),
        ..monitor
    };
    monitors.set(web, &shares).unwrap();
    monitors.save(&profile.monitors_path()).unwrap();
    // The 'ping' check is removed later: the 'web' monitor can't run any more.
    shares
        .add_with(
            "app",
            app.path(),
            Access::Full,
            [("health".to_owned(), "exit 0".to_owned())].into(),
            false,
        )
        .unwrap();
    let now = proofkin::runs::unix_now();
    let store = profile.ops_store();
    for ok in [true, false] {
        store
            .record_sample(&Sample {
                ts: now,
                monitor: "api".into(),
                ok,
                ms: 120,
                exit: Some(if ok { 0 } else { 1 }),
                pass_rate: None,
            })
            .unwrap();
    }
    // The same failure opened twice (as agents before 0.8.1 did after a restart).
    for incident in [now - 60, now] {
        store
            .record_incident(&IncidentEvent {
                ts: incident,
                incident,
                monitor: "api".into(),
                kind: IncidentKind::Opened,
                text: "api failed".into(),
                checks: vec![],
            })
            .unwrap();
    }
    // A factory agent's drift watch opened one too; a monitor removed since left one behind.
    for (incident, monitor) in [(now - 20, "factory:notes"), (now - 10, "gone")] {
        store
            .record_incident(&IncidentEvent {
                ts: incident,
                incident,
                monitor: monitor.into(),
                kind: IncidentKind::Opened,
                text: format!("{monitor} failed"),
                checks: vec![],
            })
            .unwrap();
    }
    let kb = profile.knowledge();
    kb.write("architecture", "Two services.", "test").unwrap();
    kb.write(
        proofkin::retro::TOPIC,
        &proofkin::knowledge::with_mark(
            concat!(
                "- Keep checks small. (run `r1`, 2026-11-28 00:00:00 UTC) <!-- lesson:id -->\n",
                "- Check earlier. (run `r2`, 2026-11-28 01:00:00 UTC) <!-- lesson:id -->\n",
            ),
            &["Restricted".into()],
        ),
        "",
    )
    .unwrap();
    // Like the rest of the card, evidence runs count for the last 24 hours only.
    let plan = proofkin::plan::Plan::parse("a @x Do it").unwrap();
    for (id, started) in [("old-run", now - 3 * 86_400), ("new-run", now - 60)] {
        let mut run = proofkin::runs::RunRecord::new(
            "solo",
            "id",
            "a @x Do it",
            &plan,
            &Default::default(),
            started,
        );
        run.id = id.into();
        run.save(&profile.runs_dir()).unwrap();
    }

    let mut config = AgentConfig::new("solo", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.shares = shares;
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile,
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
        providers: Vec::new(),
        accounts: Vec::new(),
        workers: None,
    };
    let server = ui::start(
        agent.clone(),
        events,
        info,
        None,
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();
    let host = format!("127.0.0.1:{port}");
    let get = |path: &str| {
        let (host, token, path) = (host.clone(), token.to_owned(), path.to_owned());
        async move { request(port, "GET", &path, &host, Some(&token), None).await }
    };

    assert_eq!(
        request(port, "GET", "/api/ops", &host, None, None)
            .await
            .status,
        401
    );
    let ops = fresh_state(port, token, "/api/ops").await;
    assert_eq!(ops["monitors"][0]["name"], "api");
    assert_eq!(ops["monitors"][0]["availability"], 50.0);
    assert_eq!(ops["monitors"][0]["meets_slo"], false);
    assert!(ops["monitors"][0]["problem"].is_null());
    assert_eq!(
        ops["open_incidents"], 2,
        "one ongoing problem per monitor, however often it was opened, and the drift watch's"
    );
    assert_eq!(
        ops["monitors"][1]["problem"],
        "folder 'app' has no check 'ping' any more"
    );
    assert_eq!(ops["incidents"][0]["kind"], "opened");
    assert_eq!(
        ops["runs"]["total"], 1,
        "only the last 24 hours' runs: {}",
        ops["runs"]
    );
    assert_eq!(
        (
            &ops["runs"]["passed"],
            &ops["runs"]["failed"],
            &ops["runs"]["unclaimed"]
        ),
        (
            &serde_json::json!(0),
            &serde_json::json!(0),
            &serde_json::json!(1)
        ),
        "a run without claims neither passed nor failed: {}",
        ops["runs"]
    );
    assert_eq!(ops["knowledge"][0]["name"], "architecture");
    let topic = get("/api/kb/architecture").await.json();
    assert!(topic["text"].as_str().unwrap().contains("Two services."));
    assert_eq!(get("/api/kb/missing").await.status, 404);
    assert!(
        ops["knowledge"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["name"] == proofkin::retro::TOPIC)
    );
    let topic = get("/api/kb/plan-lessons").await.json();
    assert_eq!(topic["lessons"][0]["text"], "Keep checks small.");
    let id = topic["lessons"][0]["id"].as_str().unwrap();
    let path = format!("/api/kb/plan-lessons/{id}");
    assert_eq!(
        request(port, "DELETE", &path, &host, None, None)
            .await
            .status,
        401
    );
    assert_eq!(
        request(port, "DELETE", &path, &host, Some(token), None)
            .await
            .status,
        200
    );
    assert_eq!(
        request(port, "DELETE", &path, &host, Some(token), None)
            .await
            .status,
        404
    );
    let topic = get("/api/kb/plan-lessons").await.json();
    assert_eq!(topic["lessons"].as_array().unwrap().len(), 1);
    assert_eq!(topic["lessons"][0]["text"], "Check earlier.");
    assert_eq!(
        proofkin::knowledge::parse_mark(topic["text"].as_str().unwrap()),
        Some(vec!["Restricted".into()])
    );

    let books = get("/api/playbooks").await.json();
    let names: Vec<&str> = books["playbooks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "bootstrap",
            "discover",
            "sdlc",
            "learn",
            "spec",
            "design",
            "implement-spec",
            "implement-speckit",
            "rehearse",
            "brief",
            "agent-factory",
            "release",
            "develop-sdlc",
            "e2e",
            "perf",
            "review-docs",
            "improve-docs",
            "readiness",
        ]
    );
    let discover = &books["playbooks"][1]["outline"];
    assert!(
        discover["steps"][0]
            .as_str()
            .unwrap()
            .contains("the peer you pick")
    );
    assert_eq!(discover["claims"].as_array().unwrap().len(), 4);
    // Each gives its plan, with its {{var}} parts, for its graph in the picker.
    assert_eq!(
        books["playbooks"][2]["text"],
        include_str!("../playbooks/sdlc.plan")
    );
    let post = |path: &str, body: &str| {
        let (host, token, path, body) = (
            host.clone(),
            token.to_owned(),
            path.to_owned(),
            body.to_owned(),
        );
        async move { request(port, "POST", &path, &host, Some(&token), Some(&body)).await }
    };
    let filled = post(
        "/api/playbooks/discover",
        r#"{"vars":{"peer":"alice","folder":"repo"}}"#,
    )
    .await;
    assert_eq!(filled.status, 200, "{}", filled.body);
    assert!(
        filled.json()["text"]
            .as_str()
            .unwrap()
            .contains("@alice:repo")
    );
    let missing = post("/api/playbooks/sdlc", r#"{"vars":{"peer":"alice"}}"#).await;
    assert_eq!(missing.status, 400);
    assert!(missing.body.contains("needs: change"), "{}", missing.body);

    // Plans can only use knowledge that exists.
    let unknown = post("/api/plans", r#"{"text":"a @alice context=nope do it"}"#).await;
    assert_eq!(unknown.status, 400);
    assert!(unknown.body.contains("no topic 'nope'"), "{}", unknown.body);

    // The plan builder offers the built-in checks, each with what it proves.
    let builtin = get("/api/state").await.json()["builtin_checks"].clone();
    assert!(
        builtin
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "spec:api"
                && c["about"].as_str().unwrap().contains("spec/openapi.json")),
        "{builtin}"
    );

    // The plan check lists every problem without running anything.
    let checked = post(
        "/api/plans/check",
        r#"{"text":"claim: C-1 x\na @alice skill=nope do it"}"#,
    )
    .await
    .json();
    assert_eq!(checked["ok"], false);
    let messages: Vec<String> = checked["problems"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["message"].as_str().unwrap().to_owned())
        .collect();
    assert!(
        messages
            .iter()
            .any(|m| m.contains("alice is not connected")),
        "{messages:?}"
    );
    assert!(
        messages.iter().any(|m| m.contains("no skill 'nope'")),
        "{messages:?}"
    );
    assert!(
        messages
            .iter()
            .any(|m| m.starts_with("Nothing proves C-1, so it will end unverified.")),
        "{messages:?}"
    );
    // With what fixes it, for the page to offer as buttons.
    let unproven = checked["problems"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| {
            p["message"]
                .as_str()
                .unwrap()
                .starts_with("Nothing proves C-1")
        })
        .unwrap();
    assert_eq!(
        unproven["fixes"],
        serde_json::json!([
            { "label": "Prove C-1 with your sign-off", "edits": [{ "do": "add_line", "after": "a",
                "line": "review after a approve @me claims=C-1 Approve if C-1 holds: x" }] },
            { "label": "Remove claim C-1", "edits": [{ "do": "remove_claim", "claim": "C-1" }] },
        ])
    );
    let ok = post(
        "/api/plans/check",
        r#"{"text":"ok approve @me Approve it"}"#,
    )
    .await
    .json();
    assert_eq!(ok["ok"], true, "{ok}");
    let broken = post("/api/plans/check", r#"{"text":"nonsense"}"#)
        .await
        .json();
    assert_eq!(broken["ok"], false);

    // Skills: built-in ones, viewable.
    let skills = get("/api/skills").await.json();
    assert!(
        skills["skills"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["name"] == "security-review")
    );
    let skill = get("/api/skills/security-review").await.json();
    assert!(
        skill["text"]
            .as_str()
            .unwrap()
            .contains("# Security review")
    );
    assert_eq!(get("/api/skills/nope").await.status, 404);

    // Monitors are managed in the Health card: each says what it checks, the card
    // offers the folders' checks a new one can run, and monitors are added and
    // removed there (a removed one's open incidents close; the agent follows both).
    assert_eq!(ops["monitors"][0]["share"], "app");
    assert_eq!(ops["monitors"][0]["check"], "health");
    assert_eq!(ops["monitors"][0]["every_secs"], 60);
    assert_eq!(
        ops["checks"],
        serde_json::json!([{ "folder": "app", "checks": { "health": "exit 0" } }])
    );
    let unknown = post(
        "/api/monitors",
        r#"{"name":"db","share":"app","check":"nope","every_secs":60}"#,
    )
    .await;
    assert_eq!(unknown.status, 400);
    assert!(unknown.body.contains("no check 'nope'"), "{}", unknown.body);
    let taken = post(
        "/api/monitors",
        r#"{"name":"api","share":"app","check":"health","every_secs":60}"#,
    )
    .await;
    assert_eq!(taken.status, 400);
    assert!(
        taken.body.contains("already a monitor 'api'"),
        "{}",
        taken.body
    );
    let added = post(
        "/api/monitors",
        r#"{"name":"db","share":"app","check":"health","every_secs":300}"#,
    )
    .await;
    assert_eq!(added.status, 200, "{}", added.body);
    let ops = fresh_state(port, token, "/api/ops").await;
    let db = ops["monitors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["name"] == "db")
        .unwrap()
        .clone();
    assert_eq!(
        (
            db["every_secs"].as_u64(),
            db["fail_after"].as_u64(),
            db["slo"].as_f64()
        ),
        (Some(300), Some(3), Some(99.0)),
        "{db}"
    );
    assert_eq!(
        request(port, "DELETE", "/api/monitors/api", &host, None, None)
            .await
            .status,
        401
    );
    let removed = request(
        port,
        "DELETE",
        "/api/monitors/api",
        &host,
        Some(token),
        None,
    )
    .await;
    assert_eq!(removed.status, 200, "{}", removed.body);
    let again = request(
        port,
        "DELETE",
        "/api/monitors/api",
        &host,
        Some(token),
        None,
    )
    .await;
    assert_eq!(again.status, 404);
    let ops = fresh_state(port, token, "/api/ops").await;
    let names: Vec<&str> = ops["monitors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["db", "web"]);
    assert_eq!(ops["open_incidents"], 1, "the drift watch's is still open");
    let open = proofkin::ops::open_incidents(&store.incidents(0));
    assert!(
        !open.values().any(|m| m == "api"),
        "the removed monitor's incidents are closed: {open:?}"
    );

    // GitHub: not signed in yet, so repositories can't be linked.
    let github = get("/api/github").await.json();
    assert!(github["account"].is_null() && github["repos"].as_array().unwrap().is_empty());
    assert!(github["flow"].is_null(), "no GitHub CLI sign-in waits");
    let link = post("/api/repos", r#"{"repo":"acme/app"}"#).await;
    assert_eq!(link.status, 400);
    assert!(
        link.body.contains("not signed in to GitHub"),
        "{}",
        link.body
    );
    // Only a linked repository's task branches are reviewed.
    let changes = get("/api/repos/app/changes?branch=p2p%2Fboss%2F1-1").await;
    assert_eq!(changes.status, 400);
    assert!(
        changes.body.contains("no linked repository 'app'"),
        "{}",
        changes.body
    );
    // Granting a scope needs a sign-in too, and a new sign-in's host and scopes are
    // checked before the GitHub CLI starts.
    let grant = post("/api/github/grant", r#"{"scopes":["project"]}"#).await;
    assert_eq!(grant.status, 400);
    assert!(
        grant.body.contains("sign in to GitHub first"),
        "{}",
        grant.body
    );
    for body in [
        r#"{"host":"github.com --web"}"#,
        r#"{"scopes":["project --admin"]}"#,
    ] {
        let new = post("/api/github/login/new", body).await;
        assert_eq!(new.status, 400, "{body}: {}", new.body);
    }
    assert!(get("/api/github/flow").await.json()["flow"].is_null());
    // No tracker linked: the plan's "Existing issue" choice can't look an issue up.
    let lookup = get("/api/tracker/issues/12").await;
    assert_eq!(lookup.status, 400);
    assert!(
        lookup.body.contains("no tracker is linked"),
        "{}",
        lookup.body
    );
    assert_eq!(get("/api/tracker/issues/twelve").await.status, 400);
    agent.shutdown().await;
}

#[tokio::test]
async fn ui_offers_the_azure_data_explorer_preset_with_its_rules() {
    let home = tempfile::tempdir().unwrap();
    let app = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "owner").unwrap();
    let mut shares = profile.shares().unwrap();
    shares.add("app", app.path(), Access::Full).unwrap();
    shares.save(&profile.shares_path()).unwrap();
    let (_agent, port, token) = ui_of(home.path(), "owner").await;
    let host = format!("127.0.0.1:{port}");
    let call = |method: &'static str, body: Value| {
        let (host, token) = (host.clone(), token.clone());
        async move {
            let body = (!body.is_null()).then(|| body.to_string());
            request(
                port,
                method,
                "/api/mcp",
                &host,
                Some(&token),
                body.as_deref(),
            )
            .await
        }
    };

    let catalog = call("GET", Value::Null).await.json();
    assert_eq!(
        catalog["azure_data_explorer"],
        json!({"version": "4.0.0-beta.11", "access": "read-only", "tools": [
            "kusto_cluster_list", "kusto_cluster_get", "kusto_database_list",
            "kusto_table_list", "kusto_table_schema", "kusto_sample", "kusto_query",
        ]})
    );
    assert_eq!(
        catalog["devbox"],
        json!({"version": "0.0.3-alpha.4", "access": "read-only", "tools": [
            "devbox_resource", "project_resource", "pool_resource", "schedule_resource",
            "get_operation_status", "devbox_entra_id_check", "devbox_think", "search_doc",
            "devbox_action",
        ]})
    );
    let page = include_str!("../ui/tools.js");
    assert!(page.contains(r#"["adx", "Azure Data Explorer"]"#));
    assert!(page.contains("azure_data_explorer: true"));

    let offered = call(
        "POST",
        json!({"share": "app", "name": "adx", "azure_data_explorer": true,
               "cluster_uri": "https://help.kusto.windows.net", "version": "",
               "tools": ["kusto_query", "kusto_sample"]}),
    )
    .await;
    assert_eq!(offered.status, 200, "{}", offered.body);
    let server = &offered.json()["server"];
    assert_eq!(
        server["describe"],
        "npx -y @azure/mcp@4.0.0-beta.11 server start --namespace kusto --mode all --read-only"
    );
    assert_eq!(
        server["preset"],
        "Azure Data Explorer (--azure-data-explorer), @azure/mcp 4.0.0-beta.11, only the cluster https://help.kusto.windows.net"
    );
    let cluster = "cluster-uri=https://help.kusto.windows.net,https://help.kusto.windows.net/";
    assert_eq!(
        server["rules"],
        json!([
            "--deny-arg-prefix kusto_query:query=.",
            format!("--allow-arg kusto_sample:{cluster}"),
            "--deny-arg kusto_sample:cluster",
            "--deny-arg kusto_sample:subscription",
            format!("--allow-arg kusto_query:{cluster}"),
            "--deny-arg kusto_query:cluster",
            "--deny-arg kusto_query:subscription",
        ])
    );
    let saved = profile.shares().unwrap().get("app").unwrap().mcp["adx"].clone();
    assert!(saved.preset.is_some());
    assert_eq!(saved.tools, ["kusto_query", "kusto_sample"]);
    let listed = call("GET", Value::Null).await.json();
    assert_eq!(listed["shares"][0]["mcp"][0]["rules"], server["rules"]);

    for (body, error) in [
        (
            json!({"share": "app", "name": "adx2", "azure_data_explorer": true,
                   "cluster_uri": "http://help.kusto.windows.net"}),
            "https:// address",
        ),
        (
            json!({"share": "app", "name": "adx2", "azure_data_explorer": true,
                   "command_line": "npx other-server"}),
            "its own command",
        ),
        (
            json!({"share": "app", "name": "adx2", "command_line": "npx other-server",
                   "cluster_uri": "https://help.kusto.windows.net"}),
            "only for the built-in Azure Data Explorer server",
        ),
    ] {
        let refused = call("POST", body).await;
        assert_eq!(refused.status, 400, "{}", refused.body);
        assert!(refused.body.contains(error), "{}", refused.body);
    }
    assert!(
        !profile
            .shares()
            .unwrap()
            .get("app")
            .unwrap()
            .mcp
            .contains_key("adx2")
    );
}

/// #5056: The worker's row shows its drive warning verbatim; missing tools stay in Details.
#[tokio::test]
async fn a_workers_unmounted_work_drive_shows_on_its_row_and_missing_tools_stay_in_details() {
    let home = tempfile::tempdir().unwrap();
    let (page, server) = signoff_page(Profile::open_in(home.path(), "boss").unwrap(), None).await;
    let missing = |name: &str, why: &str| proofkin::protocol::ToolReport {
        name: name.into(),
        why: Some(why.into()),
        ..Default::default()
    };
    let warning = "The work drive W: isn't mounted: restart Windows, or run `proofkin setup \
                   work-drive --profile w4`";
    let no_drive = missing(proofkin::agent::WORK_DRIVE, warning);
    let tools = vec![no_drive, missing("Rust", "not found")];
    let mut config = AgentConfig::new("w4", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.trust.allow(signoff_peer("boss", page.agent.id()));
    config.tool_check = Some(Arc::new(FoundTools(tools)));
    let (worker, _events) = Agent::bind(config).await.unwrap();
    page.agent.allow(signoff_peer("w4", worker.id()));
    page.agent.connect(worker.addr()).await.unwrap();
    let ready = || page.agent.peers().len() == 1 && page.agent.peer_tools().len() == 1;
    wait_until("the boss was told the worker's tools", ready).await;

    let state = fresh_state(page.port, &page.token, "/api/state").await;
    let shown = home.path().join("page-state.json");
    std::fs::write(&shown, state.to_string()).unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("peer-toolchain.test.cjs"))
        .arg(root.join("ui").join("app.js"))
        .arg(&shown)
        .output()
        .expect("node must be installed to run the peer toolchain tests");
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let drawn: Value = serde_json::from_str(stdout.lines().last().unwrap()).unwrap();
    assert_eq!(drawn, json!({"w4": [warning, "MISS Rust · not found"]}));
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

/// Issue #5269: the verdict on a progress event's draw, from given times and counts
/// (tests/task-draw-budget.test.cjs): the same page passes on a runner half as fast, and one that
/// draws twice the cards, or twice as slowly, fails at both speeds.
#[test]
fn a_progress_draws_limit_follows_the_runners_speed_not_the_pages() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .args(["--test", "--test-reporter=tap"])
        .arg(root.join("tests/task-draw-budget.test.cjs"))
        .output()
        .expect("node must be installed to run the draw budget's tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(
        stdout.lines().any(|line| line.trim() == "# pass 6"),
        "all six cases must run and pass: {stdout}"
    );
}
