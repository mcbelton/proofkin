//! The Work IQ CLI connection against a fake `workiq mcp` (tests/fixtures/workiq_cli_mcp.py),
//! started through the transport's command hook. Its own test binary because the tests set
//! credential variables in the environment.

use std::path::Path;
use std::sync::{Arc, Once};
use std::time::Duration;

use proofkin::Profile;
use proofkin::profile::{INHERITED_CREDENTIAL_VARS, WorkIqAccount, WorkIqBudget, WorkIqConnection};
use proofkin::workiq::account::account_line;
use proofkin::workiq::audit::{Audit, read};
use proofkin::workiq::login::CliLogin;
use proofkin::workiq::stdio::{NoToken, StdioTransport};
use proofkin::workiq::write_check::{Answer, ChannelCheck, WriteCheck};
use proofkin::workiq::{
    Class, Client, Outgoing, TokenSource, ToolResult, Transport, WorkIqError, connect,
};
use serde_json::{Value, json};

const SCRIPT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/workiq_cli_mcp.py"
);

static SETUP: Once = Once::new();

/// Puts a credential in every variable an agent's provider processes lose, so a child that
/// inherited them can be told.
fn setup() {
    SETUP.call_once(|| {
        // SAFETY: every test calls this first and `call_once` makes the others wait for it,
        // so nothing in this binary reads the environment while it is changed.
        unsafe {
            for var in INHERITED_CREDENTIAL_VARS {
                std::env::set_var(var, "parent-secret");
            }
        }
    });
}

fn python() -> &'static str {
    if cfg!(windows) { "python" } else { "python3" }
}

fn fake(state: &Path, mode: &str, account: Option<&str>) -> Arc<StdioTransport> {
    setup();
    let state = state.to_str().unwrap();
    Arc::new(StdioTransport::with_command(
        python(),
        &[SCRIPT, state, mode],
        account,
    ))
}

fn cli_login(account: Option<&str>, state: &Path, mode: &str) -> CliLogin {
    let state = state.to_str().unwrap();
    CliLogin::new(account).with_command(python(), &[SCRIPT, state, mode])
}

fn client(transport: Arc<StdioTransport>) -> Client {
    Client::with_transport(transport, Arc::new(NoToken))
}

fn log(state: &Path) -> Vec<String> {
    std::fs::read_to_string(state.join("log.txt"))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

fn count(state: &Path, entry: &str) -> usize {
    log(state).iter().filter(|line| *line == entry).count()
}

fn text(result: &ToolResult) -> String {
    result.content[0]["text"].as_str().unwrap().to_string()
}

fn call(id: u64, tool: &str) -> Outgoing {
    Outgoing {
        message: json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": { "name": tool, "arguments": { "query": "budget" } },
        }),
        expect_id: Some(id),
        session_id: None,
        protocol_version: None,
        bearer: String::new(),
        client_request_id: "test".to_string(),
        progress: None,
        timeout: None,
        slot: None,
    }
}

fn cli_account(account: Option<&str>) -> WorkIqAccount {
    WorkIqAccount {
        connection: WorkIqConnection::Cli {
            account: account.map(str::to_string),
            program: None,
        },
        upn: "Work IQ CLI".into(),
        display_name: "Work IQ CLI".into(),
        tenant_id: "unknown".into(),
        added: 0,
    }
}

#[tokio::test]
async fn initialize_list_tools_and_call_tool_run_over_stdio_with_the_account() {
    let state = tempfile::tempdir().unwrap();
    let client = client(fake(state.path(), "ok", Some("alice@contoso.example")));

    let tools = client.list_tools().await.unwrap();
    let inspected = client
        .call_tool("inspect", json!({ "names": [] }))
        .await
        .unwrap();

    let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
    assert_eq!(names, ["retrieve", "send_mail", "inspect"]);
    let seen: Value = serde_json::from_str(&text(&inspected)).unwrap();
    assert_eq!(
        seen["argv"],
        json!(["mcp", "--account", "alice@contoso.example"]),
        "the CLI's own options: it has no tenant option"
    );
    assert_eq!(
        log(state.path()).join(" "),
        "start initialize notifications/initialized tools/list tools/call"
    );
}

