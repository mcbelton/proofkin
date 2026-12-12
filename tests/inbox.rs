//! The Inbox (#2192) for its owner: `proofkin inbox` (src/main/inbox.rs) and the web UI's API
//! (src/ui/inbox.rs), on requests kept in a profile as the Inbox's sources and triage keep
//! them. Nothing here acts on a request.

use std::path::Path;

use proofkin::inbox::{
    Arrived, Item, RepoChange, Requests, Sender, Source, State, Triage, Verdict, repos,
};
use proofkin::repo_account::{Connected, RepoAccount, RepoAccounts, RepoRef};
use proofkin::ui::{self, UiInfo};
use proofkin::{Access, Agent, AgentConfig, Network, Profile, Provider, SecretKey};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const WIDGETS: &str = "github.com/contoso-labs/widgets";
const WIDGETS_PR: &str = "https://github.com/contoso-labs/widgets/pull/12";
/// A link a mail can carry that is never shown as a link.
const SCRIPT_LINK: &str = "javascript:alert(1)";
/// A subject that would clear a terminal.
const CLEARING: &str = "Budget \u{1b}[2J question";

fn widgets() -> RepoRef {
    RepoRef {
        host: "github.com".into(),
        slug: "contoso-labs/widgets".into(),
    }
}

/// The requests seeded in an Inbox: one waiting for the owner, one not triaged yet, and one
/// for her information.
struct Seeded {
    waiting: String,
    new: String,
    fyi: String,
}

/// Connects github.com/contoso-labs/widgets to `profile` and turns it on for the Inbox, and
/// keeps three requests in its Inbox: Ada's review request in Teams, triaged act; Ben's mail
/// with a script link and a subject that would clear a terminal, not triaged; and a GitHub
/// notification triaged fyi.
fn seed(profile: &Profile) -> Seeded {
    let accounts = RepoAccounts {
        accounts: vec![Connected {
            repo: widgets(),
            account: RepoAccount::GhAuth {
                user: "alice".into(),
            },
        }],
    };
    std::fs::create_dir_all(&profile.dir).unwrap();
    std::fs::write(
        RepoAccounts::path(&profile.dir),
        serde_json::to_string(&accounts).unwrap(),
    )
    .unwrap();
    let on = RepoChange {
        on: Some(true),
        ..RepoChange::default()
    };
    repos::set(profile, &widgets(), on).unwrap();
    let now = proofkin::runs::unix_now();
    let item = |source, id: &str, name: &str, link: &str, subject: &str, ago: u64| {
        let arrived = Arrived {
            id: id.into(),
            at: now - ago,
            sender: Sender {
                id: format!("{}@contoso.com", name.to_lowercase()),
                name: name.into(),
            },
            place: "19:widgets@thread.v2".into(),
            link: Some(link.into()),
            subject: subject.into(),
            text: format!("{name} writes\nabout {subject}"),
            ..Arrived::default()
        };
        Item::keep(source, arrived, now - ago)
    };
    let triage = |verdict, summary: &str| Triage {
        verdict,
        kind: None,
        repo: Some(WIDGETS.into()),
        missing: vec!["which branch".into()],
        confidence: 70,
        summary: summary.into(),
        why: "Ada asks Alice by name".into(),
        at: now,
        model: Some("copilot/test-model".into()),
        revision: 0,
    };
    Requests::update(profile, |requests| {
        let review = item(Source::Teams, "t1", "Ada", WIDGETS_PR, "Review?", 600);
        let waiting = requests.add(review).id().to_owned();
        requests.record_triage(&waiting, triage(Verdict::Act, "Ada asks for a review"))?;
        let mail = item(Source::Mail, "m1", "Ben", SCRIPT_LINK, CLEARING, 300);
        let new = requests.add(mail).id().to_owned();
        let note = item(
            Source::Github,
            "g1",
            "Cy",
            "https://github.com/contoso-labs/widgets/issues/3",
            "Release notes",
            900,
        );
        let fyi = requests.add(note).id().to_owned();
        requests.record_triage(&fyi, triage(Verdict::Fyi, "The release moved"))?;
        Ok(Seeded { waiting, new, fyi })
    })
    .unwrap()
}

