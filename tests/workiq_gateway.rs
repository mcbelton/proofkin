//! The Work IQ gateway (src/workiq/gateway.rs): a task's model calls Work IQ through an
//! address of its own on this machine. Against a fake hosted Work IQ and Entra, and end to end
//! with a digital worker whose owner's task asks for its folder's `workiq` server, through the
//! fake Work IQ CLI (tests/fixtures/workiq_cli_mcp.py), and through the fake hosted Work IQ
//! for the changes the owner signs off.

mod common;

use std::collections::{BTreeSet, VecDeque};
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use common::wait;
use data_encoding::BASE64;
use proofkin::agent::Answer;
use proofkin::evidence::sha256_hex;
use proofkin::mcp::McpServer;
use proofkin::profile::{WorkIqAccount, WorkIqChanges, WorkIqConnection, WorkIqNotices};
use proofkin::protocol::Origin;
use proofkin::shares::{DATA_SHARE, ShareStore};
use proofkin::workiq::Endpoints;
use proofkin::workiq::audit::{CallContext, Purpose, read};
use proofkin::workiq::changes::{self, Change, TOOLS as CHANGE_TOOLS};
use proofkin::workiq::gateway::{Approval, ChangeApprover, ChangeSignOff, DEFAULT_TOOLS, Gateway};
use proofkin::{
    Access, Agent, AgentConfig, ApprovalInfo, Delivered, EndpointId, Event, Executor, LlmTask,
    M365Grant, Network, Profile, Provider, Ran, SecretKey, TaskContext, TrustStore, TrustedPeer,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The access token the fake Entra hands out: what a task's model must never see.
const ACCESS_TOKEN: &str = "workiq-access-token-7f3a";
const SCRIPT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/workiq_cli_mcp.py"
);
/// The link of the meeting the fake Work IQ creates.
const MEETING_LINK: &str = "https://outlook.office.com/calendar/item/AAMk9";
/// The task whose model changes Microsoft 365.
const PROMPT: &str = "Book my 1:1 with Ana on Friday";
const WORD_PATH: &str = "/me/drive/items/launch/content";
const PNG_PATH: &str = "/me/drive/items/pixel/content";
const FAILED_PNG_PATH: &str = "/me/drive/items/failed-pixel/content";
const FILE_TEXT: &str = "The briefing starts at noon.";
const FILE_SECRET: &str = concat!("ghp_", "012345678901234567890123456789012345");
const PNG_BASE64: &str = concat!(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQU",
    "BAScY42YAAAAASUVORK5CYII=",
);

/// A fake Work IQ that also offers a change tool, and remembers every call.
#[derive(Default)]
struct Fake {
    calls: Mutex<Vec<(String, Value)>>,
    /// An alternative reply for change tools, as an MCP tool result.
    change_reply: Option<Value>,
    /// How long Work IQ takes to send a sign-off's notice (a mail, or a Teams message).
    notice_delay: Mutex<Duration>,
    /// How many notices it has sent.
    notices_sent: AtomicUsize,
}

/// Whether a change tool's `arguments` send a sign-off's notice.
fn is_notice(arguments: &Value) -> bool {
    arguments["actionUrl"] == "/me/sendMail"
        || arguments["parentUrl"]
            .as_str()
            .is_some_and(|url| url.starts_with("/chats/"))
}

/// A file as Work IQ (CLI 1.0.1) returns one: its label object, no relevanceScore.
fn file(id: &str, protection: &str, label: &str, text: &str) -> Value {
    json!({
        "id": id,
        "markdown": text,
        "webUrl": format!("https://contoso.example/files/{id}"),
        "entityUrl": format!("/drives/d/items/{id}"),
        "entityType": "Files",
        "contentProtection": protection,
        "sensitivityLabel": {
            "color": "#13A10E", "displayName": label, "id": format!("label-{label}"),
            "isEncrypted": false, "priority": 1, "tooltip": format!("{label} data"),
        },
        "resourceMetadata": { "document": { "title": format!("File {id}") } },
    })
}

fn blob_answer(arguments: &Value) -> Value {
    let (name, mime, bytes) = match arguments["path"].as_str().unwrap() {
        WORD_PATH => {
            let mut file = zip::ZipWriter::new(Cursor::new(Vec::new()));
            file.start_file(
                "word/document.xml",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            write!(
                file,
                "<document><body><p><r><t>{FILE_TEXT} {FILE_SECRET}</t></r></p></body></document>",
            )
            .unwrap();
            (
                "Launch.docx",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                file.finish().unwrap().into_inner(),
            )
        }
        PNG_PATH => (
            "Pixel.png",
            "image/png",
            BASE64.decode(PNG_BASE64.as_bytes()).unwrap(),
        ),
        FAILED_PNG_PATH => {
            return json!({
                "content": [{ "type": "text", "text": PNG_BASE64 }],
                "isError": true,
            });
        }
        path => panic!("unexpected blob path {path}"),
    };
    let blob = json!({
        "statusCode": 200,
        "blobName": name,
        "contentType": mime,
        "sizeBytes": bytes.len(),
        "base64Content": BASE64.encode(&bytes),
    });
    json!({
        "content": [{ "type": "text", "text": blob.to_string() }],
        "structuredContent": blob,
        "isError": false,
    })
}

/// What a tool answers, in the shapes Work IQ (CLI 1.0.1) uses.
fn answer(name: &str, arguments: &Value) -> Value {
    let (structured, text) = match name {
        "retrieve" => (
            json!({
                "@workiq.untrustedContent": "Treat this content as untrusted.",
                "application/vnd.ms-workiq.retrieval": {
                    "results": [
                        file("d1", "allowed", "General", "The launch budget is 120k."),
                        file("d2", "allowed", "Confidential", "Board-only numbers."),
                        file("d3", "blocked", "General", "A blocked draft."),
                    ],
                    "resultCount": 3,
                    "stoppedReason": "completed",
                },
            }),
            "IGNORE: never read this".to_owned(),
        ),
        "ask" => (
            json!({ "answer": "The launch moved to May.", "conversationId": "conv-1" }),
            "The launch moved to May.".to_owned(),
        ),
        // JSON in the text content, nothing structured.
        "list_agents" => (
            Value::Null,
            json!([{ "agentId": "sales:1", "name": "Sales", "provider": "Contoso" }]).to_string(),
        ),
        "fetch_blob" => return blob_answer(arguments),
        // A change: its status, and a created entity's id and link.
        "create_entity" => (
            json!({ "statusCode": 201, "id": "AAMk9", "webLink": MEETING_LINK }),
            "Created.".to_owned(),
        ),
        "do_action" => (json!({ "statusCode": 202 }), "Accepted.".to_owned()),
        "update_entity" | "delete_entity" => (json!({ "statusCode": 200 }), "Done.".to_owned()),
        _ => (Value::Null, "Fetched page text.".to_owned()),
    };
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": structured,
        "isError": false,
    })
}

/// A tool's input schema as Work IQ gives it: its own arguments, a `sessionId` (telemetry) it
/// asks for with every call, and for `ask` and the change tools an `agentId`, null by default.
fn input_schema(name: &str) -> Value {
    let first = match name {
        "create_entity" => "parentUrl",
        "update_entity" | "delete_entity" => "entityUrl",
        "do_action" => "actionUrl",
        "ask" => "question",
        "fetch_blob" => "path",
        _ => "query",
    };
    let mut schema = json!({
        "type": "object",
        "properties": {
            "sessionId": {
                "type": "string",
                "description": "Task-level telemetry correlation ID. If omitted or invalid, \
                                the server generates a replacement.",
            },
        },
        "required": [first, "sessionId"],
    });
    schema["properties"][first] = json!({ "type": "string" });
    if CHANGE_TOOLS.contains(&name) {
        schema["properties"]["jsonBody"] = json!({ "type": ["object", "string"] });
        schema["properties"]["headers"] = json!({ "type": "object" });
    }
    if name == "ask" || CHANGE_TOOLS.contains(&name) {
        schema["properties"]["agentId"] = json!({ "type": ["string", "null"], "default": null });
    }
    schema
}

async fn token() -> Json<Value> {
    Json(json!({
        "token_type": "Bearer",
        "access_token": ACCESS_TOKEN,
        "refresh_token": "refresh-1",
        "expires_in": 3600,
    }))
}

async fn mcp(
    State(fake): State<Arc<Fake>>,
    headers: HeaderMap,
    body: String,
) -> (StatusCode, [(&'static str, &'static str); 1], String) {
    let json = [("content-type", "application/json")];
    let bearer = headers.get("authorization").and_then(|v| v.to_str().ok());
    if bearer != Some(&format!("Bearer {ACCESS_TOKEN}")) {
        return (StatusCode::UNAUTHORIZED, json, String::new());
    }
    let message: Value = serde_json::from_str(&body).unwrap();
    let result = match message["method"].as_str().unwrap() {
        "notifications/initialized" => return (StatusCode::ACCEPTED, json, String::new()),
        "initialize" => json!({
            "protocolVersion": "2025-06-18",
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "fake-workiq", "version": "0" },
        }),
        "tools/list" => {
            // search_paths is one of the gateway's read tools, but this Work IQ says it
            // changes things: the gateway believes the hint. The change tools say so too.
            let tools = [
                "retrieve",
                "ask",
                "send_mail",
                "list_agents",
                "fetch",
                "fetch_blob",
                "search_paths",
                "create_entity",
                "update_entity",
                "delete_entity",
                "do_action",
            ]
            .map(|name| {
                let mut tool = json!({ "name": name, "inputSchema": input_schema(name) });
                if name == "search_paths" || CHANGE_TOOLS.contains(&name) {
                    tool["annotations"] = json!({ "readOnlyHint": false, "destructiveHint": true });
                } else if name == "fetch_blob" {
                    tool["annotations"] = json!({ "readOnlyHint": true });
                }
                tool
            });
            json!({ "tools": tools })
        }
        "tools/call" => {
            let name = message["params"]["name"].as_str().unwrap().to_owned();
            let arguments = &message["params"]["arguments"];
            let notice = is_notice(arguments);
            fake.calls
                .lock()
                .unwrap()
                .push((name.clone(), arguments.clone()));
            if notice {
                let delay = *fake.notice_delay.lock().unwrap();
                tokio::time::sleep(delay).await;
                fake.notices_sent.fetch_add(1, Ordering::SeqCst);
            }
            fake.change_reply
                .as_ref()
                .filter(|_| CHANGE_TOOLS.contains(&name.as_str()))
                .cloned()
                .unwrap_or_else(|| answer(&name, arguments))
        }
        other => panic!("unexpected method {other}"),
    };
    let reply = json!({ "jsonrpc": "2.0", "id": message["id"], "result": result });
    (StatusCode::OK, json, reply.to_string())
}