#[tokio::test]
async fn notifications_and_lines_that_are_not_json_before_a_response_are_skipped() {
    let state = tempfile::tempdir().unwrap();
    let client = client(fake(state.path(), "ok", None));

    let found = client.retrieve("budget", None, &[]).await.unwrap();

    assert_eq!(text(&found), "retrieve: budget");
}

#[tokio::test]
async fn a_cli_that_crashed_is_started_again_once_and_gets_the_handshake_again() {
    let state = tempfile::tempdir().unwrap();
    let client = client(fake(state.path(), "crash", None));

    let found = client.retrieve("budget", None, &[]).await.unwrap();

    assert_eq!(text(&found), "retrieve: budget");
    assert_eq!(count(state.path(), "start"), 2);
    assert_eq!(count(state.path(), "initialize"), 2);
    assert_eq!(count(state.path(), "notifications/initialized"), 2);
}

#[tokio::test]
async fn a_cli_that_crashes_again_is_not_started_a_third_time() {
    let state = tempfile::tempdir().unwrap();
    let transport = fake(state.path(), "crash-always", None);

    let failed = transport.send(call(1, "retrieve")).await.err().unwrap();

    assert!(failed.message.contains("stopped"), "{failed}");
    assert_eq!(count(state.path(), "start"), 2);
}

#[tokio::test]
async fn a_change_that_may_have_reached_a_crashed_cli_is_not_sent_again() {
    let state = tempfile::tempdir().unwrap();
    let client = client(fake(state.path(), "crash", None));

    let failed = client
        .call_tool("send_mail", json!({ "query": "budget" }))
        .await
        .unwrap_err();

    let failure = failed.downcast_ref::<WorkIqError>().unwrap();
    assert_eq!(failure.class, Class::UncertainChange);
    assert_eq!(count(state.path(), "start"), 1);
    assert_eq!(count(state.path(), "tools/call"), 1);
}

#[tokio::test]
async fn a_cli_that_wants_its_eula_accepted_says_to_run_accept_eula_yourself() {
    let state = tempfile::tempdir().unwrap();
    let client = client(fake(state.path(), "eula", None));

    let failed = client.list_tools().await.unwrap_err();

    let text = format!("{failed:#}");
    assert!(text.contains("EULA is not accepted"), "{text}");
    assert!(text.contains("run `workiq accept-eula` yourself"), "{text}");
    assert!(text.contains("never accepts it for you"), "{text}");
}

#[tokio::test]
async fn a_cli_still_listing_only_local_tools_fails_after_one_relist_with_a_hint() {
    let state = tempfile::tempdir().unwrap();
    let client = client(fake(state.path(), "local-tools", None));

    let failed = client.retrieve("budget", None, &[]).await.unwrap_err();
    let text = format!("{failed:#}");
    assert!(
        text.starts_with("Work IQ does not offer the retrieve tool"),
        "{text}"
    );
    assert!(
        text.contains("it offers: accept_eula, ask, list_agents, get_debug_link"),
        "{text}"
    );
    assert!(text.contains("may still be loading its tools"), "{text}");
    assert!(text.contains("run `workiq accept-eula` yourself"), "{text}");
    assert_eq!(count(state.path(), "tools/list"), 2);
    assert_eq!(count(state.path(), "tools/call"), 0);
}

#[tokio::test]
async fn the_cli_does_not_inherit_the_credentials_the_providers_lose() {
    let state = tempfile::tempdir().unwrap();
    let client = client(fake(state.path(), "ok", None));
    let mut names: Vec<&str> = INHERITED_CREDENTIAL_VARS.to_vec();
    names.push("PATH");

    let inspected = client
        .call_tool("inspect", json!({ "names": names }))
        .await
        .unwrap();

    let seen: Value = serde_json::from_str(&text(&inspected)).unwrap();
    assert_eq!(
        seen["set"],
        json!(["PATH"]),
        "the CLI gets the agent's environment, minus the credentials"
    );
}

#[tokio::test]
async fn a_cli_account_has_no_token_and_connect_builds_its_client() {
    setup();
    let root = tempfile::tempdir().unwrap();
    let mut alice = Profile::open_in(root.path(), "alice").unwrap();
    alice.config.workiq = Some(cli_account(Some("alice@contoso.example")));

    assert_eq!(NoToken.token().await.unwrap(), "");
    assert!(connect(&alice).is_ok());
}