/// Runs `proofkin inbox ARGS --profile PROFILE` with `home` as Proofkin's home: its exit
/// status, its output and its errors.
fn inbox(home: &Path, profile: &str, args: &[&str]) -> (bool, String, String) {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
        .arg("inbox")
        .args(args)
        .args(["--profile", profile])
        .env("PROOFKIN_HOME", home)
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

/// [`inbox`], which must succeed: its output.
fn ok(home: &Path, profile: &str, args: &[&str]) -> String {
    let (success, out, err) = inbox(home, profile, args);
    assert!(success, "inbox {args:?}: {err}");
    out
}

/// `proofkin inbox list` lists the owner's requests, those waiting for her first, each with
/// its state, what triage said, where it was last asked and what it is about, never a control
/// character; `show` adds each place with its https link (never a script link), the triage's
/// why and the owner's grade, and the messages. `ignore` hides a request from the list but not
/// from `--all`, and `retriage` has it triaged again. `digest` shows the digest as it would go
/// now, and turns it off. `repo set` changes a connected repository's Inbox settings, which
/// `repo list` shows, and refuses one not connected. A digital worker has no Inbox: each
/// command refuses it.
#[test]
fn the_inbox_commands_list_show_ignore_retriage_the_digest_and_repository_settings() {
    let home = tempfile::tempdir().unwrap();
    let profiles = home.path().join("profiles");
    let profile = Profile::open_in(&profiles, "alice").unwrap();
    let seeded = seed(&profile);
    let home = home.path();

    let listed = ok(home, "alice", &["list"]);
    let lines: Vec<&str> = listed.lines().collect();
    assert_eq!(lines.len(), 3, "{listed}");
    assert!(lines[0].starts_with(&seeded.waiting), "{listed}");
    assert!(lines[0].contains("waiting"), "{listed}");
    assert!(lines[0].contains(&format!("act in {WIDGETS}")), "{listed}");
    assert!(lines[0].contains("Teams: 19:widgets@thread.v2"), "{listed}");
    assert!(lines[0].ends_with("Ada asks for a review"), "{listed}");
    assert!(lines[1].starts_with(&seeded.new), "{listed}");
    assert!(lines[1].contains("not triaged"), "{listed}");
    assert!(lines[1].ends_with("Budget [2J question"), "{listed}");
    assert!(lines[2].starts_with(&seeded.fyi), "{listed}");
    assert!(!listed.contains('\u{1b}'), "{listed}");

    let shown = ok(home, "alice", &["show", &seeded.waiting]);
    assert!(
        shown.starts_with(&format!(
            "request {}: waiting for you (revision 0)\n",
            seeded.waiting
        )),
        "{shown}"
    );
    assert!(shown.contains(WIDGETS_PR), "{shown}");
    assert!(
        shown.contains(&format!(
            "triage: act in {WIDGETS}, 70% sure (by copilot/test-model"
        )),
        "{shown}"
    );
    assert!(shown.contains("  why: Ada asks Alice by name\n"), "{shown}");
    assert!(shown.contains("  missing: which branch\n"), "{shown}");
    assert!(shown.contains("  your grade: not yet\n"), "{shown}");
    assert!(
        shown.contains("    | Ada writes\n    | about Review?\n"),
        "{shown}"
    );
    let mail = ok(home, "alice", &["show", &seeded.new]);
    assert!(
        !mail.contains('\u{1b}') && !mail.contains("javascript"),
        "{mail}"
    );
    let json: Value =
        serde_json::from_str(&ok(home, "alice", &["show", &seeded.new, "--json"])).unwrap();
    assert_eq!(json["places"][0]["link"], Value::Null);
    assert_eq!(json["items"][0]["subject"], CLEARING);
    let (found, _, err) = inbox(home, "alice", &["show", "nope0000"]);
    assert!(!found && err.contains("there is no request"), "{err}");

    let digest = ok(home, "alice", &["digest"]);
    assert!(
        digest.contains("profile 'alice': daily: each morning from 8:00"),
        "{digest}"
    );
    assert!(digest.contains("no sign-off notices are set"), "{digest}");
    assert!(digest.contains("1 request waits for you"), "{digest}");
    assert!(
        digest.contains(&format!("- {}: Ada asks for a review", seeded.waiting)),
        "{digest}"
    );
    let off = ok(home, "alice", &["digest", "--daily", "off"]);
    assert!(off.contains("off: no daily digest is made"), "{off}");

    let ignored = ok(home, "alice", &["ignore", &seeded.waiting]);
    assert!(ignored.contains("is ignored"), "{ignored}");
    assert!(!ok(home, "alice", &["list"]).contains(&seeded.waiting));
    let all = ok(home, "alice", &["list", "--all"]);
    assert!(
        all.lines().last().unwrap().starts_with(&seeded.waiting),
        "{all}"
    );
    let only: Value = serde_json::from_str(&ok(
        home,
        "alice",
        &["list", "--state", "ignored", "--json"],
    ))
    .unwrap();
    assert_eq!(only["requests"].as_array().unwrap().len(), 1, "{only}");
    assert_eq!(only["requests"][0]["state"], "ignored");
    ok(home, "alice", &["retriage", &seeded.waiting]);
    let requests = Requests::load(&profile).unwrap();
    let request = requests.get(&seeded.waiting).unwrap();
    assert_eq!((request.state, &request.triage), (State::New, &None));

    let set = ok(
        home,
        "alice",
        &[
            "repo",
            "set",
            WIDGETS,
            "--description",
            "The widget service",
            "--keyword",
            "widget",
            "--channel",
            "Widgets/General",
            "--work",
        ],
    );
    let line = format!(
        "{WIDGETS}: on; a work repository; \"The widget service\"; work items: issues of \
         contoso-labs/widgets (its own); Teams channels: Widgets/General; keywords: widget"
    );
    assert_eq!(set.trim(), format!("profile 'alice': {line}"));
    assert_eq!(ok(home, "alice", &["repo", "list"]).trim(), line);
    let (refused, _, err) = inbox(
        home,
        "alice",
        &["repo", "set", "github.com/contoso-labs/gadgets", "--on"],
    );
    assert!(
        !refused && err.contains("isn't a connected repository"),
        "{err}"
    );

    let mut helper = Profile::open_in(&profiles, "helper").unwrap();
    helper.config.owner = Some("alice".into());
    helper.save().unwrap();
    for args in [
        &["list"][..],
        &["show", &seeded.waiting],
        &["ignore", &seeded.waiting],
        &["digest"],
        &["repo", "set", WIDGETS, "--off"],
    ] {
        let (allowed, _, err) = inbox(home, "helper", args);
        assert!(!allowed, "{args:?}");
        assert!(err.contains("is a digital worker of 'alice'"), "{err}");
    }
}

struct Response {
    status: u16,
    body: Value,
}

/// The web UI of `profile`'s agent: its port and its access token.
async fn web_ui(home: &Path, profile: &Profile) -> (Agent, u16, String) {
    let mut config = AgentConfig::new(&profile.name, SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile: profile.clone(),
        network: Network::Local,
        serving: true,
        access: Access::ReadOnly,
        workspace: home.to_path_buf(),
        providers: vec![Provider::Copilot],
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
    (agent, port.parse().unwrap(), token.to_owned())
}

/// `method path` with `body` on the web UI at `port`, as `token` if any.
async fn call(port: u16, token: Option<&str>, method: &str, path: &str, body: Value) -> Response {
    let body = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    let mut head =
        format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n");
    if let Some(token) = token {
        head += &format!("Authorization: Bearer {token}\r\n");
    }
    if !body.is_empty() {
        head += &format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        );
    }
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream
        .write_all(format!("{head}\r\n{body}").as_bytes())
        .await
        .unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).await.unwrap();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap();
    Response {
        status: head.split(' ').nth(1).unwrap().parse().unwrap(),
        body: serde_json::from_str(body).unwrap_or(Value::Null),
    }
}

