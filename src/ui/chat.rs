//! Private chat belongs to the local UI owner, not the public activity feed or task store.

use std::collections::VecDeque;
use std::convert::Infallible;

use axum::Json;
use axum::extract::{State, rejection::JsonRejection};
use axum::http::header;
use axum::response::IntoResponse;
use axum::response::sse::{Event, KeepAlive, Sse};
use iroh::EndpointId;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::broadcast;
use tokio_stream::{StreamExt, wrappers::BroadcastStream};

use super::{ApiError, AppState, TaskBody, bad_request, now_ms, start_task_with};
use crate::agent::{MAX_PRIVATE_CHAT_PEERS, PrivateChat};
use crate::llm::Provider;

const LIMIT: usize = 200;

#[derive(Clone, Serialize)]
pub(super) struct Item {
    id: u64,
    ts: u128,
    from: String,
    members: Vec<String>,
    text: String,
}

pub(super) struct History {
    items: VecDeque<Item>,
    next_id: u64,
    tx: broadcast::Sender<Item>,
}

impl Default for History {
    fn default() -> Self {
        Self {
            items: VecDeque::new(),
            next_id: 1,
            tx: broadcast::channel(LIMIT).0,
        }
    }
}

impl History {
    pub(super) fn push(&mut self, message: PrivateChat) -> Item {
        let item = Item {
            id: self.next_id,
            ts: now_ms(),
            from: message.from.to_string(),
            members: message.members.iter().map(EndpointId::to_string).collect(),
            text: message.text,
        };
        self.next_id += 1;
        self.items.push_back(item.clone());
        if self.items.len() > LIMIT {
            self.items.pop_front();
        }
        let _ = self.tx.send(item.clone());
        item
    }
}

fn no_store(body: impl IntoResponse) -> impl IntoResponse {
    ([(header::CACHE_CONTROL, "no-store")], body)
}

pub(super) async fn history(State(app): State<AppState>) -> impl IntoResponse {
    no_store(Json(app.private_chat.lock().unwrap().items.clone()))
}

pub(super) async fn events(State(app): State<AppState>) -> impl IntoResponse {
    let rx = app.private_chat.lock().unwrap().tx.subscribe();
    let stream = BroadcastStream::new(rx).map(|update| {
        Ok::<_, Infallible>(match update {
            Ok(item) => Event::default().data(json!(item).to_string()),
            Err(_) => Event::default().event("refresh").data("history"),
        })
    });
    no_store(Sse::new(stream).keep_alive(KeepAlive::default()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PublicBody {
    text: String,
}

pub(super) async fn public(
    State(app): State<AppState>,
    body: Result<Json<PublicBody>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(body) = body.map_err(|_| bad_request("All Peers accepts message text only."))?;
    let text = body.text.trim();
    if text.is_empty() {
        return Err(bad_request("message is empty"));
    }
    let sent = app.agent.broadcast(text);
    app.push_feed(json!({ "kind": "chat", "from": app.agent.name(), "text": text, "self": true }));
    Ok(Json(json!({ "sent": sent })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AskBody {
    target: String,
    provider: Provider,
    prompt: String,
    model: Option<String>,
    effort: Option<String>,
}

/// Only the question is dispatched. Excerpts are a separate, one-shot reply to the owner.
pub(super) async fn ask(
    State(app): State<AppState>,
    body: Result<Json<AskBody>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let Json(body) = body.map_err(|_| bad_request("Choose a responder and enter a question."))?;
    let responder = if body.target == "local" {
        None
    } else {
        Some(
            body.target
                .parse::<EndpointId>()
                .map_err(|_| bad_request("Choose this agent or one connected peer to answer."))?,
        )
    };
    let body = TaskBody {
        target: body.target,
        provider: body.provider,
        prompt: body.prompt,
        model: body.model,
        effort: body.effort,
        share: None,
        mcp: Vec::new(),
        checks: Vec::new(),
        attempts: None,
    };
    let task = start_task_with(&app, body, None, true)?;
    let excerpts: Vec<_> = app.agent.lookup_chat_context(&task.prompt, responder).await
        .into_iter().map(|(peer, hit)| json!({
            "text": hit.text,
            "source": { "peer": peer.to_string(), "share": hit.share, "file": hit.file, "line": hit.line },
        })).collect();
    let status = if excerpts.is_empty() {
        "unavailable"
    } else {
        "available"
    };
    let mut reply = json!(task);
    reply["context"] = json!({ "status": status, "excerpts": excerpts });
    Ok(no_store(Json(reply)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PrivateBody {
    text: String,
    recipients: Vec<String>,
}

pub(super) async fn private(
    State(app): State<AppState>,
    body: Result<Json<PrivateBody>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let Json(body) =
        body.map_err(|_| bad_request("Give the message and its private recipients."))?;
    if body.recipients.len() > MAX_PRIVATE_CHAT_PEERS {
        return Err(bad_request(format!(
            "Choose up to {MAX_PRIVATE_CHAT_PEERS} private recipients."
        )));
    }
    let recipients = body
        .recipients
        .iter()
        .map(|id| id.parse::<EndpointId>())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| bad_request("Invalid private recipient."))?;
    let message = app
        .agent
        .send_private_chat(recipients, body.text.trim().to_owned())
        .map_err(bad_request)?;
    let sent = message.members.len() - 1;
    let item = app.private_chat.lock().unwrap().push(message);
    Ok(no_store(Json(json!({ "sent": sent, "item": item }))))
}