#[tokio::test]
async fn the_cli_sign_in_saves_a_cli_account_without_a_token() {
    setup();
    let root = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let mut alice = Profile::open_in(root.path(), "alice").unwrap();
    let saved = || Profile::open_in(root.path(), "alice").unwrap();

    // The CLI's initialize names no user: its default account does (`config show`).
    let who = cli_login(None, state.path(), "ok")
        .run(&mut alice)
        .await
        .unwrap();

    assert_eq!(who, "bob@contoso.example");
    let account = saved().config.workiq.clone().unwrap();
    assert_eq!(
        account.connection,
        WorkIqConnection::Cli {
            account: None,
            program: None
        }
    );
    assert_eq!(account.upn, "bob@contoso.example");
    assert_eq!(
        account_line(&account),
        "bob@contoso.example through the Work IQ CLI"
    );
    assert!(saved().workiq_refresh_token().is_err(), "no token is kept");
    assert_eq!(
        count(state.path(), "tools/list"),
        1,
        "the sign-in was checked"
    );

    // A user the CLI reports comes first; an account given, before both.
    let who = cli_login(None, state.path(), "user")
        .run(&mut alice)
        .await
        .unwrap();
    assert_eq!(who, "alice@contoso.example");
    let who = cli_login(Some("carol@contoso.example"), state.path(), "user")
        .run(&mut alice)
        .await
        .unwrap();
    assert_eq!(who, "carol@contoso.example");
    let account = saved().config.workiq.unwrap();
    assert_eq!(
        account.connection,
        WorkIqConnection::Cli {
            account: Some("carol@contoso.example".into()),
            program: None
        }
    );

    // A CLI that names no one: the account is the CLI's default one.
    let who = cli_login(None, state.path(), "bare")
        .run(&mut alice)
        .await
        .unwrap();
    assert_eq!(who, "Work IQ CLI");
    assert_eq!(
        account_line(&saved().config.workiq.unwrap()),
        "through the Work IQ CLI, as its default account"
    );
}

/// A command that starts the fake CLI as the real one starts, at a path of its own (not on
/// the PATH): `workiq.cmd` on Windows, `workiq` elsewhere.
fn fake_cli_at(dir: &Path, state: &Path) -> std::path::PathBuf {
    let (script, state) = (SCRIPT, state.display());
    if cfg!(windows) {
        let path = dir.join("workiq.cmd");
        let text = format!("@{} \"{script}\" \"{state}\" ok %*\r\n", python());
        std::fs::write(&path, text).unwrap();
        path
    } else {
        let path = dir.join("workiq");
        let text = format!(
            "#!/bin/sh\nexec {} '{script}' '{state}' ok \"$@\"\n",
            python()
        );
        std::fs::write(&path, text).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }
}

#[tokio::test]
async fn the_cli_sign_in_keeps_where_the_cli_is_and_its_account_is_used_from_there() {
    setup();
    let root = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let cli = fake_cli_at(bin.path(), state.path());
    let mut alice = Profile::open_in(root.path(), "alice").unwrap();

    let missing = CliLogin::new(None)
        .with_cli_path(bin.path().join("nowhere"))
        .run(&mut alice)
        .await
        .unwrap_err();
    assert!(
        format!("{missing:#}").contains("there is no Work IQ CLI at"),
        "{missing:#}"
    );

    let who = CliLogin::new(Some("dave@contoso.example"))
        .with_cli_path(&cli)
        .run(&mut alice)
        .await
        .unwrap();
    assert_eq!(who, "dave@contoso.example");
    let saved = Profile::open_in(root.path(), "alice").unwrap();
    assert_eq!(
        saved.config.workiq.clone().unwrap().connection,
        WorkIqConnection::Cli {
            account: Some("dave@contoso.example".into()),
            program: Some(cli.clone())
        }
    );

    // An agent whose PATH has no CLI starts the one the sign-in found, with the account.
    let inspected = connect(&saved)
        .unwrap()
        .call_tool("inspect", json!({ "names": [] }))
        .await
        .unwrap();
    let seen: Value = serde_json::from_str(&text(&inspected)).unwrap();
    assert_eq!(
        seen["argv"],
        json!(["mcp", "--account", "dave@contoso.example"])
    );
}