/// The Inbox's API answers only the owner's own session: without a token, or with the token
/// of agents connected over MCP or A2A, each route is refused and tells nothing of a request;
/// on a digital worker's agent each is forbidden. The owner gets her requests, those waiting
/// first, each with where it was asked and its https link (a script link is none), its triage
/// and why, and how many are in each state; one request in full; she grades a triage, which
/// counts in how often triage was right per kind, and can't grade one not triaged yet; she
/// ignores a request and has it triaged again; she changes a connected repository's Inbox
/// settings, refused for one not connected; and she turns the daily digest off.
#[tokio::test]
async fn the_inbox_api_answers_only_the_owners_session_and_changes_only_the_inbox() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "alice").unwrap();
    let seeded = seed(&profile);
    let (agent, port, token) = web_ui(home.path(), &profile).await;
    let owner = Some(token.as_str());

    let connected = call(port, owner, "POST", "/api/connect", Value::Null).await;
    assert_eq!(connected.status, 200, "{}", connected.body);
    let integration = connected.body["token"].as_str().unwrap().to_owned();
    let one = format!("/api/inbox/requests/{}", seeded.waiting);
    let routes = [
        ("GET", "/api/inbox".to_owned(), Value::Null),
        ("GET", one.clone(), Value::Null),
        ("POST", format!("{one}/ignore"), Value::Null),
        ("POST", format!("{one}/retriage"), Value::Null),
        (
            "POST",
            format!("{one}/grade"),
            json!({ "kind_right": true, "repo_right": true }),
        ),
        ("GET", "/api/inbox/repos".to_owned(), Value::Null),
        (
            "PUT",
            "/api/inbox/repos".to_owned(),
            json!({ "repo": WIDGETS, "on": false }),
        ),
        ("GET", "/api/inbox/digest".to_owned(), Value::Null),
        (
            "PUT",
            "/api/inbox/digest".to_owned(),
            json!({ "daily": false }),
        ),
    ];
    for token in [None, Some(integration.as_str())] {
        for (method, path, body) in &routes {
            let denied = call(port, token, method, path, body.clone()).await;
            assert_eq!(denied.status, 401, "{method} {path}: {}", denied.body);
            assert!(!denied.body.to_string().contains("review"), "{path}");
        }
    }
    let unchanged = Requests::load(&profile).unwrap();
    assert_eq!(
        unchanged.get(&seeded.waiting).unwrap().state,
        State::Waiting
    );
    assert!(unchanged.get(&seeded.waiting).unwrap().grades.is_empty());

    let listed = call(port, owner, "GET", "/api/inbox", Value::Null).await;
    assert_eq!(listed.status, 200, "{}", listed.body);
    let ids: Vec<&str> = listed.body["requests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [&seeded.waiting, &seeded.new, &seeded.fyi]);
    assert_eq!(listed.body["on"], true);
    assert_eq!(
        listed.body["counts"],
        json!({ "waiting": 1, "new": 1, "triaged": 1, "ignored": 0 })
    );
    let waiting = &listed.body["requests"][0];
    assert_eq!(waiting["state"], "waiting");
    assert_eq!(waiting["link"], WIDGETS_PR);
    assert_eq!(waiting["places"][0]["source"], "teams");
    assert_eq!(waiting["places"][0]["where"], "19:widgets@thread.v2");
    assert_eq!(waiting["triage"]["verdict"], "act");
    assert_eq!(waiting["triage"]["repo"], WIDGETS);
    assert_eq!(waiting["triage"]["why"], "Ada asks Alice by name");
    assert_eq!(waiting["triage"]["by"], "model");
    assert_eq!(waiting["triage"]["current"], true);
    assert!(waiting.get("items").is_none(), "{waiting}");
    assert_eq!(listed.body["requests"][1]["link"], Value::Null);
    assert_eq!(listed.body["requests"][1]["triage"], Value::Null);

    let full = call(
        port,
        owner,
        "GET",
        &format!("/api/inbox/requests/{}", seeded.new),
        Value::Null,
    )
    .await;
    assert_eq!(full.status, 200, "{}", full.body);
    assert_eq!(full.body["items"][0]["subject"], CLEARING);
    assert_eq!(full.body["items"][0]["link"], Value::Null);
    let missing = call(
        port,
        owner,
        "GET",
        "/api/inbox/requests/nope0000",
        Value::Null,
    )
    .await;
    assert_eq!(missing.status, 404, "{}", missing.body);

    let grade = json!({ "kind_right": false, "repo_right": true });
    let graded = call(port, owner, "POST", &format!("{one}/grade"), grade).await;
    assert_eq!(graded.status, 200, "{}", graded.body);
    assert_eq!(graded.body["request"]["graded"]["kind_right"], false);
    assert_eq!(graded.body["request"]["graded"]["repo_right"], true);
    assert_eq!(
        graded.body["tallies"],
        json!({ "act": { "graded": 1, "kind_right": 0, "repo_right": 1, "right": 0 } })
    );
    let bad = json!({ "kind_right": "yes", "repo_right": true });
    let refused = call(port, owner, "POST", &format!("{one}/grade"), bad).await;
    assert_eq!(
        (refused.status, &refused.body["field"]),
        (400, &json!("kind_right"))
    );
    let untriaged = format!("/api/inbox/requests/{}/grade", seeded.new);
    let both = json!({ "kind_right": true, "repo_right": true });
    let refused = call(port, owner, "POST", &untriaged, both).await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(
        refused.body["error"]
            .as_str()
            .unwrap()
            .contains("no triage")
    );

    let ignored = call(port, owner, "POST", &format!("{one}/ignore"), Value::Null).await;
    assert_eq!(ignored.status, 200, "{}", ignored.body);
    assert_eq!(ignored.body["request"]["state"], "ignored");
    let again = call(port, owner, "POST", &format!("{one}/retriage"), Value::Null).await;
    assert_eq!(again.body["request"]["state"], "new");
    assert_eq!(again.body["request"]["triage"], Value::Null);

    let change = json!({ "repo": WIDGETS, "keywords": ["widget"], "work": true });
    let set = call(port, owner, "PUT", "/api/inbox/repos", change).await;
    assert_eq!(set.status, 200, "{}", set.body);
    assert_eq!(set.body["repos"][0]["name"], WIDGETS);
    assert_eq!(set.body["repos"][0]["keywords"], json!(["widget"]));
    assert_eq!(set.body["repos"][0]["work"], true);
    assert_eq!(
        set.body["repos"][0]["uses"],
        json!({ "kind": "github", "repo": "contoso-labs/widgets" })
    );
    for (body, field) in [
        (
            json!({ "repo": "github.com/contoso-labs/gadgets", "on": true }),
            "repo",
        ),
        (
            json!({ "repo": WIDGETS, "description": "two\nlines" }),
            "repo",
        ),
        (json!({ "repo": WIDGETS, "colour": "blue" }), "repo.colour"),
    ] {
        let refused = call(port, owner, "PUT", "/api/inbox/repos", body).await;
        assert_eq!(refused.status, 400, "{}", refused.body);
        assert_eq!(refused.body["field"], field, "{}", refused.body);
    }

    let digest = call(port, owner, "GET", "/api/inbox/digest", Value::Null).await;
    assert_eq!(digest.status, 200, "{}", digest.body);
    assert_eq!(digest.body["daily"], true);
    let off = call(
        port,
        owner,
        "PUT",
        "/api/inbox/digest",
        json!({ "daily": false }),
    )
    .await;
    assert_eq!(off.body["daily"], false, "{}", off.body);
    agent.shutdown().await;

    let mut helper = Profile::open_in(home.path(), "helper").unwrap();
    helper.config.owner = Some("alice".into());
    helper.save().unwrap();
    let (worker, port, token) = web_ui(home.path(), &helper).await;
    for (method, path, body) in &routes {
        let refused = call(port, Some(&token), method, path, body.clone()).await;
        assert_eq!(refused.status, 403, "{method} {path}: {}", refused.body);
        let error = refused.body["error"].as_str().unwrap();
        assert!(error.contains("is a digital worker of 'alice'"), "{error}");
    }
    worker.shutdown().await;
}
