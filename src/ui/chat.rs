//! Private messages and Ask belong to the local UI owner, not the public activity feed.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::sync::atomic::Ordering;

use axum::Json;
use axum::extract::{State, rejection::JsonRejection};
use axum::http::header;
use axum::response::IntoResponse;
use axum::response::sse::{Event, Sse};
use iroh::EndpointId;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::broadcast;
use tokio_stream::{Stream, StreamExt, wrappers::BroadcastStream};

use super::{
    ApiError, AppState, TaskBody, bad_request, now_ms, page_keep_alive, page_stream,
    standalone_task, start_task_with,
};
use crate::agent::{MAX_PRIVATE_CHAT_PEERS, PrivateChat};
use crate::chat_context;
use crate::llm::Provider;
use crate::workiq::content::Source;
use crate::workiq::conversation::Conversation;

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
    no_store(live_updates(rx))
}

/// The private chat's live stream: the messages sent from now on, until the channel closes
/// or the stream's lifetime is up (see [`page_stream`]). A page too slow to keep up gets a
/// `refresh` to read the history again.
fn live_updates(
    rx: broadcast::Receiver<Item>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let stream = BroadcastStream::new(rx).map(|update| {
        Ok::<_, Infallible>(match update {
            Ok(item) => Event::default().data(json!(item).to_string()),
            Err(_) => Event::default().event("refresh").data("history"),
        })
    });
    page_stream(stream).keep_alive(page_keep_alive())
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

fn chat_responder(target: &str) -> Result<Option<EndpointId>, ApiError> {
    if target == "local" {
        return Ok(None);
    }
    target
        .parse::<EndpointId>()
        .map(Some)
        .map_err(|_| bad_request("Choose this agent or one connected peer to answer."))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ContextPreviewBody {
    target: String,
    prompt: String,
}

pub(super) async fn context_preview(
    State(app): State<AppState>,
    body: Result<Json<ContextPreviewBody>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let Json(body) = body.map_err(|_| bad_request("Choose a responder and enter a question."))?;
    let responder = chat_responder(&body.target)?;
    let words = chat_context::query_words(&body.prompt);
    let peers = if words.is_empty() {
        Vec::new()
    } else {
        app.agent
            .chat_context_sources(responder)
            .into_iter()
            .map(|id| id.to_string())
            .collect()
    };
    Ok(no_store(Json(json!({ "words": words, "peers": peers }))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AskBody {
    target: String,
    provider: Option<Provider>,
    prompt: String,
    /// The last turn of a local Work IQ conversation. Leave out to ask without history.
    conversation: Option<u64>,
    model: Option<String>,
    effort: Option<String>,
    lookup_context: Option<bool>,
    context_peers: Option<Vec<String>>,
}

/// Direct Microsoft 365 responders bypass the model, peer dispatch and context lookup.
/// Model responders get only the question; a worker may grant its owner Work IQ tools
/// on the serving side, not from anything in the request.
pub(super) async fn ask(
    State(app): State<AppState>,
    body: Result<Json<AskBody>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let Json(body) = body.map_err(|_| bad_request("Choose a responder and enter a question."))?;
    if body.target == "workiq" || body.target.starts_with("workiq:") {
        return ask_workiq(&app, body).await.map(no_store);
    }
    if body.conversation.is_some() {
        return Err(bad_request(
            "Only a Microsoft 365 responder can continue this conversation.",
        ));
    }
    let responder = chat_responder(&body.target)?;
    let provider = body
        .provider
        .ok_or_else(|| bad_request("Choose a model responder."))?;
    let lookup = body.lookup_context.unwrap_or(true);
    let previewed = if let Some(peers) = body.context_peers {
        if peers.len() > chat_context::MAX_SOURCES {
            return Err(bad_request("Too many context sources."));
        }
        Some(
            peers
                .iter()
                .map(|id| id.parse::<EndpointId>())
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| bad_request("Invalid context source."))?,
        )
    } else {
        None
    };
    let body = TaskBody {
        target: body.target,
        provider,
        prompt: body.prompt,
        model: body.model,
        effort: body.effort,
        share: None,
        mcp: Vec::new(),
        checks: Vec::new(),
        attempts: None,
    };
    let task = start_task_with(&app, body, None, true)?;
    let hits = if lookup {
        app.agent
            .lookup_chat_context(&task.prompt, responder, previewed.as_deref())
            .await
    } else {
        Vec::new()
    };
    let excerpts: Vec<_> = hits
        .into_iter()
        .map(|(peer, hit)| {
            json!({
                "text": hit.text,
                "source": { "peer": peer.to_string(), "share": hit.share, "file": hit.file, "line": hit.line },
            })
        })
        .collect();
    let status = if !lookup {
        "skipped"
    } else if excerpts.is_empty() {
        "unavailable"
    } else {
        "available"
    };
    let mut reply = json!(task);
    reply["context"] = json!({ "status": status, "excerpts": excerpts });
    Ok(no_store(Json(reply)))
}

/// Citations are kept under Tasks along with the approved answer, not in evidence runs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct WorkIqAnswer {
    sources: Vec<Source>,
    withheld: usize,
}

pub(super) type WorkIqConversations = VecDeque<(u64, Conversation)>;
const MAX_CONVERSATIONS: usize = 32;

async fn ask_workiq(app: &AppState, body: AskBody) -> Result<Json<Value>, ApiError> {
    if body.provider.is_some()
        || body.model.is_some()
        || body.effort.is_some()
        || body.lookup_context == Some(true)
        || body.context_peers.is_some()
    {
        return Err(bad_request(
            "Microsoft 365 answers directly, without a model or peer.",
        ));
    }
    let prompt = body.prompt.trim();
    if prompt.is_empty() {
        return Err(bad_request("Enter a question for Microsoft 365."));
    }
    let agent = body.target.strip_prefix("workiq:");
    let _work = app.agent.try_work_in_progress().map_err(bad_request)?;
    let _label = app.agent.name_active_work("Microsoft 365 chat".into());
    let failed = |error: anyhow::Error| bad_request(crate::redact::redact(&format!("{error:#}")).0);
    // Serialize local Asks so simultaneous tabs can't race the chat history or the budget.
    let mut conversations = app.workiq_chat.lock().await;
    let (holder, account) = app.profile_now().workiq_account().map_err(failed)?;
    let previous = body
        .conversation
        .map(|id| {
            conversations.iter().position(|(key, thread)| {
            *key == id && thread.matches(&holder, &account, agent)
        }).ok_or_else(|| bad_request(
            "This Microsoft 365 conversation is no longer available. Start a new conversation.",
        ))
        })
        .transpose()?;
    let started_ms = now_ms();
    let ask = async {
        if let Some(index) = previous {
            let answer = conversations[index].1.ask(&holder, prompt).await?;
            Ok((conversations.remove(index).unwrap().1, answer))
        } else {
            let mut thread = Conversation::new(&holder, account, agent)?;
            let answer = thread.ask(&holder, prompt).await?;
            Ok((thread, answer))
        }
    };
    let (thread, answer) = app.agent.while_online(ask).await.map_err(failed)?;
    let id = app.next_task_id.fetch_add(1, Ordering::Relaxed);
    conversations.push_back((id, thread));
    if conversations.len() > MAX_CONVERSATIONS {
        conversations.pop_front();
    }
    let mut task = standalone_task(id, Provider::Copilot, prompt.to_owned(), body.target, None);
    task.workiq = true;
    task.status = "done";
    task.started_ms = started_ms;
    task.finished_ms = Some(now_ms());
    task.output = Some(answer.text);
    task.workiq_ask = Some(WorkIqAnswer {
        sources: answer.sources,
        withheld: answer.withheld.total(),
    });
    app.add_task(&task);
    let mut reply = json!(task);
    reply["conversation"] = json!(id);
    Ok(Json(reply))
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

#[cfg(test)]
mod tests {
    use super::super::tests::sent_until_it_ends;
    use super::*;

    fn item(id: u64, text: &str) -> Item {
        Item {
            id,
            ts: 0,
            from: "sender".into(),
            members: Vec::new(),
            text: text.into(),
        }
    }

    /// The private chat's live stream tells a page too slow to keep up to read the history
    /// again, goes on, and ends once its channel closes rather than trying it again (#855),
    /// with the `reopen` that tells the page to open it again (#1080).
    #[tokio::test]
    async fn the_chat_stream_tells_a_slow_page_to_catch_up_and_ends_when_its_channel_closes() {
        let (tx, rx) = broadcast::channel(1);
        for (id, text) in [(1, "one"), (2, "two")] {
            assert!(tx.send(item(id, text)).is_ok());
        }
        drop(tx);
        let sent = sent_until_it_ends(live_updates(rx)).await;
        let sent = sent.strip_prefix(": open\nretry: 3000\n\n").unwrap();
        let sent = sent
            .strip_suffix("event: reopen\ndata: {\"type\":\"reopen\"}\n\n")
            .unwrap();
        let (refresh, update) = sent.split_once("\n\n").unwrap();
        assert_eq!(refresh, "event: refresh\ndata: history");
        let update = update.strip_prefix("data: ").unwrap();
        let update = update.strip_suffix("\n\n").unwrap();
        let update: Value = serde_json::from_str(update).unwrap();
        assert_eq!(update["id"], 2);
        assert_eq!(update["text"], "two");
    }
}