#[tokio::test]
async fn a_cli_sign_in_that_fails_is_signed_out_again() {
    setup();
    let root = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let mut alice = Profile::open_in(root.path(), "alice").unwrap();

    let failed = cli_login(None, state.path(), "eula")
        .run(&mut alice)
        .await
        .unwrap_err();

    let text = format!("{failed:#}");
    assert!(text.contains("signed out again"), "{text}");
    assert!(text.contains("workiq accept-eula"), "{text}");
    assert!(alice.config.workiq.is_none());
    let saved = Profile::open_in(root.path(), "alice").unwrap();
    assert!(saved.config.workiq.is_none());
}

/// The Teams chat the account is a member of in the fake's modes `owner` and `owner-sticky`.
const OWNER_CHAT: &str = "19:proofkin-checks@thread.v2";
const OWNER: &str = "alice@contoso.example";

/// A client of the fake owner's Microsoft 365 in `mode`, audited in `audit`.
fn owner_client(state: &Path, mode: &str, audit: &Path) -> Arc<Client> {
    let audit = Audit::new(audit.to_path_buf(), "alice", WorkIqBudget::default());
    Arc::new(client(fake(state, mode, Some(OWNER))).with_audit(Arc::new(audit)))
}

/// Every change call the fake got: its tool and path, and its arguments.
fn owner_writes(state: &Path) -> Vec<(String, String, Value)> {
    std::fs::read_to_string(state.join("writes.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| {
            let call: Value = serde_json::from_str(line).unwrap();
            let arguments = call["arguments"].clone();
            let path = ["parentUrl", "entityUrl", "actionUrl"]
                .iter()
                .find_map(|key| arguments[*key].as_str())
                .unwrap()
                .to_owned();
            (call["tool"].as_str().unwrap().to_owned(), path, arguments)
        })
        .collect()
}

fn owner_state(state: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(state.join("owner.json")).unwrap()).unwrap()
}

fn write_check(mail: bool, chat: Option<&str>, status: bool) -> WriteCheck {
    WriteCheck {
        mail,
        chat: chat.map(str::to_owned),
        status,
        tries: 2,
        wait: Duration::from_millis(10),
    }
}

/// The live write check (issue #1058) writes a mail to the account's own address, a message in
/// the Teams chat the owner named and the Teams status message, nothing else; reads each back;
/// and cleans each up. Every call is audited: the mail and the message as notices and the
/// status message's calls as the stand-in's, so each counts toward the budget it counts toward
/// in production.
#[tokio::test]
async fn the_write_check_writes_only_to_the_owners_surfaces_reads_each_back_and_cleans_up() {
    let state = tempfile::tempdir().unwrap();
    let audit = state.path().join("audit").join("workiq-audit.jsonl");
    std::fs::create_dir_all(audit.parent().unwrap()).unwrap();
    let client = owner_client(state.path(), "owner", &audit);

    let report = write_check(true, Some(OWNER_CHAT), true)
        .run(client, OWNER)
        .await
        .unwrap();

    assert!(report.passed(), "{}", report.describe());
    assert!(report.left().is_empty());
    assert!(report.describe().contains("It left nothing behind."));
    let surfaces: Vec<&str> = report.surfaces.iter().map(|s| s.surface.as_str()).collect();
    assert_eq!(surfaces, ["mail", "teams", "status"]);

    let writes = owner_writes(state.path());
    let made: Vec<(&str, &str)> = writes
        .iter()
        .map(|(tool, path, _)| (tool.as_str(), path.as_str()))
        .collect();
    let chat_messages = format!("/chats/{OWNER_CHAT}/messages");
    let soft_delete = format!("/me/chats/{OWNER_CHAT}/messages/msg-2/softDelete");
    assert_eq!(
        made,
        [
            ("do_action", "/me/sendMail"),
            ("delete_entity", "/me/messages/mail-1"),
            ("create_entity", chat_messages.as_str()),
            ("do_action", soft_delete.as_str()),
            ("do_action", "/me/presence/setStatusMessage"),
            ("do_action", "/me/presence/setStatusMessage"),
        ]
    );
    let mail = &writes[0].2["jsonBody"];
    assert_eq!(
        mail["message"]["toRecipients"],
        json!([{ "emailAddress": { "address": OWNER } }])
    );
    assert!(
        mail["message"]["subject"]
            .as_str()
            .unwrap()
            .contains(&report.marker)
    );
    let set = &writes[4].2["jsonBody"]["statusMessage"];
    assert!(
        set["message"]["content"]
            .as_str()
            .unwrap()
            .contains(&report.marker)
    );
    assert_eq!(set["expiryDateTime"]["timeZone"], "UTC");
    assert_eq!(
        writes[5].2["jsonBody"]["statusMessage"]["message"]["content"],
        ""
    );
    let left = owner_state(state.path());
    assert_eq!(left["inbox"], json!([]));
    assert_eq!(left["chat"][0]["deleted"], true);
    assert_eq!(left["status"], Value::Null);

    let entries = read(&audit).unwrap();
    let changes: Vec<(&str, &str)> = entries
        .iter()
        .filter(|e| e.tool != "fetch")
        .map(|e| (e.tool.as_str(), e.purpose.as_str()))
        .collect();
    assert_eq!(
        changes,
        [
            ("do_action", "notice"),
            ("delete_entity", "command"),
            ("create_entity", "notice"),
            ("do_action", "command"),
            ("do_action", "stand-in"),
            ("do_action", "stand-in"),
        ]
    );
    let recorded: Vec<(&str, &str)> = report
        .writes
        .iter()
        .map(|call| (call.tool.as_str(), call.purpose.as_str()))
        .collect();
    assert_eq!(recorded, changes);
    // Its presence reads are the stand-in's too; the rest count toward the profile's budget.
    let stand_in = entries.iter().filter(|e| e.purpose == "stand-in").count();
    assert_eq!(stand_in, 5, "{entries:?}");
    let usage = Audit::new(audit.clone(), "alice", WorkIqBudget::default())
        .report()
        .unwrap();
    assert_eq!(usage.today as usize, entries.len() - stand_in);
    assert!(entries.iter().all(|e| e.outcome == "ok"), "{entries:?}");
}