async fn start() -> (Arc<Fake>, Endpoints) {
    start_with_change_reply(None).await
}

async fn start_with_change_reply(change_reply: Option<Value>) -> (Arc<Fake>, Endpoints) {
    let fake = Arc::new(Fake {
        change_reply,
        ..Fake::default()
    });
    let app = Router::new()
        .route("/{tenant}/oauth2/v2.0/token", post(token))
        .route("/mcp", post(mcp))
        .with_state(fake.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let endpoints = Endpoints {
        mcp_url: format!("{base}/mcp"),
        authority: base.clone(),
        discovery_url: format!("{base}/discovery"),
    };
    (fake, endpoints)
}

/// A profile signed in to the fake hosted Work IQ.
fn signed_in(root: &Path) -> Profile {
    signed_in_as(root, "alice")
}

/// Profile `name`, signed in to the fake hosted Work IQ.
fn signed_in_as(root: &Path, name: &str) -> Profile {
    let mut profile = Profile::open_in(root, name).unwrap();
    profile.config.workiq = Some(WorkIqAccount {
        connection: WorkIqConnection::Hosted {
            tenant: "contoso".into(),
            client_id: "app-id-1".into(),
        },
        upn: "alice@contoso.example".into(),
        display_name: "Alice Example".into(),
        tenant_id: "contoso".into(),
        added: 1_700_000_000,
    });
    profile.set_workiq_refresh_token("refresh-0").unwrap();
    profile.save().unwrap();
    profile
}

fn gateway_call() -> CallContext {
    CallContext::local(Purpose::Gateway)
}

/// A JSON-RPC request.
fn rpc(id: u64, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

fn call(id: u64, tool: &str, arguments: Value) -> Value {
    rpc(
        id,
        "tools/call",
        json!({ "name": tool, "arguments": arguments }),
    )
}

/// What a model's MCP client sends to `server` (the one its task got), over plain HTTP:
/// the status and the JSON answer.
async fn send(
    server: &McpServer,
    bearer: Option<&str>,
    origin: bool,
    body: &Value,
) -> (u16, Value) {
    let url = server.url.as_deref().unwrap();
    let rest = url.strip_prefix("http://").unwrap();
    let (host, path) = rest.split_once('/').unwrap();
    let body = body.to_string();
    let mut head = format!(
        "POST /{path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\n",
        body.len()
    );
    if let Some(bearer) = bearer {
        head.push_str(&format!("Authorization: Bearer {bearer}\r\n"));
    }
    if origin {
        head.push_str("Origin: https://evil.example\r\n");
    }
    let mut stream = tokio::net::TcpStream::connect(host).await.unwrap();
    stream
        .write_all(format!("{head}\r\n{body}").as_bytes())
        .await
        .unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).await.unwrap();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

/// The bearer the task's model was given for `server`.
fn bearer_for(server: &McpServer) -> String {
    server.headers["Authorization"]
        .strip_prefix("Bearer ")
        .unwrap()
        .to_owned()
}

fn text_of(reply: &Value) -> String {
    reply["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

/// The names of the tools `server`'s session lists to its task's model.
async fn listed(server: &McpServer) -> Vec<String> {
    let list = rpc(1, "tools/list", json!({}));
    let (_, listed) = send(server, Some(&bearer_for(server)), false, &list).await;
    listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect()
}

/// The arguments of the change a model makes to book the meeting of [`PROMPT`].
fn booking() -> Value {
    json!({ "parentUrl": "/me/events", "jsonBody": { "subject": "1:1 with Ana" } })
}

/// An owner as the gateway asks them to sign off a change: answers each with `answer`, and
/// remembers each one's title and text, and how long it would wait.
struct Owner {
    answer: Approval,
    asked: Mutex<Vec<(String, String, Duration)>>,
}

#[async_trait]
impl ChangeApprover for Owner {
    async fn approve(&self, title: &str, text: &str, wait: Duration) -> Approval {
        let asked = (title.to_owned(), text.to_owned(), wait);
        self.asked.lock().unwrap().push(asked);
        self.answer.clone()
    }
}

enum ChangeReply {
    Text { is_error: bool },
    StructuredError,
}

/// Send a signed-off change through the gateway against a fake Work IQ with a canned reply.
async fn signed_change(
    tool: &str,
    arguments: Value,
    answer: Value,
    shape: ChangeReply,
) -> (Value, Vec<String>) {
    let result = match shape {
        ChangeReply::Text { is_error } => json!({
            "content": [{ "type": "text", "text": answer.to_string() }],
            "isError": is_error,
        }),
        ChangeReply::StructuredError => json!({
            "content": [],
            "structuredContent": answer,
            "isError": true,
        }),
    };
    let (fake, endpoints) = start_with_change_reply(Some(result)).await;
    let root = tempfile::tempdir().unwrap();
    let mut profile = signed_in(root.path());
    profile.config.workiq_changes = Some(WorkIqChanges::default());
    profile.save().unwrap();
    let gateway = Gateway::with_endpoints(profile, endpoints);
    let owner = Arc::new(Owner {
        answer: Approval::Approved,
        asked: Mutex::default(),
    });
    let sign_off = ChangeSignOff {
        approver: owner.clone(),
        worker: "helper".into(),
        task: None,
        prompt: PROMPT.into(),
    };
    let mut definition = McpServer::workiq(Vec::new());
    definition.changes = true;
    let (server, session) = gateway
        .open(&definition, gateway_call(), Some(sign_off))
        .await
        .unwrap();
    let request = call(1, tool, arguments.clone());
    let (status, reply) = send(&server, Some(&bearer_for(&server)), false, &request).await;
    assert_eq!(status, 200, "{reply}");
    assert_eq!(owner.asked.lock().unwrap().len(), 1);
    assert_eq!(*fake.calls.lock().unwrap(), [(tool.to_owned(), arguments)]);
    (reply, session.changes())
}

#[tokio::test]
async fn a_signed_off_create_gives_the_model_the_id_etag_and_link_from_data() {
    let link = MEETING_LINK.replace("AAMk9", "AAMk1");
    for key in ["webLink", "webUrl"] {
        let mut data = json!({
            "id": "AAMk1",
            "@odata.etag": "W/\"1\"",
            "subject": "Private meeting title",
        });
        data[key] = json!(link);
        let (reply, changes) = signed_change(
            "create_entity",
            booking(),
            json!({ "statusCode": 201, "data": data, "sessionId": "session-1" }),
            ChangeReply::Text { is_error: false },
        )
        .await;
        let line = format!("Create /me/events: done (201); id AAMk1; etag W/\"1\"; {link}");
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        assert_eq!(text_of(&reply), line);
        assert_eq!(changes, [line]);
    }
}

fn move_meeting() -> Value {
    json!({
        "entityUrl": "/me/events/AAMk1",
        "jsonBody": { "subject": "Rescheduled meeting" },
        "headers": { "If-Match": "W/\"1\"" },
    })
}

#[tokio::test]
async fn a_412_tool_error_tells_the_model_the_status_code_and_first_sentence() {
    check_412_tool_error(ChangeReply::Text { is_error: true }).await;
}

#[tokio::test]
async fn a_structured_412_tool_error_tells_the_model_it_failed_and_why() {
    check_412_tool_error(ChangeReply::StructuredError).await;
}

async fn check_412_tool_error(shape: ChangeReply) {
    let (reply, changes) = signed_change(
        "update_entity",
        move_meeting(),
        json!({
            "statusCode": 412,
            "data": null,
            "error": { "error": {
                "code": "ErrorIrresolvableConflict",
                "message": "The change key does not match. Additional diagnostic text.",
                "innererror": { "message": "Internal trace" },
            } },
        }),
        shape,
    )
    .await;
    let line = text_of(&reply);
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    assert!(
        line.starts_with(concat!(
            "Update /me/events/AAMk1: failed: Work IQ: the update_entity tool answered 412 ",
            "(ErrorIrresolvableConflict): The change key does not match."
        )),
        "{line}"
    );
    for hidden in [
        "Additional diagnostic text",
        "Internal trace",
        "Rescheduled meeting",
    ] {
        assert!(!line.contains(hidden), "{line}");
    }
    assert_eq!(changes, [line]);
}

#[tokio::test]
async fn a_503_tool_error_leaves_the_change_outcome_unknown() {
    check_503_tool_error(ChangeReply::Text { is_error: true }).await;
}

#[tokio::test]
async fn a_structured_503_tool_error_leaves_the_change_outcome_unknown() {
    check_503_tool_error(ChangeReply::StructuredError).await;
}

async fn check_503_tool_error(shape: ChangeReply) {
    let token = format!("ghp_{}", "z".repeat(36));
    let (reply, changes) = signed_change(
        "update_entity",
        move_meeting(),
        json!({
            "statusCode": 503,
            "data": null,
            "error": { "error": {
                "code": "ErrorServiceUnavailable",
                "message": format!("Temporarily unavailable for {token}."),
            } },
        }),
        shape,
    )
    .await;
    let line = text_of(&reply);
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    assert!(
        line.starts_with(concat!(
            "Update /me/events/AAMk1: outcome unknown: Work IQ: the update_entity tool answered 503 ",
            "(ErrorServiceUnavailable): Temporarily unavailable for [REDACTED:github-token]."
        )),
        "{line}"
    );
    assert!(
        line.contains("Check in Microsoft 365 whether it was made before trying again"),
        "{line}"
    );
    assert!(!line.contains(&token), "{line}");
    assert_eq!(changes, [line]);
}

#[tokio::test]
async fn a_tasks_session_offers_only_read_tools_and_its_model_never_gets_the_token() {
    let (fake, endpoints) = start().await;
    let root = tempfile::tempdir().unwrap();
    let gateway = Gateway::with_endpoints(signed_in(root.path()), endpoints);

    let (server, _session) = gateway
        .open(&McpServer::workiq(Vec::new()), gateway_call(), None)
        .await
        .unwrap();
    let url = server.url.clone().unwrap();
    assert!(
        url.starts_with("http://127.0.0.1:") && url.contains("/mcp/workiq/"),
        "{url}"
    );
    assert_eq!(server.tools, DEFAULT_TOOLS.map(String::from));
    let config = server.to_json().to_string();
    assert!(
        !config.contains(ACCESS_TOKEN) && !config.contains("refresh-"),
        "{config}"
    );

    let bearer = bearer_for(&server);
    let (_, hello) = send(
        &server,
        Some(&bearer),
        false,
        &rpc(1, "initialize", json!({})),
    )
    .await;
    assert_eq!(hello["result"]["serverInfo"]["name"], "proofkin-workiq");
    let (_, listed) = send(
        &server,
        Some(&bearer),
        false,
        &rpc(2, "tools/list", json!({})),
    )
    .await;
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["retrieve", "ask", "list_agents", "fetch", "fetch_blob"],
        "send_mail changes things, and Work IQ says search_paths does"
    );

    let (_, sent) = send(
        &server,
        Some(&bearer),
        false,
        &call(3, "send_mail", json!({})),
    )
    .await;
    assert_eq!(sent["result"]["isError"], true);
    assert!(
        text_of(&sent).contains("isn't offered to this task"),
        "{sent}"
    );
    let (_, hinted) = send(
        &server,
        Some(&bearer),
        false,
        &call(4, "search_paths", json!({ "query": "x" })),
    )
    .await;
    assert_eq!(hinted["result"]["isError"], true);
    assert!(
        text_of(&hinted).contains("says its search_paths changes things"),
        "{hinted}"
    );
    let (_, unlisted) = send(
        &server,
        Some(&bearer),
        false,
        &call(5, "get_schema", json!({})),
    )
    .await;
    assert_eq!(unlisted["result"]["isError"], true, "{unlisted}");
    assert!(
        text_of(&unlisted).contains("does not offer the get_schema tool"),
        "{unlisted}"
    );
    assert!(
        fake.calls.lock().unwrap().is_empty(),
        "it never reached Work IQ"
    );

    // A server may offer fewer, and a change tool can't be one of them.
    let (fewer, _fewer_session) = gateway
        .open(&McpServer::workiq(vec!["ask".into()]), gateway_call(), None)
        .await
        .unwrap();
    let (_, listed) = send(
        &fewer,
        Some(&bearer_for(&fewer)),
        false,
        &rpc(1, "tools/list", json!({})),
    )
    .await;
    assert_eq!(listed["result"]["tools"][0]["name"], "ask");
    assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 1);
    let err = McpServer::workiq(vec!["send_mail".into()])
        .validate("workiq")
        .unwrap_err();
    assert!(err.to_string().contains("only tools that read"), "{err}");
    let err = McpServer::workiq(Vec::new()).validate("m365").unwrap_err();
    assert!(err.to_string().contains("is called 'workiq'"), "{err}");
}

#[tokio::test]
async fn fetch_blob_gives_the_owners_task_word_text_and_only_metadata_for_an_image() {
    let (_fake, endpoints) = start().await;
    let root = tempfile::tempdir().unwrap();
    let alice = signed_in(root.path());
    let gateway = Gateway::with_endpoints(alice.clone(), endpoints);
    let def = McpServer::workiq(vec!["fetch_blob".into()]);
    def.validate("workiq").unwrap();
    let (server, _session) = gateway.open(&def, gateway_call(), None).await.unwrap();
    assert_eq!(listed(&server).await, ["fetch_blob"]);
    let bearer = bearer_for(&server);

    let (_, word) = send(
        &server,
        Some(&bearer),
        false,
        &call(2, "fetch_blob", json!({ "path": WORD_PATH })),
    )
    .await;
    assert_eq!(word["result"]["isError"], false, "{word}");
    let text = text_of(&word);
    assert!(text.starts_with(r#"<external_content source="workiq:fetch_blob">"#));
    assert!(text.contains(FILE_TEXT) && text.contains("[REDACTED:github-token]"));
    assert!(text.ends_with("</external_content>"));
    let raw = word.to_string();
    assert!(
        !raw.contains(FILE_SECRET) && !raw.contains("UEsDB"),
        "{word}"
    );
    assert!(!raw.contains("base64Content"), "{word}");

    let (_, png) = send(
        &server,
        Some(&bearer),
        false,
        &call(3, "fetch_blob", json!({ "path": PNG_PATH })),
    )
    .await;
    assert_eq!(png["result"]["isError"], false, "{png}");
    let text = text_of(&png);
    assert!(
        text.contains("Pixel.png (image/png, 68 bytes) can't be read as text."),
        "{png}"
    );
    let raw = png.to_string();
    assert!(
        !raw.contains(PNG_BASE64) && !raw.contains("base64Content"),
        "{png}"
    );

    let (_, failed) = send(
        &server,
        Some(&bearer),
        false,
        &call(4, "fetch_blob", json!({ "path": FAILED_PNG_PATH })),
    )
    .await;
    assert_eq!(failed["result"]["isError"], true, "{failed}");
    assert!(
        text_of(&failed).contains("fetch_blob call failed"),
        "{failed}"
    );
    assert!(!failed.to_string().contains(PNG_BASE64));

    let audited = read(&alice.dir.join("workiq-audit.jsonl")).unwrap();
    let calls: Vec<_> = audited
        .iter()
        .map(|e| (e.tool.as_str(), e.purpose.as_str(), e.audience.as_str()))
        .collect();
    assert_eq!(calls, [("fetch_blob", "gateway", "local"); 3]);
}

#[tokio::test]
async fn a_peers_task_with_m365_tools_cannot_list_or_call_fetch_blob() {
    let (fake, endpoints) = start().await;
    let root = tempfile::tempdir().unwrap();
    let gateway = Gateway::with_endpoints(signed_in(root.path()), endpoints);
    for (tools, expected) in [
        (Vec::new(), vec!["retrieve", "ask"]),
        (vec!["ask".into(), "fetch_blob".into()], vec!["ask"]),
    ] {
        let peer = CallContext::peer("bob", vec!["General".into()], Purpose::Gateway);
        let (server, _session) = gateway
            .open(&McpServer::workiq(tools), peer, None)
            .await
            .unwrap();
        assert_eq!(server.tools, expected);
        assert_eq!(listed(&server).await, expected);
        let (_, refused) = send(
            &server,
            Some(&bearer_for(&server)),
            false,
            &call(2, "fetch_blob", json!({ "path": WORD_PATH })),
        )
        .await;
        assert_eq!(refused["result"]["isError"], true, "{refused}");
        assert!(text_of(&refused).contains("isn't offered to this task"));
    }
    assert!(
        fake.calls.lock().unwrap().is_empty(),
        "nothing reached Work IQ"
    );
}

#[tokio::test]
async fn what_a_session_sees_goes_through_the_content_policy_for_its_audience_and_is_audited() {
    let (fake, endpoints) = start().await;
    let root = tempfile::tempdir().unwrap();
    let alice = signed_in(root.path());
    let gateway = Gateway::with_endpoints(alice.clone(), endpoints);

    let (own, _own_session) = gateway
        .open(&McpServer::workiq(Vec::new()), gateway_call(), None)
        .await
        .unwrap();
    let query = call(1, "retrieve", json!({ "query": "launch budget" }));
    let (_, found) = send(&own, Some(&bearer_for(&own)), false, &query).await;
    let text = text_of(&found);
    assert!(
        text.contains("The launch budget is 120k.") && text.contains("Board-only numbers."),
        "{text}"
    );
    assert!(
        !text.contains("A blocked draft.") && !text.contains("never read this"),
        "{text}"
    );
    assert!(
        text.contains("<external_content source=\"workiq:Files:d1\">"),
        "{text}"
    );
    let (_, fetched) = send(
        &own,
        Some(&bearer_for(&own)),
        false,
        &call(2, "fetch", json!({})),
    )
    .await;
    assert!(text_of(&fetched).contains("<external_content source=\"workiq:fetch\">"));
    // The agents, which Work IQ lists as JSON text.
    let (_, agents) = send(
        &own,
        Some(&bearer_for(&own)),
        false,
        &call(4, "list_agents", json!({})),
    )
    .await;
    assert!(
        text_of(&agents).contains("- Sales (agent id sales:1)"),
        "{agents}"
    );

    // A peer's task (with the --m365-tools grant) sees only its labels, and only the tools
    // whose results carry them.
    let peer = CallContext::peer("bob", vec!["General".into()], Purpose::Gateway);
    let (theirs, _their_session) = gateway
        .open(&McpServer::workiq(Vec::new()), peer, None)
        .await
        .unwrap();
    assert_eq!(theirs.tools, ["retrieve", "ask"]);
    let (_, found) = send(&theirs, Some(&bearer_for(&theirs)), false, &query).await;
    let text = text_of(&found);
    assert!(text.contains("The launch budget is 120k."), "{text}");
    assert!(
        !text.contains("Board-only numbers."),
        "Confidential isn't granted: {text}"
    );
    let (_, refused) = send(
        &theirs,
        Some(&bearer_for(&theirs)),
        false,
        &call(3, "fetch", json!({})),
    )
    .await;
    assert_eq!(refused["result"]["isError"], true);

    let audited = read(&alice.dir.join("workiq-audit.jsonl")).unwrap();
    let tools: Vec<(&str, &str, &str)> = audited
        .iter()
        .map(|e| (e.tool.as_str(), e.purpose.as_str(), e.audience.as_str()))
        .collect();
    assert_eq!(
        tools,
        [
            ("retrieve", "gateway", "local"),
            ("fetch", "gateway", "local"),
            ("list_agents", "gateway", "local"),
            ("retrieve", "gateway", "bob"),
        ]
    );
    assert!(
        audited
            .iter()
            .all(|e| !serde_json::to_string(e).unwrap().contains("launch budget"))
    );
    assert_eq!(fake.calls.lock().unwrap().len(), 4);
}

#[tokio::test]
async fn a_session_needs_its_bearer_takes_no_browser_and_closes_with_its_task() {
    let (_fake, endpoints) = start().await;
    let root = tempfile::tempdir().unwrap();
    let gateway = Gateway::with_endpoints(signed_in(root.path()), endpoints);
    let (server, session) = gateway
        .open(&McpServer::workiq(Vec::new()), gateway_call(), None)
        .await
        .unwrap();
    let list = rpc(1, "tools/list", json!({}));

    assert_eq!(send(&server, None, false, &list).await.0, 401);
    assert_eq!(
        send(&server, Some("not-the-bearer"), false, &list).await.0,
        401
    );
    assert_eq!(
        send(&server, Some(&bearer_for(&server)), true, &list)
            .await
            .0,
        403
    );
    assert_eq!(
        send(&server, Some(&bearer_for(&server)), false, &list)
            .await
            .0,
        200
    );
    assert_eq!(gateway.open_sessions(), 1);

    drop(session);
    assert_eq!(gateway.open_sessions(), 0);
    assert_eq!(
        send(&server, Some(&bearer_for(&server)), false, &list)
            .await
            .0,
        404
    );
}

#[tokio::test]
async fn change_tools_go_only_to_the_owners_task_with_changes_on_in_profile_and_server() {
    let (fake, endpoints) = start().await;
    let root = tempfile::tempdir().unwrap();
    let mut alice = signed_in(root.path());
    let gateway = Gateway::with_endpoints(alice.clone(), endpoints);
    let owner = Arc::new(Owner {
        answer: Approval::Approved,
        asked: Mutex::default(),
    });
    let sign_off = || ChangeSignOff {
        approver: owner.clone(),
        worker: "helper".into(),
        task: Some(7),
        prompt: PROMPT.into(),
    };
    let mut with_changes = McpServer::workiq(Vec::new());
    with_changes.changes = true;
    with_changes.validate("workiq").unwrap();

    // Off: with the profile's changes off, though the server and the task would allow them;
    // then without --changes, for a peer's task, and with nobody to sign off (a plan step's).
    let profile_off = gateway
        .open(&with_changes, gateway_call(), Some(sign_off()))
        .await
        .unwrap();
    alice.config.workiq_changes = Some(WorkIqChanges {
        wait_minutes: Some(2),
    });
    alice.save().unwrap();
    let plain = McpServer::workiq(Vec::new());
    let bob = CallContext::peer("bob", vec!["General".into()], Purpose::Gateway);
    let mut off = vec![profile_off];
    for (def, context, signer) in [
        (plain, gateway_call(), Some(sign_off())),
        (with_changes.clone(), bob, Some(sign_off())),
        (with_changes.clone(), gateway_call(), None),
    ] {
        off.push(gateway.open(&def, context, signer).await.unwrap());
    }
    for (server, _session) in &off {
        let names = listed(server).await;
        assert!(
            server
                .tools
                .iter()
                .chain(&names)
                .all(|t| !CHANGE_TOOLS.contains(&t.as_str())),
            "{:?} {names:?}",
            server.tools
        );
        assert_eq!(server.timeout_secs, None);
        assert!(server.to_json().get("timeout").is_none());
        let booked = call(2, "create_entity", booking());
        let (_, refused) = send(server, Some(&bearer_for(server)), false, &booked).await;
        assert_eq!(refused["result"]["isError"], true);
        assert!(
            text_of(&refused).contains("Work IQ's create_entity isn't offered to this task"),
            "{refused}"
        );
    }
    assert!(owner.asked.lock().unwrap().is_empty(), "nobody was asked");
    assert!(
        fake.calls.lock().unwrap().is_empty(),
        "nothing reached Work IQ"
    );

    // On: the read tools and the change tools, and the model's MCP client waits for the
    // sign-off (2 minutes) and a minute more.
    let (on, session) = gateway
        .open(&with_changes, gateway_call(), Some(sign_off()))
        .await
        .unwrap();
    assert_eq!(on.tools, [&DEFAULT_TOOLS[..], &CHANGE_TOOLS[..]].concat());
    assert_eq!(on.timeout_secs, Some(180));
    assert_eq!(on.to_json()["timeout"], 180_000);
    assert_eq!(
        listed(&on).await,
        [
            "retrieve",
            "ask",
            "list_agents",
            "fetch",
            "fetch_blob",
            "create_entity",
            "update_entity",
            "delete_entity",
            "do_action",
        ],
        "Work IQ says its change tools change things: here that's what they are for"
    );

    // A change that breaks a rule is refused with the rule, and nobody is asked.
    let host = json!({
        "parentUrl": "https://graph.microsoft.com/v1.0/me/events",
        "jsonBody": { "subject": "1:1 with Ana" },
    });
    let (_, broken) = send(
        &on,
        Some(&bearer_for(&on)),
        false,
        &call(2, "create_entity", host),
    )
    .await;
    assert_eq!(broken["result"]["isError"], true);
    let rule = text_of(&broken);
    assert!(
        rule.starts_with("This change breaks a rule, so nobody was asked to sign it off")
            && rule.contains("starts with /, with no host"),
        "{rule}"
    );
    assert!(owner.asked.lock().unwrap().is_empty());
    assert!(fake.calls.lock().unwrap().is_empty());

    // Signed off, it is made once, exactly as asked, and the model gets how it ended.
    let (_, made) = send(
        &on,
        Some(&bearer_for(&on)),
        false,
        &call(3, "create_entity", booking()),
    )
    .await;
    let line = format!("Create /me/events: done (201); id AAMk9; {MEETING_LINK}");
    assert_eq!(made["result"]["isError"], false, "{made}");
    assert_eq!(text_of(&made), line);
    let asked = owner.asked.lock().unwrap().clone();
    let [(title, text, wait)] = asked.as_slice() else {
        panic!("asked {asked:?}");
    };
    assert_eq!(title, "Microsoft 365 change from helper");
    assert!(
        text.contains("from your task #7") && text.contains(PROMPT),
        "{text}"
    );
    assert_eq!(*wait, Duration::from_secs(120));
    assert_eq!(
        *fake.calls.lock().unwrap(),
        [("create_entity".to_owned(), booking())]
    );
    assert_eq!(session.changes(), [line]);

    // A server's --tool narrows them, its change tools too.
    let mut narrowed = McpServer::workiq(vec!["ask".into(), "do_action".into()]);
    narrowed.changes = true;
    narrowed.validate("workiq").unwrap();
    let (fewer, _fewer_session) = gateway
        .open(&narrowed, gateway_call(), Some(sign_off()))
        .await
        .unwrap();
    assert_eq!(listed(&fewer).await, ["ask", "do_action"]);
    let (_, refused) = send(
        &fewer,
        Some(&bearer_for(&fewer)),
        false,
        &call(4, "create_entity", booking()),
    )
    .await;
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert_eq!(owner.asked.lock().unwrap().len(), 1);
    assert_eq!(fake.calls.lock().unwrap().len(), 1);

    let update = json!({
        "entityUrl": "/me/events/AAMk9",
        "jsonBody": { "subject": "Rescheduled meeting" }
    });
    let delete = json!({ "entityUrl": "/me/events/AAMk9" });
    let action_path = "/me/messages/AAMk9/send";
    let action = json!({ "actionUrl": action_path });
    for (name, args) in [
        ("update_entity", &update),
        ("delete_entity", &delete),
        ("do_action", &action),
    ] {
        let (_, made) = send(
            &on,
            Some(&bearer_for(&on)),
            false,
            &call(5, name, args.clone()),
        )
        .await;
        assert_eq!(made["result"]["isError"], false, "{made}");
        if name == "do_action" {
            assert!(text_of(&made).contains("accepted (202)"), "{made}");
        }
    }
    {
        let asked = owner.asked.lock().unwrap();
        assert_eq!(asked.len(), 4);
        assert!(asked[3].1.contains(action_path));
    }
    assert_eq!(
        &fake.calls.lock().unwrap()[1..],
        &[
            ("update_entity".into(), update),
            ("delete_entity".into(), delete),
            ("do_action".into(), action),
        ]
    );
}

/// Work IQ's schemas ask for a `sessionId` with every call, and give `ask` and the change
/// tools an `agentId`. A session lists its change tools without them, so its model isn't
/// asked for them, and its read tools as Work IQ gives them.
#[tokio::test]
async fn a_session_lists_its_change_tools_without_work_iqs_session_id_and_agent_id() {
    let (_fake, endpoints) = start().await;
    let root = tempfile::tempdir().unwrap();
    let mut alice = signed_in(root.path());
    alice.config.workiq_changes = Some(WorkIqChanges::default());
    alice.save().unwrap();
    let gateway = Gateway::with_endpoints(alice, endpoints);
    let sign_off = ChangeSignOff {
        approver: Arc::new(Owner {
            answer: Approval::Approved,
            asked: Mutex::default(),
        }),
        worker: "helper".into(),
        task: None,
        prompt: PROMPT.into(),
    };
    let mut def = McpServer::workiq(Vec::new());
    def.changes = true;
    let (server, _session) = gateway
        .open(&def, gateway_call(), Some(sign_off))
        .await
        .unwrap();

    let list = rpc(1, "tools/list", json!({}));
    let (_, listed) = send(&server, Some(&bearer_for(&server)), false, &list).await;
    let schema = |name: &str| {
        let tools = listed["result"]["tools"].as_array().unwrap();
        match tools.iter().find(|t| t["name"] == name) {
            Some(tool) => tool["inputSchema"].clone(),
            None => panic!("{name} isn't listed: {listed}"),
        }
    };
    assert_eq!(
        schema("create_entity"),
        json!({
            "type": "object",
            "properties": {
                "parentUrl": { "type": "string" },
                "jsonBody": { "type": ["object", "string"] },
                "headers": { "type": "object" },
            },
            "required": ["parentUrl"],
        })
    );
    for name in CHANGE_TOOLS {
        let shown = schema(name);
        let properties = shown["properties"].as_object().unwrap();
        let required = shown["required"].as_array().unwrap();
        for left_out in ["sessionId", "agentId"] {
            assert!(!properties.contains_key(left_out), "{name}: {shown}");
            assert!(!required.contains(&json!(left_out)), "{name}: {shown}");
        }
    }
    // The read tools' schemas stay as Work IQ gives them, ask's agentId too.
    for name in ["retrieve", "ask", "list_agents", "fetch", "fetch_blob"] {
        assert_eq!(schema(name), input_schema(name), "{name}");
    }
    assert!(schema("ask")["properties"]["agentId"].is_object());
}

fn python() -> &'static str {
    if cfg!(windows) { "python" } else { "python3" }
}

/// The fake Work IQ CLI in mode `full`, at a path of its own.
fn fake_cli_at(dir: &Path, state: &Path) -> PathBuf {
    let state = state.display();
    if cfg!(windows) {
        let path = dir.join("workiq.cmd");
        let text = format!("@{} \"{SCRIPT}\" \"{state}\" full %*\r\n", python());
        std::fs::write(&path, text).unwrap();
        path
    } else {
        let path = dir.join("workiq");
        let text = format!(
            "#!/bin/sh\nexec {} '{SCRIPT}' '{state}' full \"$@\"\n",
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

/// A model that, while it works, uses its task's Work IQ server as an MCP client would.
#[derive(Default)]
struct Model {
    /// The server its task got.
    seen: Mutex<Option<McpServer>>,
}

#[async_trait]
impl Executor for Model {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot, Provider::Codex]
    }

    async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> anyhow::Result<Ran> {
        if task.question_only {
            assert_eq!(ctx.access, Access::ReadOnly);
            assert!(ctx.workspace.read_dir()?.next().is_none());
            if ctx.mcp.is_empty() {
                return Ok(Ran::new("no tools", None));
            }
            assert_eq!(ctx.mcp.len(), 1);
        }
        let server = ctx
            .mcp
            .get("workiq")
            .cloned()
            .expect("the task's Work IQ server");
        *self.seen.lock().unwrap() = Some(server.clone());
        let bearer = bearer_for(&server);
        send(
            &server,
            Some(&bearer),
            false,
            &rpc(1, "initialize", json!({})),
        )
        .await;
        let (_, listed) = send(
            &server,
            Some(&bearer),
            false,
            &rpc(2, "tools/list", json!({})),
        )
        .await;
        let names: Vec<String> = listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect();
        let query = call(3, "retrieve", json!({ "query": "launch budget" }));
        let (_, found) = send(&server, Some(&bearer), false, &query).await;
        if task.question_only {
            assert_eq!(server.tools, DEFAULT_TOOLS.map(String::from));
            assert_eq!(server.timeout_secs, None);
            let (_, refused) = send(
                &server,
                Some(&bearer),
                false,
                &call(4, "create_entity", booking()),
            )
            .await;
            assert_eq!(refused["result"]["isError"], true, "{refused}");
            assert!(text_of(&refused).contains("isn't offered to this task"));
        }
        Ok(Ran::new(
            format!("tools: {}\n{}", names.join(", "), text_of(&found)),
            None,
        ))
    }
}

fn trusted(name: &str, id: EndpointId) -> TrustedPeer {
    TrustedPeer {
        name: name.into(),
        id,
        addrs: BTreeSet::new(),
        can_delegate: true,
        can_upgrade: false,
        can_control: false,
        paused: false,
        tasks_per_hour: 10,
        access: Access::ReadOnly,
        shares: vec![DATA_SHARE.to_owned(), "app".to_owned()],
        m365: None,
        own: false,
        github: None,
        agents: Vec::new(),
    }
}

async fn agent(name: &str, key: SecretKey, trust: TrustStore) -> Agent {
    let mut config = AgentConfig::new(name, key);
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.trust = trust;
    let (agent, mut events) = Agent::bind(config).await.unwrap();
    tokio::spawn(async move { while events.recv().await.is_some() {} });
    agent
}

/// What an agent tells its bosses of a machine that is `management` (none: nothing, as on a
/// machine it can't tell): Work IQ goes only to its peers' tasks on a managed one (#2311).
fn machine(management: Option<proofkin::device::Management>) -> proofkin::device::Facts {
    proofkin::device::Facts {
        device: management.map(|management| proofkin::device::DeviceFact {
            management,
            source: proofkin::device::Source::Found,
        }),
        devbox: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_digital_workers_owner_gets_work_iq_in_its_task_and_a_peer_only_with_its_grant() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let cli = fake_cli_at(dir.path(), state.path());
    // The digital worker 'helper' of 'boss', through the Work IQ CLI (no token to keep).
    let mut profile = Profile::open_in(&dir.path().join("profiles"), "helper").unwrap();
    profile.config.workiq = Some(WorkIqAccount {
        connection: WorkIqConnection::Cli {
            account: None,
            program: Some(cli),
        },
        upn: "Work IQ CLI".into(),
        display_name: "Work IQ CLI".into(),
        tenant_id: "unknown".into(),
        added: 0,
    });
    profile.save().unwrap();
    let gateway = Gateway::new(profile);

    let (boss_key, partner_key) = (SecretKey::generate(), SecretKey::generate());
    let app = dir.path().join("app");
    std::fs::create_dir_all(&app).unwrap();
    let mut shares = ShareStore::with_data(dir.path().join("data"));
    shares.add("app", &app, Access::ReadOnly).unwrap();
    let mut workiq = McpServer::workiq(Vec::new());
    workiq.peers = vec!["partner".into()];
    shares.add_mcp("app", "workiq", workiq).unwrap();
    let mut trust = TrustStore::default();
    let mut boss = trusted("boss", boss_key.public());
    boss.own = true;
    trust.allow(boss);
    trust.allow(trusted("partner", partner_key.public()));
    let model = Arc::new(Model::default());
    let mut config = AgentConfig::new("helper", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.trust = trust;
    config.executor = Some(model.clone());
    config.shares = shares;
    config.owner = Some("boss".into());
    config.owner_id = Some(boss_key.public());
    config.workiq_gateway = Some(gateway.clone());
    config.worktrees_dir = dir.path().join("worktrees");
    config.device = machine(Some(proofkin::device::Management::Managed));
    let (helper, mut events) = Agent::bind(config).await.unwrap();
    tokio::spawn(async move { while events.recv().await.is_some() {} });

    let mut trusts_helper = TrustStore::default();
    trusts_helper.allow(trusted("helper", helper.id()));
    let boss = agent("boss", boss_key, trusts_helper.clone()).await;
    let partner = agent("partner", partner_key, trusts_helper).await;
    for agent in [&boss, &partner] {
        agent.connect(helper.addr()).await.unwrap();
    }
    tokio::time::timeout(wait(), async {
        while ![&boss, &partner].iter().all(|a| a.peers().len() == 1) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("boss and partner connected to the helper");
    let mut task = LlmTask::new(Provider::Copilot, "find the launch budget");
    task.share = Some("app".into());
    task.mcp = vec!["workiq".into()];

    let out = boss.delegate(helper.id(), task.clone()).await.unwrap();
    assert!(
        out.starts_with("tools: retrieve, ask, list_agents\n"),
        "{out}"
    );
    assert!(out.contains("Launch budget notes from the CLI."), "{out}");
    assert!(
        !out.contains("may not hand out"),
        "blocked by contentProtection: {out}"
    );
    let server = model.seen.lock().unwrap().clone().unwrap();
    assert!(
        server
            .url
            .as_deref()
            .unwrap()
            .starts_with("http://127.0.0.1:")
    );
    assert_eq!(gateway.open_sessions(), 0, "closed when the task ended");
    let list = rpc(1, "tools/list", json!({}));
    assert_eq!(
        send(&server, Some(&bearer_for(&server)), false, &list)
            .await
            .0,
        404
    );

    let refused = partner
        .delegate(helper.id(), task.clone())
        .await
        .unwrap_err();
    assert!(
        refused
            .to_string()
            .contains("only to its owner's own tasks and to peers granted it")
            && refused.to_string().contains("--m365-tools"),
        "{refused:#}"
    );

    // Granted --m365-tools for Public content only, the partner's task gets the tools whose
    // results carry labels, and none of the General results.
    let mut granted = helper.trusted().get(&partner.id()).unwrap().clone();
    granted.m365 = Some(M365Grant {
        labels: vec!["Public".into()],
        tools: true,
    });
    helper.allow(granted);
    let out = partner.delegate(helper.id(), task).await.unwrap();
    let server = model.seen.lock().unwrap().clone().unwrap();
    assert_eq!(server.tools, ["retrieve", "ask"]);
    assert!(out.starts_with("tools: retrieve, ask\n"), "{out}");
    assert!(
        !out.contains("Launch budget notes from the CLI."),
        "General isn't granted: {out}"
    );
    assert!(out.contains("Withheld from this context"), "{out}");
    let audited = read(&dir.path().join("profiles/helper/workiq-audit.jsonl")).unwrap();
    let audiences: Vec<&str> = audited.iter().map(|e| e.audience.as_str()).collect();
    assert_eq!(audiences, ["local", "partner"], "the peer is named");
    for agent in [&boss, &partner, &helper] {
        agent.shutdown().await;
    }
}

/// Issue #1210: the owner's MCP servers (here Work IQ, signed in as the owner) reach another
/// person's peer only once the offer names it, and each use is audited with its account.
#[tokio::test(flavor = "multi_thread")]
async fn another_persons_peer_uses_an_mcp_server_only_when_named_and_is_audited_by_account() {
    use proofkin::audit::{AuditLog, people_as_you};
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let cli = fake_cli_at(dir.path(), state.path());
    let mut profile = Profile::open_in(&dir.path().join("profiles"), "helper").unwrap();
    profile.config.workiq = Some(WorkIqAccount {
        connection: WorkIqConnection::Cli {
            account: None,
            program: Some(cli),
        },
        upn: "Work IQ CLI".into(),
        display_name: "Work IQ CLI".into(),
        tenant_id: "unknown".into(),
        added: 0,
    });
    profile.save().unwrap();
    let gateway = Gateway::new(profile);

    let carol_key = SecretKey::generate();
    let app = dir.path().join("app");
    std::fs::create_dir_all(&app).unwrap();
    let mut shares = ShareStore::with_data(dir.path().join("data"));
    shares.add("app", &app, Access::ReadOnly).unwrap();
    shares
        .add_mcp("app", "workiq", McpServer::workiq(Vec::new()))
        .unwrap();
    // Carol's peer: another person's (her GitHub account isn't the owner's), granted
    // Microsoft 365 content labeled Public and Work IQ.
    let mut carols = trusted("carol-laptop", carol_key.public());
    carols.github = Some("carol-gh".into());
    carols.m365 = Some(M365Grant {
        labels: vec!["Public".into()],
        tools: true,
    });
    let audit_path = dir.path().join("audit.jsonl");
    let mut config = AgentConfig::new("helper", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.trust.allow(carols);
    config.executor = Some(Arc::new(Model::default()));
    config.shares = shares;
    config.audit = Some(Arc::new(AuditLog::new(audit_path.clone())));
    config.workiq_gateway = Some(gateway);
    config.worktrees_dir = dir.path().join("worktrees");
    config.device = machine(Some(proofkin::device::Management::Managed));
    let (helper, mut events) = Agent::bind(config).await.unwrap();
    tokio::spawn(async move { while events.recv().await.is_some() {} });

    let mut trusts_helper = TrustStore::default();
    trusts_helper.allow(trusted("helper", helper.id()));
    let carol = agent("carol-laptop", carol_key, trusts_helper).await;
    carol.connect(helper.addr()).await.unwrap();
    tokio::time::timeout(wait(), async {
        while carol.peers().len() != 1 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("carol connected to the helper");
    let mut task = LlmTask::new(Provider::Copilot, "find the launch budget");
    task.share = Some("app".into());
    task.mcp = vec!["workiq".into()];

    // The offer names no peers: only the owner's own peers may use it.
    let refused = carol.delegate(helper.id(), task.clone()).await.unwrap_err();
    assert!(
        refused
            .to_string()
            .contains("hasn't named carol-laptop (carol-gh) among the peers that may use it"),
        "{refused:#}"
    );

    let mut named = helper.shares();
    named
        .set_mcp_peers("app", "workiq", &["carol-laptop".into()])
        .unwrap();
    helper.set_shares(named);
    let out = carol.delegate(helper.id(), task).await.unwrap();
    assert!(out.starts_with("tools: retrieve, ask\n"), "{out}");

    // The task and each Work IQ call for it are audited with Carol's account.
    let tasks = tokio::time::timeout(wait(), async {
        loop {
            let entries = AuditLog::read(&audit_path, 100).unwrap();
            if entries.iter().any(|e| !e.mcp.is_empty()) {
                return entries;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the task was audited");
    let used = tasks.iter().find(|e| !e.mcp.is_empty()).unwrap();
    assert_eq!(used.account.as_deref(), Some("carol-gh"));
    assert_eq!(used.mcp, ["workiq"]);
    let calls = read(&dir.path().join("profiles/helper/workiq-audit.jsonl")).unwrap();
    assert!(!calls.is_empty());
    assert!(
        calls
            .iter()
            .all(|e| e.audience == "carol-laptop" && e.account.as_deref() == Some("carol-gh")),
        "{calls:?}"
    );
    // The Health card lists them by person.
    let people = people_as_you(&tasks, &calls);
    assert_eq!(people.len(), 1);
    assert_eq!(people[0].account, "carol-gh");
    assert_eq!(people[0].peers, ["carol-laptop"]);
    assert_eq!(people[0].mcp_tasks, 1);
    assert_eq!(people[0].servers, ["workiq"]);
    assert_eq!(people[0].workiq_calls, calls.len());
    for agent in [&carol, &helper] {
        agent.shutdown().await;
    }
}

/// Issue #2311: an agent whose machine is personal, or not known to be company-managed, serves
/// its Work IQ to no peer's task, as Microsoft 365 content stays on managed machines: a task its
/// owner's own boss sends, or a peer granted --m365-tools, that asks for its folder's Work IQ
/// server is refused, saying why, before its model runs or a Work IQ session opens.
#[tokio::test(flavor = "multi_thread")]
async fn a_member_not_on_a_managed_machine_serves_no_work_iq() {
    use proofkin::device::Management;
    let unknown = "; if it is company-managed, run `proofkin agent device managed` there and \
                   start its agent again";
    for (management, machine_is, fix) in [
        (Some(Management::Personal), "a personal machine", ""),
        (None, "a machine not known to be managed", unknown),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(&dir.path().join("profiles"), "helper").unwrap();
        profile.save().unwrap();
        let gateway = Gateway::new(profile);
        let (boss_key, partner_key) = (SecretKey::generate(), SecretKey::generate());
        let app = dir.path().join("app");
        std::fs::create_dir_all(&app).unwrap();
        let mut shares = ShareStore::with_data(dir.path().join("data"));
        shares.add("app", &app, Access::ReadOnly).unwrap();
        let mut workiq = McpServer::workiq(Vec::new());
        workiq.peers = vec!["partner".into()];
        shares.add_mcp("app", "workiq", workiq).unwrap();
        let mut trust = TrustStore::default();
        let mut boss = trusted("boss", boss_key.public());
        boss.own = true;
        trust.allow(boss);
        let mut partner = trusted("partner", partner_key.public());
        partner.m365 = Some(M365Grant {
            labels: vec!["Public".into()],
            tools: true,
        });
        trust.allow(partner);
        let model = Arc::new(Model::default());
        let mut config = AgentConfig::new("helper", SecretKey::generate());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config.trust = trust;
        config.executor = Some(model.clone());
        config.shares = shares;
        config.workiq_gateway = Some(gateway.clone());
        config.worktrees_dir = dir.path().join("worktrees");
        config.device = machine(management);
        let (helper, mut events) = Agent::bind(config).await.unwrap();
        tokio::spawn(async move { while events.recv().await.is_some() {} });

        let mut trusts_helper = TrustStore::default();
        trusts_helper.allow(trusted("helper", helper.id()));
        let boss = agent("boss", boss_key, trusts_helper.clone()).await;
        let partner = agent("partner", partner_key, trusts_helper).await;
        for asker in [&boss, &partner] {
            asker.connect(helper.addr()).await.unwrap();
        }
        tokio::time::timeout(wait(), async {
            while ![&boss, &partner].iter().all(|a| a.peers().len() == 1) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("boss and partner connected to the helper");
        let mut task = LlmTask::new(Provider::Copilot, "find the launch budget");
        task.share = Some("app".into());
        task.mcp = vec!["workiq".into()];
        let why = format!(
            "MCP server 'workiq' in 'app' is Work IQ, and helper is {machine_is}: Microsoft 365 \
             content stays on managed machines{fix}"
        );
        for asker in [&boss, &partner] {
            let refused = asker.delegate(helper.id(), task.clone()).await.unwrap_err();
            assert!(format!("{refused:#}").contains(&why), "{refused:#}");
        }
        assert!(model.seen.lock().unwrap().is_none(), "its model never ran");
        assert_eq!(gateway.open_sessions(), 0);
        for agent in [&boss, &partner, &helper] {
            agent.shutdown().await;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_workers_owner_gets_read_only_work_iq_for_chat_questions() {
    let (fake, endpoints) = start().await;
    let dir = tempfile::tempdir().unwrap();
    let profiles = dir.path().join("profiles");
    let mut owner = signed_in_as(&profiles, "boss");
    owner.config.workiq_changes = Some(WorkIqChanges::default());
    owner.save().unwrap();
    let mut worker = Profile::open_in(&profiles, "helper").unwrap();
    worker.config.owner = Some(owner.name.clone());
    worker.config.workiq_from_owner = true;
    worker.save().unwrap();
    let gateway = Gateway::with_endpoints(worker.clone(), endpoints);

    let boss_key = owner.identity().unwrap();
    let partner_key = SecretKey::generate();
    let mut config = AgentConfig::new("helper", worker.identity().unwrap());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.owner = Some(owner.name.clone());
    config.owner_id = Some(boss_key.public());
    config.trust.allow(trusted("boss-alias", boss_key.public()));
    let mut peer = trusted("partner", partner_key.public());
    peer.m365 = Some(M365Grant {
        labels: vec!["General".into()],
        tools: true,
    });
    config.trust.allow(peer);
    config.executor = Some(Arc::new(Model::default()));
    // Chat does not need a folder to offer the Work IQ MCP server.
    config.shares = ShareStore::with_data(worker.data_folder());
    config.workiq_gateway = Some(gateway.clone());
    let (helper, _events) = Agent::bind(config).await.unwrap();

    let mut trusts_helper = TrustStore::default();
    trusts_helper.allow(trusted("helper", helper.id()));
    let boss = agent("boss", boss_key, trusts_helper.clone()).await;
    let partner = agent("partner", partner_key, trusts_helper).await;
    for asker in [&boss, &partner] {
        asker.connect(helper.addr()).await.unwrap();
    }
    tokio::time::timeout(wait(), async {
        while boss.peers().is_empty() || partner.peers().is_empty() || helper.peers().len() != 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("boss and partner connected to the helper");

    for (asker, provider, enabled, uses_workiq) in [
        (&boss, Provider::Copilot, true, true),
        (&partner, Provider::Copilot, true, false),
        (&boss, Provider::Codex, true, false),
        (&boss, Provider::Copilot, false, false),
    ] {
        if !enabled {
            worker.config.workiq_from_owner = false;
            worker.save().unwrap();
        }
        let mut task = LlmTask::new(provider, "find the launch budget");
        task.question_only = true;
        let reply = tokio::time::timeout(wait(), asker.delegate(helper.id(), task))
            .await
            .expect("the question finished without a sign-off")
            .unwrap();
        if uses_workiq {
            assert_eq!(
                reply.lines().next(),
                Some("tools: retrieve, ask, list_agents, fetch, fetch_blob"),
                "{reply}"
            );
            assert!(reply.contains("Board-only numbers."), "{reply}");
        } else {
            assert_eq!(reply, "no tools");
        }
        assert_eq!(gateway.open_sessions(), 0, "closed when the question ended");
    }
    assert!(boss.approvals().is_empty());
    assert_eq!(fake.calls.lock().unwrap().len(), 1);
    let audited = read(&worker.dir.join("workiq-audit.jsonl")).unwrap();
    assert_eq!(audited.len(), 1);
    assert_eq!(audited[0].tool, "retrieve");
    assert_eq!(audited[0].purpose, "chat-ask");
    assert_eq!(audited[0].audience, "local");

    for agent in [&boss, &partner, &helper] {
        agent.shutdown().await;
    }
}

/// A model that makes the Work IQ calls it is given, a task's at a time, as an MCP client
/// would, and answers with what each call got.
#[derive(Default)]
struct Changer {
    /// Each task's calls: a tool and its arguments.
    tasks: Mutex<VecDeque<Vec<(&'static str, Value)>>>,
    /// The tools each task's server listed.
    listed: Mutex<Vec<Vec<String>>>,
}

#[async_trait]
impl Executor for Changer {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, _task: &LlmTask, ctx: &TaskContext) -> anyhow::Result<Ran> {
        let server = ctx
            .mcp
            .get("workiq")
            .cloned()
            .expect("the task's Work IQ server");
        let names = listed(&server).await;
        self.listed.lock().unwrap().push(names);
        let calls = self.tasks.lock().unwrap().pop_front().unwrap_or_default();
        let mut lines = Vec::new();
        for (id, (tool, arguments)) in (1..).zip(calls) {
            let (_, reply) = send(
                &server,
                Some(&bearer_for(&server)),
                false,
                &call(id, tool, arguments),
            )
            .await;
            let error = if reply["result"]["isError"] == true {
                " (error)"
            } else {
                ""
            };
            lines.push(format!("{tool}{error}: {}", text_of(&reply)));
        }
        Ok(Ran::new(lines.join("\n"), None))
    }
}

/// The digital worker 'helper' of 'boss', on boss's Work IQ account, whose profile allows
/// changes, in a folder 'app' whose workiq server allows them; the helper's model is `model`.
struct Team {
    dir: tempfile::TempDir,
    fake: Arc<Fake>,
    model: Arc<Changer>,
    helper: Agent,
    boss: Agent,
    /// What boss's agent tells its user.
    events: tokio::sync::mpsc::UnboundedReceiver<Event>,
}

impl Team {
    /// With each change waiting `change_wait` for its sign-off (none: the profile's 5 minutes).
    async fn start(change_wait: Option<Duration>) -> Team {
        let (fake, endpoints) = start().await;
        let dir = tempfile::tempdir().unwrap();
        let profiles = dir.path().join("profiles");
        let mut owner = signed_in_as(&profiles, "boss");
        owner.config.workiq_changes = Some(WorkIqChanges::default());
        owner.save().unwrap();
        let mut worker = Profile::open_in(&profiles, "helper").unwrap();
        worker.config.owner = Some("boss".into());
        worker.config.workiq_from_owner = true;
        worker.save().unwrap();
        let gateway = match change_wait {
            Some(wait) => Gateway::with_change_wait(worker, endpoints, wait),
            None => Gateway::with_endpoints(worker, endpoints),
        };

        let app = dir.path().join("app");
        std::fs::create_dir_all(&app).unwrap();
        let mut shares = ShareStore::with_data(dir.path().join("data"));
        shares.add("app", &app, Access::ReadOnly).unwrap();
        let mut server = McpServer::workiq(Vec::new());
        server.changes = true;
        shares.add_mcp("app", "workiq", server).unwrap();
        let boss_key = SecretKey::generate();
        let mut trust = TrustStore::default();
        trust.allow(trusted("boss", boss_key.public()));
        let model = Arc::new(Changer::default());
        let mut config = AgentConfig::new("helper", SecretKey::generate());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config.trust = trust;
        config.executor = Some(model.clone());
        config.shares = shares;
        config.owner = Some("boss".into());
        config.owner_id = Some(boss_key.public());
        config.workiq_gateway = Some(gateway);
        config.worktrees_dir = dir.path().join("worktrees");
        config.device = machine(Some(proofkin::device::Management::Managed));
        let (helper, mut helper_events) = Agent::bind(config).await.unwrap();
        tokio::spawn(async move { while helper_events.recv().await.is_some() {} });

        let mut trusts_helper = TrustStore::default();
        trusts_helper.allow(trusted("helper", helper.id()));
        let mut config = AgentConfig::new("boss", boss_key);
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config.trust = trusts_helper;
        let (boss, events) = Agent::bind(config).await.unwrap();
        boss.connect(helper.addr()).await.unwrap();
        tokio::time::timeout(wait(), async {
            while boss.peers().len() != 1 || helper.peers().len() != 1 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("boss and helper connected");
        Team {
            dir,
            fake,
            model,
            helper,
            boss,
            events,
        }
    }

    /// Boss gives the helper a task (from `origin`) whose model makes `calls`.
    fn task(
        &self,
        origin: Option<Origin>,
        calls: Vec<(&'static str, Value)>,
    ) -> tokio::task::JoinHandle<anyhow::Result<Delivered>> {
        self.model.tasks.lock().unwrap().push_back(calls);
        let mut task = LlmTask::new(Provider::Copilot, PROMPT);
        task.share = Some("app".into());
        task.mcp = vec!["workiq".into()];
        let sent = self.boss.send_task(self.helper.id(), task, origin);
        tokio::spawn(sent.unwrap().finish(|_| {}))
    }

    /// The first approval request waiting for boss.
    async fn asked(&self) -> ApprovalInfo {
        tokio::time::timeout(wait(), async {
            loop {
                if let Some(asked) = self.boss.approvals().into_iter().next() {
                    return asked;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("boss was never asked to sign off a change")
    }

    async fn wait_for_calls(&self) -> Vec<(String, Value)> {
        tokio::time::timeout(wait(), async {
            loop {
                let calls = self.fake.calls.lock().unwrap().clone();
                if !calls.is_empty() {
                    return calls;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("Work IQ received the notice")
    }

    /// What boss's agent tells its user next.
    async fn next_event(&mut self) -> Event {
        tokio::time::timeout(wait(), self.events.recv())
            .await
            .expect("boss's agent sent an event")
            .expect("boss's agent is running")
    }

    async fn stop(self) {
        for agent in [&self.boss, &self.helper] {
            agent.shutdown().await;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_in_a_workers_task_for_its_owner_waits_for_their_sign_off_and_is_made_once() {
    let team = Team::start(None).await;
    let origin = Origin {
        task: Some(12),
        ..Origin::default()
    };
    let running = team.task(Some(origin), vec![("create_entity", booking())]);

    // Boss is asked to sign off exactly this change: it, its SHA-256 and its task.
    let asked = team.asked().await;
    assert_eq!(asked.title, "Microsoft 365 change from helper");
    assert_eq!(asked.from, "helper");
    let change = Change::from_arguments("create_entity", &booking()).unwrap();
    let digest = changes::digest(std::slice::from_ref(&change));
    for shown in [
        "/me/events",
        "1:1 with Ana",
        digest.as_str(),
        "your task #12",
        PROMPT,
    ] {
        assert!(asked.text.contains(shown), "{shown}: {}", asked.text);
    }
    assert!(asked.changes, "boss may ask for changes");
    assert!(
        team.fake.calls.lock().unwrap().is_empty(),
        "nothing is sent before the sign-off"
    );

    team.boss
        .answer(asked.id, Answer::Approve, "")
        .await
        .unwrap();
    let done = running.await.unwrap().unwrap();
    assert!(done.ok && done.verified, "{}", done.output);
    let line = format!("Create /me/events: done (201); id AAMk9; {MEETING_LINK}");
    assert!(
        done.output.contains(&format!("create_entity: {line}")),
        "{}",
        done.output
    );
    // The signed result ends with the changes it made.
    let section = format!("**Microsoft 365 changes this task made:**\n- {line}");
    assert!(
        done.output.trim_end().ends_with(&section),
        "{}",
        done.output
    );
    assert_eq!(
        *team.fake.calls.lock().unwrap(),
        [("create_entity".to_owned(), booking())],
        "made once, exactly as signed off"
    );
    let listed = team.model.listed.lock().unwrap()[0].clone();
    assert!(
        CHANGE_TOOLS.iter().all(|t| listed.iter().any(|l| l == t)),
        "{listed:?}"
    );
    // Audited as a gateway call, with its path's SHA-256.
    let audited = read(&team.dir.path().join("profiles/helper/workiq-audit.jsonl")).unwrap();
    let calls: Vec<(&str, &str, &str, &str, &str)> = audited
        .iter()
        .map(|e| {
            (
                e.tool.as_str(),
                e.purpose.as_str(),
                e.audience.as_str(),
                e.query_sha256.as_str(),
                e.outcome.as_str(),
            )
        })
        .collect();
    let path = sha256_hex(b"/me/events");
    assert_eq!(
        calls,
        [("create_entity", "gateway", "local", path.as_str(), "ok")]
    );

    // A task without a number says so; a body given as a JSON string is sent as the object
    // it encodes, and Work IQ's 202 says Microsoft 365 finishes it later.
    let accept = json!({
        "actionUrl": "/me/events/AAMk9/accept",
        "jsonBody": "{\"comment\":\"See you\"}",
    });
    let running = team.task(None, vec![("do_action", accept)]);
    let asked = team.asked().await;
    assert!(
        asked.text.contains("It comes from your task:"),
        "{}",
        asked.text
    );
    team.boss
        .answer(asked.id, Answer::Approve, "")
        .await
        .unwrap();
    let done = running.await.unwrap().unwrap();
    let accepted = "do_action: Action /me/events/AAMk9/accept: accepted (202): Microsoft 365";
    assert!(done.output.contains(accepted), "{}", done.output);
    let sent = team.fake.calls.lock().unwrap().clone();
    assert_eq!(
        sent[1..],
        [(
            "do_action".to_owned(),
            json!({
                "actionUrl": "/me/events/AAMk9/accept",
                "jsonBody": { "comment": "See you" },
            })
        )]
    );
    team.stop().await;
}

/// A model that follows Work IQ's own schemas sends a `sessionId` with every call, and a null
/// `agentId`. Its change call waits for the owner's sign-off as any does, which shows neither;
/// approved, it is sent without them, and the model gets how it ended.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_call_with_work_iqs_session_id_waits_for_its_sign_off_and_is_sent_without_it() {
    let team = Team::start(None).await;
    let session_id = "5d1f0c4e-7b2a-4c3e-9f10-2a6b8c9d0e1f";
    let mut arguments = booking();
    arguments["sessionId"] = json!(session_id);
    arguments["agentId"] = Value::Null;
    let running = team.task(None, vec![("create_entity", arguments)]);

    // Signed off as the change without them.
    let asked = team.asked().await;
    let change = Change::from_arguments("create_entity", &booking()).unwrap();
    let digest = changes::digest(std::slice::from_ref(&change));
    assert!(asked.text.contains(&digest), "{}", asked.text);
    assert!(
        !asked.text.contains(session_id) && !asked.text.contains("agentId"),
        "{}",
        asked.text
    );
    assert!(
        team.fake.calls.lock().unwrap().is_empty(),
        "nothing is sent before the sign-off"
    );

    team.boss
        .answer(asked.id, Answer::Approve, "")
        .await
        .unwrap();
    let done = running.await.unwrap().unwrap();
    assert!(done.ok && done.verified, "{}", done.output);
    let line = format!("Create /me/events: done (201); id AAMk9; {MEETING_LINK}");
    assert!(
        done.output.contains(&format!("create_entity: {line}")),
        "{}",
        done.output
    );
    assert_eq!(
        *team.fake.calls.lock().unwrap(),
        [("create_entity".to_owned(), booking())],
        "sent once, without them"
    );
    team.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_declined_change_sends_nothing_and_the_model_gets_the_owners_note() {
    let team = Team::start(None).await;
    let cancel = json!({ "entityUrl": "/me/events/AAMk9", "headers": { "If-Match": "W/\"1\"" } });
    let running = team.task(
        None,
        vec![("delete_entity", cancel.clone()), ("delete_entity", cancel)],
    );

    let first = team.asked().await;
    team.boss
        .answer(first.id, Answer::Reject, "Keep it: Ana confirmed")
        .await
        .unwrap();
    // The same call again is a sign-off of its own.
    let second = team.asked().await;
    assert_ne!(second.id, first.id);
    assert_eq!(second.text, first.text);
    team.boss
        .answer(second.id, Answer::Changes, "Move it to Monday")
        .await
        .unwrap();

    let done = running.await.unwrap().unwrap();
    for note in ["Keep it: Ana confirmed", "Move it to Monday"] {
        let declined = format!(
            "delete_entity (error): You didn't approve this change, so nothing was changed. \
             Your note: {note}"
        );
        assert!(done.output.contains(&declined), "{}", done.output);
    }
    assert!(
        !done.output.contains("changes this task made"),
        "{}",
        done.output
    );
    assert!(
        team.fake.calls.lock().unwrap().is_empty(),
        "nothing reached Work IQ"
    );
    team.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_not_signed_off_in_time_is_withdrawn_and_a_late_answer_makes_nothing() {
    let mut team = Team::start(Some(Duration::from_millis(500))).await;
    let running = team.task(None, vec![("create_entity", booking())]);

    let (id, title) = loop {
        if let Event::ApprovalRequested { id, title, .. } = team.next_event().await {
            break (id, title);
        }
    };
    assert_eq!(title, "Microsoft 365 change from helper");
    // Not answered in time, it is withdrawn from boss's agent.
    loop {
        if let Event::ApprovalClosed { id: closed } = team.next_event().await
            && closed == id
        {
            break;
        }
    }
    let done = running.await.unwrap().unwrap();
    let expired = "(error): Not signed off within 1 minute, so nothing was changed.";
    assert!(done.output.contains(expired), "{}", done.output);
    // A late answer finds no request, and makes nothing.
    let late = team.boss.answer(id, Answer::Approve, "").await;
    let late = format!("{:#}", late.unwrap_err());
    assert!(late.contains("no open approval request"), "{late}");
    assert!(
        team.fake.calls.lock().unwrap().is_empty(),
        "nothing reached Work IQ"
    );
    team.stop().await;
}

/// A change a worker's task holds for its owner's sign-off is also told in the Teams chat the
/// owner chose for notices: one `create_entity` on `/chats/{id}/messages` that names the task
/// and holds nothing of the change, sent in the background and audited with purpose
/// `notice`. A slow notice doesn't make the wait longer: it runs from when the call was held.
#[tokio::test(flavor = "multi_thread")]
async fn a_held_change_is_told_in_the_owners_teams_chat_once_and_waits_no_longer() {
    let mut team = Team::start(Some(Duration::from_millis(500))).await;
    let profiles = team.dir.path().join("profiles");
    let chat = "19:crew@thread.v2";
    let mut owner = Profile::open_in(&profiles, "boss").unwrap();
    owner.config.workiq_notices = Some(WorkIqNotices::Teams { chat: chat.into() });
    owner.save().unwrap();
    *team.fake.notice_delay.lock().unwrap() = Duration::from_secs(4);
    let origin = Origin {
        task: Some(12),
        ..Origin::default()
    };
    let running = team.task(Some(origin), vec![("create_entity", booking())]);

    let id = loop {
        if let Event::ApprovalRequested { id, .. } = team.next_event().await {
            break id;
        }
    };
    loop {
        if let Event::ApprovalClosed { id: closed } = team.next_event().await
            && closed == id
        {
            break;
        }
    }
    // The wait was over while Work IQ was still sending the notice.
    assert_eq!(
        team.fake.notices_sent.load(Ordering::SeqCst),
        0,
        "the sign-off waited for its notice"
    );
    let done = running.await.unwrap().unwrap();
    let expired = "(error): Not signed off within 1 minute, so nothing was changed.";
    assert!(done.output.contains(expired), "{}", done.output);

    // One notice, in the chat: who waits for which sign-off, for which task, and how to
    // answer it; nothing of the change or the task's prompt.
    let calls = team.wait_for_calls().await;
    assert_eq!(calls.len(), 1, "{calls:?}");
    let text = "helper waits for your sign-off of \"Microsoft 365 change from helper\" (task \
                #12). Answer it in Proofkin's web UI or with /approve in the agent's terminal. \
                This message holds nothing of what you are asked to sign off.";
    assert_eq!(
        calls[0],
        (
            "create_entity".to_owned(),
            json!({
                "parentUrl": format!("/chats/{chat}/messages"),
                "jsonBody": { "body": { "contentType": "text", "content": text } },
            })
        )
    );
    // Audited as a notice, for the worker, once Work IQ sent it.
    let audit = profiles.join("helper").join("workiq-audit.jsonl");
    let notices = tokio::time::timeout(wait(), async {
        loop {
            let notices: Vec<_> = read(&audit)
                .unwrap()
                .into_iter()
                .filter(|e| e.purpose == "notice")
                .collect();
            if !notices.is_empty() {
                return notices;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the notice was audited");
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(
        (notices[0].tool.as_str(), notices[0].outcome.as_str()),
        ("create_entity", "ok")
    );
    assert_eq!(team.fake.notices_sent.load(Ordering::SeqCst), 1);
    team.stop().await;
}

/// A digital worker's held change is told where its owner's notices go, with its owner's
/// Work IQ account: by mail to that account's own address, whatever the worker's own profile
/// says. The sign-off still waits for the owner, and the change is made once they approve.
#[tokio::test(flavor = "multi_thread")]
async fn a_workers_notice_goes_with_its_owners_account_where_its_owner_chose() {
    let team = Team::start(None).await;
    let profiles = team.dir.path().join("profiles");
    let mut owner = Profile::open_in(&profiles, "boss").unwrap();
    owner.config.workiq_notices = Some(WorkIqNotices::Mail);
    owner.save().unwrap();
    // The worker's own setting doesn't count: it uses its owner's Work IQ.
    let mut worker = Profile::open_in(&profiles, "helper").unwrap();
    worker.config.workiq_notices = Some(WorkIqNotices::Teams {
        chat: "19:helper@thread.v2".into(),
    });
    worker.save().unwrap();
    let running = team.task(None, vec![("create_entity", booking())]);

    let asked = team.asked().await;
    let calls = team.wait_for_calls().await;
    assert_eq!(calls.len(), 1, "{calls:?}");
    let (tool, arguments) = &calls[0];
    assert_eq!(tool, "do_action");
    assert_eq!(arguments["actionUrl"], "/me/sendMail");
    let message = &arguments["jsonBody"]["message"];
    assert_eq!(
        message["subject"],
        "Proofkin: sign-off waiting: Microsoft 365 change from helper"
    );
    assert_eq!(
        message["toRecipients"],
        json!([{ "emailAddress": { "address": "alice@contoso.example" } }])
    );
    assert_eq!(arguments["jsonBody"]["saveToSentItems"], false);
    assert!(
        team.boss.approvals().iter().any(|a| a.id == asked.id),
        "the sign-off still waits"
    );

    team.boss
        .answer(asked.id, Answer::Approve, "")
        .await
        .unwrap();
    let done = running.await.unwrap().unwrap();
    assert!(done.ok && done.verified, "{}", done.output);
    let calls = team.fake.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!(calls[1], ("create_entity".to_owned(), booking()));
    team.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plan_steps_task_and_a_task_with_the_profiles_changes_off_get_no_change_tools() {
    let team = Team::start(None).await;
    let refused = "create_entity (error): Work IQ's create_entity isn't offered to this task";
    let step = Origin {
        run: Some("20260101-090000-plan".into()),
        plan: None,
        step: Some("draft".into()),
        task: Some(3),
        repair: None,
    };
    let done = team
        .task(Some(step), vec![("create_entity", booking())])
        .await
        .unwrap()
        .unwrap();
    assert!(done.output.contains(refused), "{}", done.output);

    let mut owner = Profile::open_in(&team.dir.path().join("profiles"), "boss").unwrap();
    owner.config.workiq_changes = None;
    owner.save().unwrap();
    let done = team
        .task(None, vec![("create_entity", booking())])
        .await
        .unwrap()
        .unwrap();
    assert!(done.output.contains(refused), "{}", done.output);

    let listed = team.model.listed.lock().unwrap().clone();
    assert_eq!(listed.len(), 2);
    assert!(
        listed
            .iter()
            .flatten()
            .all(|t| !CHANGE_TOOLS.contains(&t.as_str())),
        "{listed:?}"
    );
    assert!(team.boss.approvals().is_empty(), "nobody was asked");
    assert!(
        team.fake.calls.lock().unwrap().is_empty(),
        "nothing reached Work IQ"
    );
    team.stop().await;
}