/// What the write check can't clean up, it reports; and it never replaces the owner's own
/// Teams status message: with one set, it writes no status message at all.
#[tokio::test]
async fn the_write_check_reports_what_it_left_and_never_replaces_the_owners_status() {
    let state = tempfile::tempdir().unwrap();
    let audit = state.path().join("workiq-audit.jsonl");
    let client = owner_client(state.path(), "owner-sticky", &audit);

    let report = write_check(true, Some(OWNER_CHAT), true)
        .run(client, OWNER)
        .await
        .unwrap();

    assert!(!report.passed());
    let [mail, teams, status] = &report.surfaces[..] else {
        panic!("{report:?}");
    };
    for written in [mail, teams] {
        assert!(written.written && written.read_back && !written.cleaned_up);
        assert!(written.problem.as_deref().unwrap().contains("403"));
        assert!(written.left.as_deref().unwrap().contains(&report.marker));
    }
    assert!(!status.written);
    assert!(
        status
            .problem
            .as_deref()
            .unwrap()
            .contains("your own Teams status message")
    );
    assert_eq!(report.left().len(), 2);
    let text = report.describe();
    assert!(text.contains("It couldn't clean up:"), "{text}");
    assert!(text.contains("in Teams chat 19:proofkin-checks"), "{text}");

    let paths: Vec<String> = owner_writes(state.path())
        .into_iter()
        .map(|(_, path, _)| path)
        .collect();
    assert!(
        !paths.iter().any(|path| path.contains("presence")),
        "{paths:?}"
    );
    let left = owner_state(state.path());
    assert_eq!(left["status"]["message"]["content"], "In a workshop");
    assert_eq!(left["inbox"].as_array().unwrap().len(), 1);
}

/// The Teams message goes only to a chat Microsoft Graph says the account is a member of, and
/// the check writes nothing unless asked to write something.
#[tokio::test]
async fn the_write_check_posts_only_in_a_chat_the_account_is_a_member_of() {
    let state = tempfile::tempdir().unwrap();
    let audit = state.path().join("workiq-audit.jsonl");
    let client = owner_client(state.path(), "owner", &audit);

    let report = write_check(false, Some("19:others@thread.v2"), false)
        .run(client.clone(), OWNER)
        .await
        .unwrap();
    assert!(!report.passed());
    let teams = &report.surfaces[0];
    assert!(!teams.written && teams.left.is_none(), "{teams:?}");
    assert!(
        teams
            .problem
            .as_deref()
            .unwrap()
            .contains("aren't a member")
    );

    let nothing = write_check(false, None, false).run(client, OWNER).await;
    assert!(nothing.is_err());
    assert!(owner_writes(state.path()).is_empty());
    assert!(report.writes.is_empty());
}

const PAYMENTS: &str = "8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f";
const RELEASES: &str = "19:releases0a1b2c@thread.tacv2";

/// The check of a channel (#4783) finds it by names or IDs, posts nothing until it is told to,
/// then posts once exactly what it showed, audited as the owner's command.
#[tokio::test]
async fn the_channel_check_posts_once_exactly_what_it_showed() {
    let state = tempfile::tempdir().unwrap();
    let audit = state.path().join("workiq-audit.jsonl");
    let client = owner_client(state.path(), "owner", &audit);

    let by_ids = format!("{PAYMENTS}/{RELEASES}");
    for text in ["payments / releases", RELEASES, by_ids.as_str()] {
        let found = ChannelCheck::prepare(&client, text, OWNER).await.unwrap();
        assert_eq!(found.preview().team_id, PAYMENTS, "{text}");
        assert_eq!(found.preview().channel_id, RELEASES, "{text}");
    }
    for (text, why) in [
        ("Payments/Nowhere", "no channel"),
        ("Releases", "<team>/<channel>"),
        ("19:nowhere@thread.tacv2", "no channel"),
    ] {
        let refused = ChannelCheck::prepare(&client, text, OWNER).await;
        let error = format!("{:#}", refused.unwrap_err());
        assert!(error.contains(why), "{text}: {error}");
    }

    let check = ChannelCheck::prepare(&client, "Payments/Releases", OWNER)
        .await
        .unwrap();
    let shown = check.preview().clone();
    let words = shown.describe();
    for part in ["Payments / Releases", OWNER, &shown.text, "Not known yet"] {
        assert!(words.contains(part), "{part}: {words}");
    }
    assert!(shown.text.contains(&shown.marker) && shown.text.contains("only a check"));
    assert!(
        owner_writes(state.path()).is_empty(),
        "nothing is posted yet"
    );

    let report = check.post(&client).await;
    assert!(report.posted(), "{}", report.describe());
    assert!(report.describe().contains("message ID msg-1"));
    assert!(report.describe().contains("Still not known"));
    let writes = owner_writes(state.path());
    assert_eq!(writes.len(), 1, "{writes:?}");
    let (tool, path, arguments) = &writes[0];
    assert_eq!(tool, "create_entity");
    assert_eq!(
        *path,
        format!("/teams/{PAYMENTS}/channels/{RELEASES}/messages")
    );
    assert_eq!(arguments["jsonBody"], shown.body);
    assert_eq!(
        shown.body["body"]["content"],
        format!("<p>{}</p>", shown.text)
    );
    let entries = read(&audit).unwrap();
    assert!(entries.iter().any(|entry| entry.tool == "create_entity"));
    assert!(entries.iter().all(|entry| entry.purpose == "command"));
}

/// A refusal says why and that an admin can change it; no answer says to look in the channel.
/// Neither is sent again.
#[tokio::test]
async fn the_channel_check_reports_a_refusal_and_no_answer_and_never_tries_again() {
    for (answer, says) in [
        ("refuse", "Blocked by the tenant's Work IQ MCP policy"),
        ("no-answer", "Look in the channel for p2p-"),
    ] {
        let state = tempfile::tempdir().unwrap();
        std::fs::write(state.path().join(answer), "").unwrap();
        let audit = state.path().join("workiq-audit.jsonl");
        let client = owner_client(state.path(), "owner", &audit);
        let check = ChannelCheck::prepare(&client, "Payments/Releases", OWNER)
            .await
            .unwrap();

        let report = check.post(&client).await;
        let words = report.describe();
        assert!(!report.posted(), "{words}");
        assert!(words.contains(says), "{words}");
        match &report.answer {
            Answer::Refused { who, .. } => {
                assert_eq!((answer, who.as_str()), ("refuse", "admin"));
                assert!(words.contains("Work IQ policy doesn't allow"), "{words}");
            }
            Answer::NoAnswer { .. } => assert_eq!(answer, "no-answer"),
            other => panic!("{answer}: {other:?}"),
        }
        assert_eq!(owner_writes(state.path()).len(), 1, "{answer}");
    }
}
