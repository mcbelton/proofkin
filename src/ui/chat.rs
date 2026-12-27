//! Private messages and Ask belong to the local UI owner, not the public activity feed. Each
//! question with its answer, and each private message, is kept in its conversation in the
//! owner's profile (see [`super::chats`]); the private messages are shown live here too, the
//! latest of them until the agent restarts.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::Json;
use axum::extract::{State, rejection::JsonRejection};
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum::response::sse::{Event, Sse};
use iroh::EndpointId;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::broadcast;
use tokio_stream::{Stream, StreamExt, wrappers::BroadcastStream};

use super::chats::Ask;
use super::{
    ApiError, AppState, Shared, TaskBody, TaskControl, bad_request, internal, now_ms,
    page_keep_alive, page_stream, standalone_task, start_task_with,
};
use crate::agent::{MAX_PRIVATE_CHAT_PEERS, PrivateChat};
use crate::chat_context;
use crate::chats::context::{Budget, Extras, Pack, Recalled, Responder};
use crate::chats::memory::{Loaded, Memory};
use crate::chats::recall::{Asker, Recall};
use crate::chats::receipts::Receipt;
use crate::llm::Provider;
use crate::workiq::client::{Progress as WorkIqProgress, ProgressSink};
use crate::workiq::content::{Source, UNKNOWN};
use crate::workiq::conversation::Conversation;

const LIMIT: usize = 200;

#[derive(Clone, Serialize)]
pub(super) struct Item {
    id: u64,
    ts: u128,
    from: String,
    members: Vec<String>,
    text: String,
    /// The kept conversation it is in (see [`super::chats`]); none when it couldn't be kept.
    #[serde(skip_serializing_if = "Option::is_none")]
    conversation: Option<String>,
}

pub(super) struct History {
    items: VecDeque<Item>,
    next_id: u64,
    tx: broadcast::Sender<Item>,
    sends: Sends,
}

impl Default for History {
    fn default() -> Self {
        Self {
            items: VecDeque::new(),
            next_id: 1,
            tx: broadcast::channel(LIMIT).0,
            sends: Sends::default(),
        }
    }
}

/// The messages sent lately to all peers or privately, by the id the page sent each with
/// (`send_id`, #2670), and the reply to each: a retry of a send that reached the agent gets the
/// same reply, and the message goes once. The latest [`LIMIT`] are kept, until a restart.
#[derive(Default)]
struct Sends(VecDeque<(String, Option<Value>)>);

/// What a send's id finds (see [`Sends::claim`]).
#[derive(Debug, PartialEq)]
enum Claim {
    /// It wasn't sent: it is claimed, to send now.
    New,
    /// It is being sent now.
    Sending,
    /// It was sent, with this reply.
    Sent(Value),
}

impl Sends {
    /// Claims send `id` (see [`Claim`]).
    fn claim(&mut self, id: &str) -> Claim {
        match self.0.iter().find(|(kept, _)| kept == id) {
            Some((_, Some(reply))) => Claim::Sent(reply.clone()),
            Some((_, None)) => Claim::Sending,
            None => {
                self.0.push_back((id.to_owned(), None));
                if self.0.len() > LIMIT {
                    self.0.pop_front();
                }
                Claim::New
            }
        }
    }

    /// Send `id`, claimed, ended: with `reply` it was sent, and a retry gets that reply; without
    /// one it failed, and a retry sends it.
    fn ended(&mut self, id: &str, reply: Option<&Value>) {
        match reply {
            Some(reply) => {
                if let Some(kept) = self.0.iter_mut().find(|(kept, _)| kept == id) {
                    kept.1 = Some(reply.clone());
                }
            }
            None => self.0.retain(|(kept, _)| kept != id),
        }
    }
}

/// Sends a message once for its id `send_id` (see [`Sends`]): `send` runs for one not sent yet,
/// and its reply is kept; a retry gets that reply, and one while it is being sent is refused
/// (409). Without an id, `send` runs.
fn send_once(
    app: &Shared,
    send_id: Option<&str>,
    send: impl FnOnce() -> Result<Value, ApiError>,
) -> Result<Value, ApiError> {
    let Some(id) = send_id else {
        return send();
    };
    if id.is_empty()
        || id.len() > 64
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(bad_request(
            "A message's send_id is 1 to 64 letters, digits, - or _.",
        ));
    }
    let claim = app.private_chat.lock().unwrap().sends.claim(id);
    match claim {
        Claim::Sent(reply) => return Ok(reply),
        Claim::Sending => {
            return Err((
                StatusCode::CONFLICT,
                Json(json!({
                    "error": "This message is being sent already: wait a moment, then send it again."
                })),
            ));
        }
        Claim::New => {}
    }
    let reply = send();
    app.private_chat
        .lock()
        .unwrap()
        .sends
        .ended(id, reply.as_ref().ok());
    reply
}

impl History {
    /// Shows `message`, kept in `conversation`, live.
    pub(super) fn push(&mut self, message: PrivateChat, conversation: Option<String>) -> Item {
        let item = Item {
            id: self.next_id,
            ts: now_ms(),
            from: message.from.to_string(),
            members: message.members.iter().map(EndpointId::to_string).collect(),
            text: message.text,
            conversation,
        };
        self.next_id += 1;
        self.items.push_back(item.clone());
        if self.items.len() > LIMIT {
            self.items.pop_front();
        }
        let _ = self.tx.send(item.clone());
        item
    }

    /// Conversation `id` was deleted: its messages aren't shown any more.
    pub(super) fn forget(&mut self, id: &str) {
        self.items
            .retain(|item| item.conversation.as_deref() != Some(id));
    }

    /// The messages shown from now on, as they are pushed.
    pub(super) fn subscribe(&self) -> broadcast::Receiver<Item> {
        self.tx.subscribe()
    }
}

/// The name of a private chat message's event on the page's stream (`/api/events`).
pub(super) const PAGE_EVENT: &str = "private-chat";
/// The name of the event on the page's stream that tells a page too slow to keep up with the
/// private chat to read its history again.
pub(super) const PAGE_REFRESH: &str = "private-chat-refresh";

/// A private chat message a peer sent: kept in its conversation, and shown live.
pub(super) fn received(s: &Shared, message: PrivateChat) {
    let conversation = super::chats::keep_private(s, &message);
    s.private_chat.lock().unwrap().push(message, conversation);
}

pub(super) fn no_store(body: impl IntoResponse) -> impl IntoResponse {
    ([(header::CACHE_CONTROL, "no-store")], body)
}

pub(super) async fn history(State(app): State<AppState>) -> impl IntoResponse {
    no_store(Json(app.private_chat.lock().unwrap().items.clone()))
}

pub(super) async fn events(State(app): State<AppState>) -> impl IntoResponse {
    let rx = app.private_chat.lock().unwrap().subscribe();
    no_store(live_updates(rx))
}

/// The private chat's live stream: the messages sent from now on, until the channel closes
/// or the stream's lifetime is up (see [`page_stream`]). A page too slow to keep up gets a
/// `refresh` to read the history again.
fn live_updates(
    rx: broadcast::Receiver<Item>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    page_stream(updates(rx, None, "refresh")).keep_alive(page_keep_alive())
}

/// The private chat's messages on the page's stream (`/api/events`), so a tab needs that one
/// stream alone (#2020): each as a [`PAGE_EVENT`] event with the data the chat's own stream
/// sends, and a [`PAGE_REFRESH`] for a page too slow to keep up.
pub(super) fn page_updates(
    rx: broadcast::Receiver<Item>,
) -> impl Stream<Item = Result<Event, Infallible>> {
    updates(rx, Some(PAGE_EVENT), PAGE_REFRESH)
}

/// Each message from `rx` as an event named `message` (unnamed if none), and an event named
/// `refresh` in place of those a page too slow to keep up missed.
fn updates(
    rx: broadcast::Receiver<Item>,
    message: Option<&'static str>,
    refresh: &'static str,
) -> impl Stream<Item = Result<Event, Infallible>> {
    BroadcastStream::new(rx).map(move |update| {
        Ok::<_, Infallible>(match update {
            Ok(item) => {
                let event = match message {
                    Some(name) => Event::default().event(name),
                    None => Event::default(),
                };
                event.data(json!(item).to_string())
            }
            Err(_) => Event::default().event(refresh).data("history"),
        })
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PublicBody {
    text: String,
    /// The id the page sent it with, the same for a retry (see [`send_once`]).
    #[serde(default)]
    send_id: Option<String>,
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
    send_once(&app, body.send_id.as_deref(), || {
        let sent = app.agent.broadcast(text);
        // The owner as the feed shows them: the name they gave themselves, if any (#1890).
        app.push_feed(json!({
            "kind": "chat", "from": app.agent.name(), "text": text, "self": true,
            "display_name": app.profile_now().chosen_name(),
        }));
        Ok(json!({ "sent": sent }))
    })
    .map(Json)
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
    /// A draft-only restriction, not a second copy of the directory entries.
    #[serde(default)]
    picked_people: bool,
    /// The kept conversation it goes on in (see [`super::chats`]), by its id; or, for a
    /// Microsoft 365 responder, by the task of an answer in it, as the page named it before
    /// conversations were kept. Leave out to start a new conversation.
    conversation: Option<Going>,
    quote: Option<Quote>,
    model: Option<String>,
    effort: Option<String>,
    lookup_context: Option<bool>,
    context_peers: Option<Vec<String>>,
    /// The images sent with the question: only the responder's runner gets them, never a
    /// context source (see [`super::images`]).
    #[serde(default)]
    images: Vec<crate::images::NewImage>,
    /// The documents, topics and links attached to the question (#1840): read here first, and
    /// given in its prompt only to the responder's runner, never to a context source (see
    /// [`crate::attachments`]).
    #[serde(default)]
    attachments: crate::attachments::Attachments,
    /// The task of the question this one asks again, from **Ask again** in Tasks (#1808).
    repeats: Option<u64>,
    /// The question's id, a ULID the page makes (see [`crate::chats::check_message_id`]): a
    /// retry or a second tab sending it again doesn't ask it twice. One is made when it is left
    /// out.
    question_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Quote {
    message: String,
    #[serde(rename = "labels")]
    _labels: Option<serde::de::IgnoredAny>,
}

/// What a question sent through Chat asked, as its task keeps it, so Tasks can ask it again
/// (#1808).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct ChatAsk {
    /// The responder as Chat names it: `local`, a peer's endpoint ID, `workiq` or
    /// `workiq:<agent id>`.
    pub(super) target: String,
    /// None for Microsoft 365, which answers without a model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) provider: Option<Provider>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) effort: Option<String>,
    /// The task of the question it asks again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) repeats: Option<u64>,
    /// Labels of the answer its prompt quotes, from the kept message only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) quote_labels: Vec<String>,
    /// Labels of the earlier turns it was asked with. Its prompt doesn't hold them, so they don't
    /// keep it from being asked again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) context_labels: Vec<String>,
}

impl ChatAsk {
    fn of(body: &AskBody) -> Self {
        let chosen = |value: &Option<String>| {
            value
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        };
        Self {
            target: body.target.clone(),
            provider: body.provider,
            model: chosen(&body.model),
            effort: chosen(&body.effort).map(|e| e.to_ascii_lowercase()),
            repeats: body.repeats,
            quote_labels: Vec::new(),
            context_labels: Vec::new(),
        }
    }

    /// The labels of all its responder gets, which its answer may hold.
    pub(super) fn labels(&self) -> Vec<String> {
        crate::knowledge::union_labels(&self.quote_labels, &self.context_labels)
    }
}

/// Checks that `ask` may ask again the question it repeats, as `prompt`: a question sent
/// through Chat (never a plan step) that failed or was cancelled, wasn't asked again yet and
/// had no images, asked of the same responder with the same choices.
fn check_repeat(app: &Shared, ask: &ChatAsk, prompt: &str) -> Result<(), ApiError> {
    let Some(id) = ask.repeats else {
        return Ok(());
    };
    let tasks = app.tasks.lock().unwrap();
    let Some(old) = tasks.iter().find(|t| t.id == id) else {
        return Err(bad_request(format!("Task #{id} is no longer in Tasks.")));
    };
    let Some(asked) = old.chat.as_ref().filter(|_| old.plan.is_none()) else {
        return Err(bad_request(format!(
            "Task #{id} wasn't asked through Chat: only a question can be asked again."
        )));
    };
    if !matches!(old.status, "failed" | "cancelled") {
        return Err(bad_request(format!(
            "Task #{id} is {}: only a question that failed or was cancelled can be asked again.",
            old.status
        )));
    }
    if let Some(again) = old.asked_again {
        return Err(bad_request(format!(
            "Task #{id} was already asked again (#{again})."
        )));
    }
    if !old.images.is_empty() || !old.attachments.is_empty() {
        return Err(bad_request(IMAGES_ASK_FROM_CHAT));
    }
    if !asked.quote_labels.is_empty() {
        return Err(bad_request(
            "This question quoted Microsoft 365 content: quote the answer again in Chat.",
        ));
    }
    // The labels of its earlier turns are found anew when it is asked.
    let choices = |ask: &ChatAsk| ChatAsk {
        repeats: None,
        context_labels: Vec::new(),
        ..ask.clone()
    };
    if choices(asked) != choices(ask) || old.prompt != prompt.trim() {
        return Err(bad_request(format!(
            "Ask again asks task #{id}'s responder the same question, with the same provider, \
             model and effort."
        )));
    }
    Ok(())
}

/// Why a question with images or attachments isn't asked again from Tasks.
const IMAGES_ASK_FROM_CHAT: &str = "This question had images or attachments, which aren't kept \
                                    to ask it again: ask it again from Chat.";

/// Links the question `ask` repeats to `id`, the task that asks it again.
fn link_repeat(app: &Shared, ask: &ChatAsk, id: u64) {
    if let Some(old) = ask.repeats {
        app.update_task(old, |t| {
            t.asked_again.get_or_insert(id);
        });
    }
}

/// The conversation an ask goes on in.
#[derive(Deserialize)]
#[serde(untagged)]
enum Going {
    /// A kept conversation's id.
    Kept(String),
    /// The task of a Microsoft 365 answer in it.
    Turn(u64),
}

fn quote_withheld(labels: &[String], who: &str, why: &str) -> ApiError {
    let names = labels
        .iter()
        .map(|label| {
            if label.eq_ignore_ascii_case(UNKNOWN) {
                "Microsoft 365, no label information"
            } else {
                label.as_str()
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let error = format!("{who} can't receive this quote ({names}): {why}.");
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "code": "quote_withheld", "error": error })),
    )
}

/// Check before even looking up context: recall may embed the question. A quote is the owner's
/// explicit choice to share an answer, so its responder needn't have answered it, as
/// follow-ups require: its labels decide. Work IQ has no label grant; it never gets an answer
/// Work IQ gave for another account.
fn checked_quote(
    app: &Shared,
    quote: Option<&Quote>,
    conversation: Option<&crate::chats::Conversation>,
    to: &Responder<'_>,
    settings: &crate::chats::Settings,
) -> Result<Vec<String>, ApiError> {
    let Some(quote) = quote else {
        return Ok(Vec::new());
    };
    let missing = || bad_request("This conversation has no such answer to quote.");
    let conversation = conversation.ok_or_else(missing)?;
    let answer = conversation
        .messages
        .iter()
        .find(|m| {
            !quote.message.is_empty()
                && m.id == quote.message
                && m.role == crate::chats::Role::Answer
                && m.ended.is_none()
                && !m.is_deleted()
        })
        .ok_or_else(missing)?;
    let labels: Vec<_> = crate::chats::context::labels_of(answer)
        .map(str::to_owned)
        .collect();
    if labels.is_empty() {
        return Ok(labels);
    }
    match to {
        Responder::Model { .. } => {}
        Responder::WorkIq { target, account } => {
            if answer.account.as_deref().is_some_and(|a| a != *account) {
                return Err(quote_withheld(
                    &labels,
                    &format!("Microsoft 365 ({target})"),
                    "the answer came for another account",
                ));
            }
        }
        Responder::Peer { key } | Responder::PeerWithoutQuotes { key } => {
            let id = key.parse().map_err(|_| bad_request("Invalid responder."))?;
            let name = app
                .agent
                .trusted()
                .get(&id)
                .map_or_else(|| (*key).to_owned(), |p| p.name.clone());
            app.agent
                .check_chat_quote(id, &labels)
                .map_err(|why| quote_withheld(&labels, &name, why))?;
        }
    }
    if let Some(light) = &settings.memory_model {
        let audience = light.labels();
        if !labels.iter().all(|label| audience.allows_named(label)) {
            let model = light.model.as_deref().unwrap_or("default");
            let who = format!("The chat memory light model ({} {model})", light.provider);
            return Err(quote_withheld(&labels, &who, "its label policy forbids it"));
        }
    }
    Ok(labels)
}

/// Direct Microsoft 365 responders bypass the model, peer dispatch and context lookup.
/// Model responders never get the conversation it is asked in whole: the context engine gives
/// this agent's model the turns its label policy allows, and a peer's agent only the turns that
/// peer answered there, unless the owner turned that off for it on the allowlist (#2061), the
/// latest of them within the responder's token budget (see [`crate::chats::context`]). A
/// worker may grant its owner Work IQ tools on the serving side, not from anything in the
/// request.
/// The question and its answer are kept in their conversation (see [`super::chats`]), which
/// the reply names (`conversation`, and `archived_conversation` when another was archived to
/// make room for a new one).
pub(super) async fn ask(
    State(app): State<AppState>,
    body: Result<Json<AskBody>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let Json(mut body) =
        body.map_err(|_| bad_request("Choose a responder and enter a question."))?;
    let mut asked = ChatAsk::of(&body);
    check_repeat(&app, &asked, &body.prompt)?;
    if body.target == "workiq" || body.target.starts_with("workiq:") {
        if !body.attachments.is_empty() {
            return Err(bad_request(
                "Microsoft 365 answers from your Microsoft 365 content: ask it without \
                 attachments.",
            ));
        }
        return ask_workiq(&app, body, asked).await.map(no_store);
    }
    if body.picked_people && body.target != "local" {
        return Err(bad_request(
            "Remove the picked addresses or ask this agent instead.",
        ));
    }
    let going_on = match &body.conversation {
        None => None,
        Some(Going::Turn(_)) => {
            return Err(bad_request(
                "Only a Microsoft 365 responder can continue this conversation.",
            ));
        }
        Some(Going::Kept(id)) => Some(super::chats::open(&app, id)?),
    };
    let question_id = super::chats::question_id(body.question_id.as_deref())?;
    let claim = super::chats::claim(&app, &question_id, going_on.as_ref())?;
    let responder = chat_responder(&body.target)?;
    let provider = body
        .provider
        .ok_or_else(|| bad_request("Choose a model responder."))?;
    let carries = responder.is_none_or(|peer| app.agent.follow_ups_carry_turns(&peer));
    let mut asker = match responder {
        None => Asker::Model(crate::workiq::content::Audience::Local),
        Some(_) => Asker::Peer(body.target.clone()),
    };
    let settings = crate::chats::Conversations::of(&app.info.profile)
        .settings()
        .map_err(internal)?;
    asked.quote_labels = checked_quote(
        &app,
        body.quote.as_ref(),
        going_on.as_ref(),
        &asker.responder(),
        &settings,
    )?;
    // Shared-notes queries send words from the prompt to peers other than the responder.
    let lookup =
        !body.picked_people && body.lookup_context.unwrap_or(true) && asked.quote_labels.is_empty();
    // Keep the grant check on dispatch, reconnect and recall, even for a plain follow-up.
    if let Some(conversation) = going_on.as_ref().filter(|_| carries) {
        let labels = conversation.context_quote_labels(&asker.responder());
        if !labels.is_empty()
            && let Some(peer) = responder
            && app.agent.check_chat_quote(peer, &labels).is_err()
        {
            asker = Asker::PeerWithoutQuotes(body.target.clone());
        } else {
            asked.context_labels = labels;
        }
    }
    let to = asker.responder();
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
    if !body.images.is_empty() && responder.is_none() {
        super::images::learn_models(&app, provider).await;
    }
    if going_on.is_none() {
        super::chats::check_room(&app)?;
    }
    // Read here before anything is sent: only the responder's runner gets them (#1840).
    let attached = super::tasks::gather(&app, std::mem::take(&mut body.attachments)).await?;
    // What a question asked in a conversation carries of it, as the context engine decides
    // (#2064): this agent's model, the turns its label policy allows; a peer's agent, the
    // turns it answered, unless the owner turned that off for it (#2061). Its attachments go
    // in the same prompt, so the context leaves them their room. Every ask's pack is kept as
    // its answer's receipt; only a follow-up's goes as its prompt.
    let window = match responder {
        None => crate::chats::context::window(
            &app.agent.models(),
            &app.agent.listed(),
            provider,
            body.model.as_deref(),
        ),
        Some(peer) => app
            .agent
            .peers()
            .into_iter()
            .find(|p| p.id == peer)
            .and_then(|p| {
                let model = body.model.as_deref();
                crate::chats::context::window(&p.models, &p.offers, provider, model)
            }),
    };
    let budget = context_budget(window, settings.context_cap(), &attached);
    let pack = match &going_on {
        Some(conversation) if carries => {
            let memory = memory_of(&app, &conversation.id);
            context_for(&app, conversation, &asker, &body.prompt, budget, memory).await?
        }
        Some(conversation) => conversation.pack_without_turns(&to, body.prompt.trim(), budget),
        None => crate::chats::context::pack(
            &Default::default(),
            to.voice(),
            Some(body.prompt.trim()),
            budget,
            &Extras::default(),
        ),
    };
    let receipt = Receipt::of(&pack, &body.prompt, &attached);
    let earlier = (going_on.is_some() && carries).then_some(pack);
    // A follow-up that carries its turns reads them whole with its recall tool, by the numbers
    // its pack gave them.
    let recall = going_on
        .as_ref()
        .filter(|_| carries)
        .map(|conversation| Recall::of(conversation, asker.clone()));
    let target = body.target.clone();
    let images = body.images.clone();
    let kept = attached.clone();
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
        images: body.images,
        attachments: Default::default(),
    };
    let task = start_task_with(
        &app,
        body,
        None,
        Some(asked.clone()),
        attached,
        earlier.as_ref(),
        recall,
    )?;
    link_repeat(&app, &asked, task.id);
    // A peer's agent that offers its owner Work IQ may answer with Microsoft 365 content, and
    // so may any responder given an attachment (#1840) or an earlier answer that holds some.
    let m365 = responder.is_some_and(|peer| app.agent.chat_workiq_peers().contains(&peer))
        || !crate::attachments::labels(&kept).is_empty()
        || going_on
            .as_ref()
            .is_some_and(|c| carries && c.context_holds_unknown(&asker.responder()));
    let answer = crate::chats::new_message_id(u64::try_from(now_ms()).unwrap_or(u64::MAX));
    let (conversation, archived) = super::chats::keep_question(
        &app,
        going_on.as_ref(),
        Ask {
            id: claim.id(),
            target: &target,
            name: task.target.clone(),
            question: &task.prompt,
            task: task.id,
            images: &images,
            attached: &kept,
            quote_labels: &asked.quote_labels,
            context_labels: &asked.context_labels,
            m365,
            answer: &answer,
            receipt,
        },
    );
    claim.kept(conversation.as_deref(), task.id);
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
    reply["conversation"] = json!(conversation);
    reply["archived_conversation"] = json!(archived);
    Ok(no_store(Json(reply)))
}

/// Citations are kept under Tasks along with the approved answer, not in evidence runs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct WorkIqAnswer {
    pub(super) sources: Vec<Source>,
    pub(super) withheld: usize,
}

/// The budget of the context of a question with `attached` to a responder whose model window
/// is `window` (none: not known), within the owner's limit `cap`: what is left beside its
/// attachments, which go in the same prompt (see [`crate::attachments::with_prompt`]).
fn context_budget(
    window: Option<u64>,
    cap: u32,
    attached: &[crate::attachments::AttachedText],
) -> Budget {
    Budget::of(window, cap).beside(&crate::attachments::with_prompt("", attached))
}

/// What `asker` gets for `question` asked in `conversation`, as [`context_of`] packs it, packed
/// off the async runtime: the chats' search index may have to be made anew from the turn logs
/// first.
async fn context_for(
    app: &AppState,
    conversation: &crate::chats::Conversation,
    asker: &Asker,
    question: &str,
    budget: Budget,
    memory: Option<Memory>,
) -> Result<Pack, ApiError> {
    let index = crate::chats::Conversations::of(&app.info.profile).index();
    let (conversation, asker) = (conversation.clone(), asker.clone());
    let question = question.to_owned();
    tokio::task::spawn_blocking(move || {
        let responder = asker.responder();
        context_of(
            &conversation,
            &responder,
            &question,
            budget,
            memory.as_ref(),
            &index,
        )
    })
    .await
    .map_err(internal)
}

/// What `responder` gets for `question` asked in `conversation`: the context engine's pack,
/// within `budget` (see [`context_budget`]), with the conversation's working memory as last
/// saved (#2065), filtered for that responder, and the passages of its earlier turns recall
/// finds for it in the chats' search `index` as excerpts (#2066).
fn context_of(
    conversation: &crate::chats::Conversation,
    responder: &Responder<'_>,
    question: &str,
    budget: Budget,
    memory: Option<&Memory>,
    index: &crate::chats::index::Index,
) -> Pack {
    conversation.pack_recalling(responder, question.trim(), budget, memory, index)
}

/// Conversation `id`'s working memory as last saved (#2065); none when it has none, or when it
/// can't be read, which is logged: the question goes on without it.
fn memory_of(app: &AppState, id: &str) -> Option<Memory> {
    match crate::chats::Conversations::of(&app.info.profile).memory(id) {
        Loaded::Kept(memory) => Some(memory),
        Loaded::Missing => None,
        Loaded::Corrupt { why } => {
            eprintln!("the working memory is left out of a question's context: {why}");
            None
        }
    }
}

/// How long a new ask waits for the one before it to end, as when it was just stopped.
const ASK_LOCK_WAIT: Duration = Duration::from_secs(2);

/// What a Microsoft 365 ask that was stopped says, in its turn and under Tasks.
pub(super) fn workiq_stopped(shared: &Shared, by: &str) -> String {
    let who = if by == shared.agent.name() { "you" } else { by };
    format!("Stopped by {who} before Microsoft 365 answered.")
}

/// Starts a Microsoft 365 ask as a running task and returns it at once. What Work IQ reports
/// while it answers updates the task over the page's live stream; `DELETE /api/tasks/{id}`
/// stops it. The question and how it ended are kept in its conversation, and only the turns
/// that responder answered there for the same Work IQ account go back to Work IQ as context
/// (see [`crate::chats::context`]), the latest of them within its token budget, however long
/// ago they were asked.
async fn ask_workiq(
    app: &AppState,
    body: AskBody,
    mut asked: ChatAsk,
) -> Result<Json<Value>, ApiError> {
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
    let prompt = body.prompt.trim().to_owned();
    if prompt.is_empty() {
        return Err(bad_request("Enter a question for Microsoft 365."));
    }
    let agent = body.target.strip_prefix("workiq:").map(str::to_owned);
    let failed = |error: anyhow::Error| bad_request(crate::redact::redact(&format!("{error:#}")).0);
    // One ask at a time, so simultaneous tabs can't race a conversation or the budget.
    let lock = app.workiq_chat.clone().lock_owned();
    let Ok(asking) = tokio::time::timeout(ASK_LOCK_WAIT, lock).await else {
        return Err(bad_request(
            "Microsoft 365 is still answering your last question. Wait for it, or stop it.",
        ));
    };
    let (holder, account) = app.profile_now().workiq_account().map_err(failed)?;
    let key = crate::chats::account_key(&holder.name, &account);
    let going_on = match &body.conversation {
        None => None,
        Some(Going::Turn(task)) => Some(super::chats::with_turn(app, *task, &body.target, &key)?),
        Some(Going::Kept(id)) => Some(super::chats::open(app, id)?),
    };
    let responder = Responder::WorkIq {
        target: &body.target,
        account: &key,
    };
    let settings = crate::chats::Conversations::of(&app.info.profile)
        .settings()
        .map_err(internal)?;
    asked.quote_labels = checked_quote(
        app,
        body.quote.as_ref(),
        going_on.as_ref(),
        &responder,
        &settings,
    )?;
    if let Some(conversation) = &going_on {
        asked.context_labels = conversation.context_quote_labels(&responder);
    }
    if going_on
        .as_ref()
        .is_some_and(|c| c.answered_for_another(&body.target, &key))
    {
        return Err(bad_request(
            "This conversation's Microsoft 365 answers came for another account. Start a new \
             conversation.",
        ));
    }
    let question_id = super::chats::question_id(body.question_id.as_deref())?;
    let claim = super::chats::claim(app, &question_id, going_on.as_ref())?;
    let budget = Budget::of(None, settings.context_cap());
    let seen = going_on
        .as_ref()
        .map(|c| c.seen_by(&responder))
        .unwrap_or_default();
    let memory = going_on.as_ref().and_then(|c| memory_of(app, &c.id));
    // Passages of its earlier turns Work IQ may see go as excerpts too (#2066); it runs no tool
    // of this agent's, so it gets no recall tool.
    let excerpts = match &going_on {
        Some(conversation) => {
            let index = crate::chats::Conversations::of(&app.info.profile).index();
            let (conversation, memory) = (conversation.clone(), memory.clone());
            let (target, account, question) = (body.target.clone(), key.clone(), prompt.clone());
            tokio::task::spawn_blocking(move || {
                let responder = Responder::WorkIq {
                    target: &target,
                    account: &account,
                };
                let seen = conversation.seen_by(&responder);
                crate::chats::recall::recalled(
                    &index,
                    &conversation,
                    &responder,
                    &seen,
                    &question,
                    memory.as_ref(),
                )
            })
            .await
            .map_err(internal)?
        }
        None => Vec::new(),
    };
    let recalled = memory
        .map(|memory| Recalled::of(&memory, &seen))
        .unwrap_or_default()
        .with_excerpts(excerpts);
    let mut thread = Conversation::resume(&holder, account, agent.as_deref(), &seen, budget)
        .map_err(failed)?
        .recalling(recalled);
    let receipt = Receipt::of(&thread.pack(), &prompt, &[]);
    let answer_id = crate::chats::new_message_id(u64::try_from(now_ms()).unwrap_or(u64::MAX));
    if going_on.is_none() {
        super::chats::check_room(app)?;
    }
    let work = super::new_work(&app.agent, crate::agent::WorkKind::ChatQuestion)?;
    let id = app.next_task_id.fetch_add(1, Ordering::Relaxed);
    let target = body.target;
    let mut task = standalone_task(
        id,
        Provider::Copilot,
        prompt.clone(),
        target.clone(),
        None,
        app.clock.ms(),
    );
    task.workiq = true;
    task.chat = Some(asked.clone());
    app.add_task(&task);
    link_repeat(app, &asked, id);
    let name = match &agent {
        Some(agent) => format!("Work IQ agent {agent}"),
        None => "Microsoft 365 Copilot".to_owned(),
    };
    let (conversation, archived) = super::chats::keep_question(
        app,
        going_on.as_ref(),
        Ask {
            id: claim.id(),
            target: &target,
            name,
            question: &prompt,
            task: id,
            images: &[],
            attached: &[],
            quote_labels: &asked.quote_labels,
            context_labels: &asked.context_labels,
            m365: true,
            answer: &answer_id,
            receipt,
        },
    );
    claim.kept(conversation.as_deref(), id);

    let shared = app.clone();
    let kept_in = conversation.clone();
    let handle = tokio::spawn(async move {
        let _work = work;
        let _label = shared.agent.name_active_work("Microsoft 365 chat".into());
        let progress = progress_sink(shared.clone(), id);
        // A new count for each ask: nothing of an earlier turn's calls carries over.
        let tools = crate::tool_progress::ToolTally::default();
        let ask = thread.ask_counted(&holder, &prompt, Some(progress), Some(&tools));
        let ask = tools.during(ask, |summary| show_tools(&shared, id, summary));
        let outcome: anyhow::Result<_> = shared.agent.while_online(ask).await;
        // Kept while the next ask still waits for this one, so it goes on from it.
        if let Some(conversation) = &kept_in {
            let at = u64::try_from(now_ms()).unwrap_or(u64::MAX);
            let kept = match &outcome {
                Ok(answer) => crate::chats::Message::answer(&target, &answer.text, id, at)
                    .with_sources(&answer.sources, answer.withheld.total())
                    .with_quote_labels(&asked.labels())
                    .for_account(key),
                Err(error) => crate::chats::Message::ended(
                    &target,
                    crate::chats::Ended::Failed,
                    &format!("{error:#}"),
                    id,
                    at,
                ),
            };
            super::chats::keep_answer(&shared, conversation, kept.with_id(&answer_id));
        }
        drop(asking);
        shared.running.lock().unwrap().remove(&id);
        shared.update_task(id, |t| {
            if t.status != "running" {
                return;
            }
            t.finished_ms = Some(shared.clock.ms());
            t.progress = None;
            match outcome {
                Ok(answer) => {
                    t.status = "done";
                    t.output = Some(answer.text);
                    t.workiq_ask = Some(WorkIqAnswer {
                        sources: answer.sources,
                        withheld: answer.withheld.total(),
                    });
                }
                Err(error) => {
                    t.status = "failed";
                    t.output = Some(crate::redact::redact(&format!("{error:#}")).0);
                }
            }
        });
    });
    {
        // The ask removes itself when done; insert only if it's still running.
        let mut running = app.running.lock().unwrap();
        if !handle.is_finished() {
            running.insert(id, TaskControl::Standalone(handle.abort_handle()));
        }
    }
    let mut reply = json!(task);
    reply["conversation"] = json!(conversation);
    reply["archived_conversation"] = json!(archived);
    Ok(Json(reply))
}

/// Shows what Work IQ reports on running ask `id`: the step it is on, and the answer so far
/// (redacted; the finished answer, filtered by the content policy, replaces it).
fn progress_sink(shared: AppState, id: u64) -> ProgressSink {
    Arc::new(move |progress: WorkIqProgress| {
        shared.update_task(id, |t| {
            if t.status != "running" {
                return;
            }
            if let Some(step) = progress.step {
                let step = crate::redact::redact(&step).0;
                // The step Work IQ is on, with its tool calls as counted so far.
                let tools = t.progress.take().and_then(|p| p.tools);
                t.progress = Some(crate::protocol::Progress {
                    tools,
                    ..crate::protocol::Progress::new(crate::protocol::Phase::Running, step)
                });
            }
            if let Some(text) = progress.partial_text {
                t.output = Some(crate::redact::redact(&text).0);
            }
        });
    })
}

/// Shows running ask `id`'s tool calls as `summary` counts them, beside the step Work IQ is on
/// (or in words, before it says one). Never once the ask has ended or was stopped.
pub(super) fn show_tools(shared: &AppState, id: u64, summary: crate::tool_progress::ToolSummary) {
    shared.update_task(id, |t| {
        if t.status != "running" {
            return;
        }
        let words = summary.describe();
        let progress = t.progress.get_or_insert_with(|| {
            crate::protocol::Progress::new(crate::protocol::Phase::Running, words.clone())
        });
        // Words of the last count go with the new one; Work IQ's own step stays.
        if progress.tools.as_ref().map(|s| s.describe()).as_ref() == Some(&progress.text) {
            progress.text = words;
        }
        progress.tools = Some(summary);
    });
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PrivateBody {
    text: String,
    recipients: Vec<String>,
    /// The id the page sent it with, the same for a retry (see [`send_once`]).
    #[serde(default)]
    send_id: Option<String>,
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
    let reply = send_once(&app, body.send_id.as_deref(), || {
        let message = app
            .agent
            .send_private_chat(recipients, body.text.trim().to_owned())
            .map_err(bad_request)?;
        let sent = message.members.len() - 1;
        let conversation = super::chats::keep_private(&app, &message);
        let item = app.private_chat.lock().unwrap().push(message, conversation);
        Ok(json!({ "sent": sent, "item": item }))
    })?;
    Ok(no_store(Json(reply)))
}

#[cfg(test)]
mod tests {
    use super::super::tests::sent_until_it_ends;
    use super::*;
    use crate::chats::{Conversations, Message, With};
    use crate::ui::images::tests::Recorder;

    /// #2670: a send's id is claimed once: while it is being sent a retry is told so, once it is
    /// sent a retry gets its reply, and a failed one can be sent again. The latest [`LIMIT`] are
    /// kept.
    #[test]
    fn a_messages_send_id_sends_it_once_and_a_retry_gets_its_reply() {
        let mut sends = Sends::default();
        assert_eq!(sends.claim("a"), Claim::New);
        assert_eq!(sends.claim("a"), Claim::Sending);
        sends.ended("a", Some(&json!({ "sent": 2 })));
        assert_eq!(sends.claim("a"), Claim::Sent(json!({ "sent": 2 })));
        assert_eq!(sends.claim("b"), Claim::New);
        sends.ended("b", None);
        assert_eq!(sends.claim("b"), Claim::New, "a failed send goes again");
        for n in 0..LIMIT {
            sends.claim(&format!("n{n}"));
        }
        assert_eq!(sends.claim("a"), Claim::New, "only the latest are kept");
    }

    /// #2670: `POST /api/chat` sent again with the same send_id, as a retry is, answers as the
    /// first did and puts the message in the feed once; another id sends it again, and an id
    /// that isn't one is refused.
    #[tokio::test]
    async fn a_message_to_all_peers_sent_again_with_its_send_id_goes_once() {
        use crate::agent::{Agent, AgentConfig, Network};
        let root = tempfile::tempdir().unwrap();
        let profile = crate::profile::Profile::open_in(root.path(), "owner").unwrap();
        let mut config = AgentConfig::new("owner", profile.identity().unwrap());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        let (agent, events) = Agent::bind(config).await.unwrap();
        let info = super::super::UiInfo {
            profile,
            network: Network::Local,
            serving: false,
            access: crate::llm::Access::Full,
            workspace: root.path().to_path_buf(),
            providers: Vec::new(),
            accounts: Vec::new(),
            workers: None,
        };
        let server = super::super::start(agent, events, info, None, "127.0.0.1:0".parse().unwrap())
            .await
            .unwrap();
        let app = server.shared.clone();
        let send = |id: &str| {
            let body = PublicBody {
                text: "Lunch at noon".into(),
                send_id: Some(id.into()),
            };
            public(State(app.clone()), Ok(Json(body)))
        };
        let mine = || {
            let feed = app.feed.lock().unwrap();
            feed.iter().filter(|item| item["kind"] == "chat").count()
        };

        let Json(first) = send("01JABCDEFGHJKMNPQRSTVWXYZ0").await.unwrap();
        assert_eq!(first, json!({ "sent": 0 }));
        assert_eq!(mine(), 1);
        let Json(again) = send("01JABCDEFGHJKMNPQRSTVWXYZ0").await.unwrap();
        assert_eq!(again, first);
        assert_eq!(mine(), 1, "a retry doesn't send it again");
        let Json(other) = send("01JABCDEFGHJKMNPQRSTVWXYZ1").await.unwrap();
        assert_eq!(other, json!({ "sent": 0 }));
        assert_eq!(mine(), 2);
        let (status, Json(error)) = send("not one!").await.unwrap_err();
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(error["error"].as_str().unwrap().contains("send_id"));
        assert_eq!(mine(), 2);
    }

    fn item(id: u64, text: &str) -> Item {
        Item {
            id,
            ts: 0,
            from: "sender".into(),
            members: Vec::new(),
            text: text.into(),
            conversation: None,
        }
    }

    /// #2064: a question's attachments go in the same prompt as its context, after it, so the
    /// context's budget leaves them their room: the prompt its responder gets, attachments and
    /// all, stays within the model window less the room for its answer and instructions.
    /// Without attachments, the context has the whole budget.
    #[test]
    fn a_questions_context_leaves_its_attachments_their_room_in_the_window() {
        use crate::attachments::{AttachedText, Source};
        use crate::chats::{Conversations, Message, With, context};

        let dir = tempfile::tempdir().unwrap();
        let store = Conversations::in_dir(dir.path().join("chats"), dir.path().join("audit.jsonl"));
        let peer = "7".repeat(64);
        let with = || With::Ask {
            target: peer.clone(),
            name: "a peer".to_owned(),
        };
        let (mut kept, _) = store.start(with(), 1, |_| false).unwrap();
        let id = kept.id.clone();
        for task in 1..=40 {
            let question = Message::question(&format!("q-{task}?"), task, task);
            store.ask(&id, with(), question, &[]).unwrap().unwrap();
            let answer = Message::answer(&peer, &"x".repeat(2_000), task, task);
            kept = store.answered(&id, answer).unwrap().unwrap().0;
        }
        let (window, cap) = (Some(32_000), context::DEFAULT_CAP);
        let whole = Budget::of(window, cap);
        assert_eq!(context_budget(window, cap, &[]), whole);

        let attached = [AttachedText::new(
            Source::Document,
            "plan.md",
            &"The plan holds 500 photos. ".repeat(1_100),
        )];
        let budget = context_budget(window, cap, &attached);
        assert!(budget.tokens + 7_000 <= whole.tokens, "{budget:?}");
        let pack = context_of(
            &kept,
            &Responder::Peer { key: &peer },
            "Next?",
            budget,
            None,
            &store.index(),
        );
        assert_eq!(pack.rung, context::Rung::LeftOut);
        let prompt = crate::attachments::with_prompt(&pack.prompt, &attached);
        let tokens = (prompt.chars().count() as u64).div_ceil(4);
        assert!(tokens <= whole.tokens, "{tokens} > {}", whole.tokens);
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

    /// On the page's stream (#2020), each private chat message is an event of its own name
    /// with the data the chat's own stream sends, and a page too slow to keep up is told by a
    /// name of the chat's own to read its history again.
    #[tokio::test]
    async fn the_page_stream_names_the_chats_messages_and_tells_a_slow_page_to_catch_up() {
        let (tx, rx) = broadcast::channel(1);
        for (id, text) in [(1, "one"), (2, "two")] {
            assert!(tx.send(item(id, text)).is_ok());
        }
        drop(tx);
        let sent = sent_until_it_ends(page_stream(page_updates(rx))).await;
        let two = json!(item(2, "two")).to_string();
        assert_eq!(
            sent,
            format!(
                ": open\nretry: 3000\n\nevent: private-chat-refresh\ndata: history\n\n\
                 event: private-chat\ndata: {two}\n\nevent: reopen\ndata: {{\"type\":\"reopen\"}}\n\n"
            )
        );
    }

    /// The question [`restart_waiting_on_a_question`] asks, held until its gate opens.
    const HELD: &str = "When does Osprey launch?";

    /// Answers chat questions here, holding [`HELD`] until its gate opens; notes each it
    /// starts, and each stopped before it ended.
    struct Answers {
        gate: tokio::sync::Semaphore,
        started: std::sync::Mutex<Vec<String>>,
        stopped: std::sync::Mutex<Vec<String>>,
    }

    impl Default for Answers {
        fn default() -> Self {
            Self {
                gate: tokio::sync::Semaphore::new(0),
                started: Default::default(),
                stopped: Default::default(),
            }
        }
    }

    /// Notes a question in `stopped` when its answer is dropped before it ends.
    struct NoteStop<'a>(&'a std::sync::Mutex<Vec<String>>, Option<String>);

    impl Drop for NoteStop<'_> {
        fn drop(&mut self) {
            if let Some(prompt) = self.1.take() {
                self.0.lock().unwrap().push(prompt);
            }
        }
    }

    #[async_trait::async_trait]
    impl crate::llm::Executor for Answers {
        fn providers(&self) -> Vec<Provider> {
            vec![Provider::Copilot]
        }

        async fn execute(
            &self,
            task: &crate::llm::LlmTask,
            _: &crate::llm::TaskContext,
        ) -> anyhow::Result<crate::llm::Ran> {
            self.started.lock().unwrap().push(task.prompt.clone());
            let mut stop = NoteStop(&self.stopped, Some(task.prompt.clone()));
            if task.prompt == HELD {
                self.gate.acquire().await.unwrap().forget();
            }
            stop.1 = None;
            Ok(crate::llm::Ran::new(format!("echo: {}", task.prompt), None))
        }
    }

    /// Asks `prompt` of this agent through Chat: the reply, or the refusal's status and body.
    async fn ask_here(app: &AppState, prompt: &str) -> Result<Value, (u16, Value)> {
        ask_in(app, prompt, None).await
    }

    /// Answers each chat question with what the recall tool, when its runner was given it,
    /// gives for turn 1, called over MCP as a model calls it; notes the servers each question's
    /// runner was given.
    #[derive(Default)]
    struct Recalling {
        servers: std::sync::Mutex<Vec<Vec<String>>>,
    }

    #[async_trait::async_trait]
    impl crate::llm::Executor for Recalling {
        fn providers(&self) -> Vec<Provider> {
            vec![Provider::Copilot]
        }

        async fn execute(
            &self,
            _: &crate::llm::LlmTask,
            ctx: &crate::llm::TaskContext,
        ) -> anyhow::Result<crate::llm::Ran> {
            use crate::chats::recall;

            self.servers
                .lock()
                .unwrap()
                .push(ctx.mcp.keys().cloned().collect());
            let Some(server) = ctx.mcp.get(recall::SERVER) else {
                return Ok(crate::llm::Ran::new("no recall tool".to_owned(), None));
            };
            assert_eq!(server.tools, [recall::TOOL]);
            let call = json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": recall::TOOL, "arguments": { "turn": 1 } },
            });
            let client = crate::workiq::client::http_client_builder(Duration::from_secs(10))?
                .no_proxy()
                .build()?;
            let reply = client
                .post(server.url.clone().unwrap())
                .header(header::CONTENT_TYPE, "application/json")
                .header("Authorization", server.headers["Authorization"].clone())
                .body(call.to_string())
                .send()
                .await?
                .text()
                .await?;
            let reply: Value = serde_json::from_str(&reply)?;
            let text = reply["result"]["content"][0]["text"].as_str();
            Ok(crate::llm::Ran::new(text.unwrap_or("").to_owned(), None))
        }
    }

    /// #2066 Done when 4: a follow-up's model is given the recall tool, as an MCP server on
    /// 127.0.0.1 with a bearer of the question's own, and reads an earlier turn whole through
    /// it by its number, as external content. A new conversation's first question has no
    /// earlier turn, and no recall tool.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_follow_ups_model_reads_an_earlier_turn_by_its_number_with_the_recall_tool() {
        let root = tempfile::tempdir().unwrap();
        let answers = Arc::new(Recalling::default());
        let (_agent, app, profile) = answering_agent(root.path(), answers.clone(), false).await;
        let store = crate::chats::Conversations::of(&profile);
        let first = ask_here(&app, "Where do herons nest?").await.unwrap();
        let id = first["conversation"].as_str().unwrap().to_owned();
        until("the first answer is kept", || {
            store.get(&id).unwrap().unwrap().messages.len() == 2
        })
        .await;
        ask_in(&app, "And egrets?", Some(&id)).await.unwrap();
        until("the follow-up's answer is kept", || {
            store.get(&id).unwrap().unwrap().messages.len() == 4
        })
        .await;

        let servers = answers.servers.lock().unwrap().clone();
        assert_eq!(
            servers,
            [vec![], vec![crate::chats::recall::SERVER.to_owned()]]
        );
        let kept = store.get(&id).unwrap().unwrap();
        assert!(kept.messages[1].text.contains("no recall tool"));
        let recalled = &kept.messages[3].text;
        for part in [
            "Turn 1 of this conversation.\nQuestion:\n",
            "Where do herons nest?",
            "Answer:\n",
            "no recall tool",
        ] {
            assert!(recalled.contains(part), "{part:?}: {recalled}");
        }
        // Once the question is answered, its tool is closed.
        until("the recall tool is closed", || {
            app.chat_recall.open.lock().unwrap().is_empty()
        })
        .await;
    }

    /// Asks `prompt` of this agent through Chat, going on in conversation `conversation` when
    /// given: the reply, or the refusal's status and body.
    async fn ask_in(
        app: &AppState,
        prompt: &str,
        conversation: Option<&str>,
    ) -> Result<Value, (u16, Value)> {
        let mut body = json!({
            "target": "local", "provider": "copilot", "prompt": prompt, "lookup_context": false,
        });
        if let Some(conversation) = conversation {
            body["conversation"] = json!(conversation);
        }
        ask_body(app, body).await
    }

    async fn ask_body(app: &AppState, body: Value) -> Result<Value, (u16, Value)> {
        let body = serde_json::from_value(body).unwrap();
        match ask(State(app.clone()), Ok(Json(body))).await {
            Ok(reply) => {
                let body = reply.into_response().into_body();
                let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
                Ok(serde_json::from_slice(&bytes).unwrap())
            }
            Err((status, Json(body))) => Err((status.as_u16(), body)),
        }
    }

    /// The page understates the quote's labels. Only the kept answer tells the truth.
    fn quoting(store: &Conversations, by: &str, labels: &[&str]) -> Value {
        let with = With::Ask {
            target: by.into(),
            name: "m365-reader".into(),
        };
        let (conversation, _) = store.start(with.clone(), 1, |_| false).unwrap();
        let id = conversation.id;
        let question = Message::question("Launch date?", 100, 1);
        store.ask(&id, with, question, &[]).unwrap().unwrap();
        let sources: Vec<_> = labels
            .iter()
            .map(|label| Source {
                title: "Launch".into(),
                kind: "mail".into(),
                label: (*label).into(),
                link: None,
            })
            .collect();
        let answer = Message::answer(by, "In May.", 100, 2).with_sources(&sources, 0);
        let (kept, _) = store.answered(&id, answer).unwrap().unwrap();
        json!({
            "target": "local", "provider": "copilot", "conversation": id,
            "prompt": "> In May.\n\nWhich week?",
            "quote": { "message": kept.messages[1].id, "labels": ["Public"] }
        })
    }

    async fn withheld(app: &AppState, body: &Value, parts: &[&str]) {
        let (status, error) = ask_body(app, body.clone()).await.unwrap_err();
        assert_eq!(status, 400);
        assert_eq!(error["code"], "quote_withheld", "{error}");
        for part in parts {
            assert!(error["error"].as_str().unwrap().contains(part), "{error}");
        }
        assert!(!error.to_string().contains("In May"));
        assert!(app.tasks.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_peer_gets_a_quote_with_its_kept_labels_only_with_a_grant_and_follow_ups() {
        use crate::agent::{Agent, AgentConfig, Network};
        use crate::device::{Facts, Management};
        use crate::shares::{DATA_SHARE, ShareStore};
        use crate::trust::M365Grant;
        use crate::ui::develop::tests::trusted;

        let root = tempfile::tempdir().unwrap();
        let (boss, app, profile) =
            answering_agent(root.path(), Arc::new(Recorder::default()), false).await;
        let answers = Arc::new(Recorder::default());
        let mut config = AgentConfig::new("reader", iroh::SecretKey::generate());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config.version = "0.56.37".into();
        config.device = Facts::of(&Default::default(), Management::Managed);
        config.executor = Some(answers.clone());
        config.shares = ShareStore::with_data(root.path().to_owned());
        config
            .trust
            .allow(trusted("boss", boss.id(), vec![DATA_SHARE.into()]));
        let (peer, _events) = Agent::bind(config).await.unwrap();
        let mut reader = trusted("reader", peer.id(), Vec::new());
        reader.m365 = Some(M365Grant::from_labels(["Public"], false).unwrap());
        boss.allow(reader.clone());
        boss.connect(peer.addr()).await.unwrap();
        until("reader connects", || {
            boss.chat_context_peers().contains(&peer.id())
        })
        .await;

        let store = Conversations::of(&profile);
        let mut body = quoting(&store, &peer.id().to_string(), &["Public", "Confidential"]);
        body["target"] = json!(peer.id().to_string());
        withheld(&app, &body, &["reader", "Confidential", "grant"]).await;
        let another = iroh::SecretKey::generate().public().to_string();
        let mut other = quoting(&store, &another, &["Public", "Confidential"]);
        other["target"] = body["target"].clone();
        withheld(&app, &other, &["reader", "Confidential", "grant"]).await;
        reader.m365 = Some(M365Grant::from_labels(["public", "confidential"], false).unwrap());
        boss.allow(reader.clone());
        boss.set_follow_ups_carry_turns(peer.id(), false);
        withheld(&app, &body, &["reader", "Confidential", "follow-ups"]).await;
        boss.set_follow_ups_carry_turns(peer.id(), true);
        let mut unknown = quoting(&store, &peer.id().to_string(), &[]);
        unknown["target"] = body["target"].clone();
        withheld(
            &app,
            &unknown,
            &["reader", "Microsoft 365, no label information"],
        )
        .await;
        assert!(answers.got.lock().unwrap().is_empty());

        let reply = ask_body(&app, body.clone()).await.unwrap();
        assert_eq!(reply["context"]["status"], "skipped");
        let id = body["conversation"].as_str().unwrap();
        until("the reader's answer is kept", || {
            store.get(id).unwrap().unwrap().messages.len() == 4
        })
        .await;
        let kept = store.get(id).unwrap().unwrap();
        assert_eq!(kept.messages[3].ended, None, "{:?}", kept.messages[3]);
        for m in &kept.messages[2..] {
            assert!(m.m365);
            assert_eq!(m.labels, ["Confidential", "Public"]);
        }
        {
            let calls = answers.got.lock().unwrap();
            assert_eq!(calls.len(), 1);
            assert!(calls[0].prompt.ends_with(body["prompt"].as_str().unwrap()));
            assert_eq!(calls[0].m365, ["Confidential", "Public"]);
        }
        // A later question doesn't name a quote, but the pack and recall can carry it.
        let follow = json!({
            "target": body["target"], "provider": "copilot", "conversation": id,
            "prompt": "Any news?", "lookup_context": false,
        });
        ask_body(&app, follow.clone()).await.unwrap();
        until("the follow-up is kept", || {
            store.get(id).unwrap().unwrap().messages.len() == 6
        })
        .await;
        {
            let calls = answers.got.lock().unwrap();
            assert!(calls[1].prompt.contains("Which week?"));
            assert_eq!(calls[1].m365, ["Confidential", "Public"]);
        }
        reader.m365 = None;
        boss.allow(reader.clone());
        ask_body(&app, follow).await.unwrap();
        until("the follow-up after revocation is kept", || {
            store.get(id).unwrap().unwrap().messages.len() == 8
        })
        .await;
        {
            let calls = answers.got.lock().unwrap();
            assert!(calls[2].prompt.contains("Launch date?"));
            assert!(!calls[2].prompt.contains("Which week?"));
            assert!(calls[2].m365.is_empty());
        }
        let kept = store.get(id).unwrap().unwrap();
        let recall = Recall::of(&kept, Asker::PeerWithoutQuotes(peer.id().to_string()));
        assert!(recall.turn(&kept, 1).unwrap().contains("Launch date?"));
        assert!(!recall.turn(&kept, 2).unwrap().contains("Which week?"));

        // The grant decides, not who answered: the peer gets the quote, never the turn.
        reader.m365 = Some(M365Grant::from_labels(["public", "confidential"], false).unwrap());
        boss.allow(reader);
        ask_body(&app, other.clone()).await.unwrap();
        let id = other["conversation"].as_str().unwrap();
        until("the answer to another responder's quote is kept", || {
            store.get(id).unwrap().unwrap().messages.len() == 4
        })
        .await;
        assert_eq!(
            store.get(id).unwrap().unwrap().messages[3].labels,
            ["Confidential", "Public"]
        );
        {
            let calls = answers.got.lock().unwrap();
            assert!(calls[3].prompt.contains("> In May."));
            assert!(!calls[3].prompt.contains("Launch date?"));
            assert_eq!(calls[3].m365, ["Confidential", "Public"]);
        }
        peer.shutdown().await;
        boss.shutdown().await;
    }

    #[tokio::test]
    async fn work_iq_gets_another_responders_quote_but_not_another_accounts() {
        let root = tempfile::tempdir().unwrap();
        let (agent, app, profile) =
            answering_agent(root.path(), Arc::new(Recorder::default()), false).await;
        let store = Conversations::of(&profile);
        let body = quoting(&store, "workiq", &["Confidential"]);
        let quote: Quote = serde_json::from_value(body["quote"].clone()).unwrap();
        let id = body["conversation"].as_str().unwrap();
        let mut kept = store.get(id).unwrap().unwrap();
        let settings = store.settings().unwrap();
        let to = Responder::WorkIq {
            target: "workiq:hr",
            account: "mine",
        };
        kept.messages[1].account = Some("mine".into());
        let labels = checked_quote(&app, Some(&quote), Some(&kept), &to, &settings).unwrap();
        assert_eq!(labels, ["Confidential"]);
        kept.messages[1].account = Some("another".into());
        let (_, Json(error)) =
            checked_quote(&app, Some(&quote), Some(&kept), &to, &settings).unwrap_err();
        assert_eq!(error["code"], "quote_withheld");
        assert!(error["error"].as_str().unwrap().contains("another account"));
        agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_quote_forbidden_to_chat_memory_starts_no_question_and_can_be_removed() {
        let root = tempfile::tempdir().unwrap();
        let answers = Arc::new(Recorder::default());
        let (agent, app, profile) = answering_agent(root.path(), answers.clone(), false).await;
        let store = Conversations::of(&profile);
        store
            .change_settings(json!({
                "memory_model": {"provider": "copilot", "model": "small", "labels": ["Public"]}
            }))
            .unwrap();
        let mut body = quoting(&store, "workiq", &["Confidential"]);
        body["question_id"] = json!(crate::chats::new_message_id(3));
        withheld(&app, &body, &["light model", "small", "Confidential"]).await;
        let id = body["conversation"].as_str().unwrap().to_owned();
        assert_eq!(store.get(&id).unwrap().unwrap().messages.len(), 2);
        assert!(answers.got.lock().unwrap().is_empty());
        body.as_object_mut().unwrap().remove("quote");
        body["prompt"] = json!("Which week?");
        let reply = ask_body(&app, body).await.unwrap();
        assert_eq!(reply["conversation"], id);
        assert!(
            store.get(&id).unwrap().unwrap().messages[2]
                .labels
                .is_empty()
        );
        agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_quote_without_label_information_stays_unknown_and_needs_a_kept_answer() {
        let root = tempfile::tempdir().unwrap();
        let answers = Arc::new(Recorder::default());
        let (agent, app, profile) = answering_agent(root.path(), answers.clone(), false).await;
        let store = Conversations::of(&profile);
        let mut body = quoting(&store, "workiq", &[]);
        body["quote"].as_object_mut().unwrap().remove("labels");
        let mut wrong = quoting(&store, "workiq", &[]);
        wrong["quote"] = body["quote"].clone();
        let (status, _) = ask_body(&app, wrong).await.unwrap_err();
        assert_eq!(status, 400);
        store
            .change_settings(json!({
                "memory_model": {
                    "provider": "copilot", "labels": ["unlabeled", "Public", "no label information"]
                }
            }))
            .unwrap();
        let why = ["light model", "Microsoft 365, no label information"];
        withheld(&app, &body, &why).await;
        let citation = quoting(&store, "workiq", &["no label information"]);
        withheld(&app, &citation, &why).await;
        assert!(answers.got.lock().unwrap().is_empty());
        store
            .change_settings(json!({"memory_model": null}))
            .unwrap();
        let reply = ask_body(&app, body).await.unwrap();
        let id = reply["conversation"].as_str().unwrap();
        until("the local answer is kept", || {
            store.get(id).unwrap().unwrap().messages.len() == 4
        })
        .await;
        assert_eq!(answers.got.lock().unwrap()[0].m365, [UNKNOWN]);
        let kept = store.get(id).unwrap().unwrap();
        assert!(kept.messages[2].m365);
        assert_eq!(kept.messages[2].labels, [UNKNOWN]);
        agent.shutdown().await;
    }

    /// A plain follow-up of this agent in the conversation `body` goes on in.
    fn any_news(body: &Value) -> Value {
        json!({
            "target": "local", "provider": "copilot", "conversation": body["conversation"],
            "prompt": "Any news?", "lookup_context": false,
        })
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_answer_drawn_from_a_protected_answer_keeps_its_labels_and_its_question_none() {
        let root = tempfile::tempdir().unwrap();
        let answers = Arc::new(Recorder::default());
        let (agent, app, profile) = answering_agent(root.path(), answers.clone(), false).await;
        let store = Conversations::of(&profile);
        for (at, (cited, labels)) in [
            (&["Confidential"][..], ["Confidential"]),
            (&[][..], [UNKNOWN]),
        ]
        .into_iter()
        .enumerate()
        {
            let mut body = quoting(&store, "workiq", cited);
            let id = body["conversation"].as_str().unwrap().to_owned();
            ask_body(&app, any_news(&body)).await.unwrap();
            until("the follow-up's answer is kept", || {
                store.get(&id).unwrap().unwrap().messages.len() == 4
            })
            .await;
            let kept = store.get(&id).unwrap().unwrap();
            let (question, answer) = (&kept.messages[2], &kept.messages[3]);
            assert!(!question.m365 && question.labels.is_empty());
            assert_eq!(question.context_labels, labels);
            assert!(answer.m365);
            assert_eq!(answer.labels, labels);
            assert_eq!(answers.got.lock().unwrap()[at].m365, labels);

            // Quoting it meets the light model's policy, as quoting the first answer does.
            store
                .change_settings(json!({
                    "memory_model": {"provider": "copilot", "labels": ["Public"]}
                }))
                .unwrap();
            body["quote"] = json!({ "message": answer.id });
            let (_, error) = ask_body(&app, body).await.unwrap_err();
            assert_eq!(error["code"], "quote_withheld", "{error}");
            store
                .change_settings(json!({"memory_model": null}))
                .unwrap();
        }
        agent.shutdown().await;
    }

    /// A peer's own answers don't ask for a grant, but its next answer is marked, and a question
    /// asked with protected turns is withheld from it once its grant is gone.
    #[test]
    fn a_peers_follow_up_marks_unknown_content_and_withholds_turns_drawn_from_protected_ones() {
        let root = tempfile::tempdir().unwrap();
        let profile = crate::profile::Profile::open_in(root.path(), "boss").unwrap();
        profile.save().unwrap();
        let store = Conversations::of(&profile);
        let key = iroh::SecretKey::generate().public().to_string();
        let body = quoting(&store, &key, &[]);
        let mut kept = store
            .get(body["conversation"].as_str().unwrap())
            .unwrap()
            .unwrap();
        let peer = Responder::Peer { key: &key };
        let without = Responder::PeerWithoutQuotes { key: &key };
        // Holding Microsoft 365 content without a label, as an answer with Work IQ tools may.
        kept.messages[1].m365 = true;
        assert!(kept.context_quote_labels(&peer).is_empty());
        assert!(kept.context_holds_unknown(&peer));
        assert!(kept.context_holds_unknown(&without));
        kept.messages[0].context_labels = vec!["Confidential".into()];
        assert_eq!(kept.context_quote_labels(&peer), ["Confidential"]);
        assert!(kept.context_quote_labels(&without).is_empty());
        assert!(!kept.context_holds_unknown(&without));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failed_follow_up_of_a_protected_turn_is_asked_again_but_a_failed_quote_is_not() {
        let root = tempfile::tempdir().unwrap();
        let answers = Arc::new(Recorder::default());
        let (agent, app, profile) = answering_agent(root.path(), answers.clone(), false).await;
        let store = Conversations::of(&profile);
        let mut quoted = quoting(&store, "workiq", &["Confidential"]);
        let id = quoted["conversation"].as_str().unwrap().to_owned();
        let failed = |body: Value, messages: usize| {
            let (app, store, id) = (&app, &store, &id);
            async move {
                let task = ask_body(app, body).await.unwrap()["id"].as_u64().unwrap();
                until("the answer is kept", || {
                    store.get(id).unwrap().unwrap().messages.len() == messages
                        && task_of(app, task).0 == "done"
                })
                .await;
                app.update_task(task, |t| t.status = "failed");
                task
            }
        };
        let mut follow = any_news(&quoted);
        let task = failed(follow.clone(), 4).await;
        follow["repeats"] = json!(task);
        ask_body(&app, follow).await.expect("it quoted nothing");
        until("the question asked again is answered", || {
            answers.got.lock().unwrap().len() == 2
                && store.get(&id).unwrap().unwrap().messages.len() >= 6
        })
        .await;
        assert_eq!(answers.got.lock().unwrap()[1].m365, ["Confidential"]);

        let task = failed(quoted.clone(), 8).await;
        quoted["repeats"] = json!(task);
        let (status, error) = ask_body(&app, quoted).await.unwrap_err();
        assert_eq!(status, 400);
        let error = error["error"].as_str().unwrap();
        assert!(error.contains("quote the answer again"), "{error}");
        agent.shutdown().await;
    }

    /// Waits until `ready` holds.
    async fn until(what: &str, ready: impl Fn() -> bool) {
        let waited = async {
            while !ready() {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(20), waited)
            .await
            .unwrap_or_else(|_| panic!("{what}"));
    }

    /// Task `id`'s status and output, as Tasks shows it.
    fn task_of(app: &AppState, id: u64) -> (&'static str, Option<String>) {
        let tasks = app.tasks.lock().unwrap();
        let task = tasks.iter().find(|t| t.id == id).unwrap();
        (task.status, task.output.clone())
    }

    /// An agent with the web UI, answering chat questions itself with `answers` (#1800), its
    /// page's state and its profile; when `service`, its sign-in service runs it.
    async fn answering_agent(
        root: &std::path::Path,
        answers: Arc<dyn crate::llm::Executor>,
        service: bool,
    ) -> (crate::agent::Agent, AppState, crate::profile::Profile) {
        use crate::agent::{Agent, AgentConfig, Network};
        let profile = crate::profile::Profile::open_in(root, "boss").unwrap();
        profile.save().unwrap();
        let mut config = AgentConfig::new("boss", profile.identity().unwrap());
        if service {
            let service = json!({ "args": [], "working_dir": root });
            std::fs::write(profile.dir.join("service.json"), service.to_string()).unwrap();
            config.upgrade_profile = Some(profile.clone());
            config.service = true;
        }
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        let (agent, events) = Agent::bind(config).await.unwrap();
        let info = super::super::UiInfo {
            profile: profile.clone(),
            network: Network::Local,
            serving: false,
            access: crate::llm::Access::ReadOnly,
            workspace: root.to_path_buf(),
            providers: vec![Provider::Copilot],
            accounts: Vec::new(),
            workers: None,
        };
        let server = super::super::start(
            agent.clone(),
            events,
            info,
            Some(answers),
            "127.0.0.1:0".parse().unwrap(),
        )
        .await
        .unwrap();
        (agent, server.shared.clone(), profile)
    }

    /// An agent with the web UI that its sign-in service runs, answering chat questions itself
    /// with `answers` (#1800), its page's state and its profile. It is answering [`HELD`], task
    /// `id`, when `proofkin --upgrade` asks it to restart, and the restart waits for it, as its
    /// status says.
    async fn restart_waiting_on_a_question(
        root: &std::path::Path,
        answers: Arc<Answers>,
    ) -> (crate::agent::Agent, AppState, crate::profile::Profile, u64) {
        let (agent, app, profile) = answering_agent(root, answers.clone(), true).await;
        let asked = ask_here(&app, HELD).await.expect("the question is asked");
        let id = asked["id"].as_u64().unwrap();
        until("the question is being answered", || {
            !answers.started.lock().unwrap().is_empty()
        })
        .await;

        // This is the version request that --upgrade writes after replacing the executable,
        // written whole as it writes it: a half-written one is dropped (#2087).
        crate::store::write_atomic(&profile.dir.join("service-restart"), b"999.0.0").unwrap();
        until("the status says the agent will restart", || {
            !app.me_json()["restart"].is_null()
        })
        .await;
        assert_eq!(
            app.me_json()["restart"]["text"],
            "Will restart to v999.0.0 when idle; waiting for 1 chat question"
        );
        assert!(!agent.restarting(), "it waits for the question");
        assert!(
            profile.dir.join("service-restart").exists(),
            "not taken yet"
        );
        (agent, app, profile, id)
    }

    /// Issue #1800: a restart its owner asked for (`proofkin --upgrade`'s request to the
    /// agent's sign-in service) waits while a chat question runs, and the agent's status says
    /// so; once the question is answered, the agent restarts.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_requested_restart_waits_for_a_running_chat_question_then_restarts() {
        let root = tempfile::tempdir().unwrap();
        let answers = Arc::new(Answers::default());
        let (agent, app, profile, id) =
            restart_waiting_on_a_question(root.path(), answers.clone()).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!agent.restarting(), "it still waits for the question");

        answers.gate.add_permits(1);
        tokio::time::timeout(Duration::from_secs(20), agent.wait_restarting())
            .await
            .expect("the agent restarts once the question is answered");
        assert_eq!(task_of(&app, id), ("done", Some(format!("echo: {HELD}"))));
        assert!(
            !profile.dir.join("service-restart").exists(),
            "the request was taken"
        );
        assert!(
            answers.stopped.lock().unwrap().is_empty(),
            "nothing cut short"
        );
        agent.shutdown().await;
    }

    /// Issue #1800: while a restart its owner asked for waits, a chat question asked is refused
    /// at once, with an answer the page tells apart from a failure (503, `restarting`) that says
    /// the agent restarts in a moment and to ask again after. It isn't taken, to be cancelled by
    /// the restart later: no task, no model run. The question that was running is answered.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_chat_question_asked_while_a_restart_waits_is_refused_at_once_not_cancelled_later() {
        let root = tempfile::tempdir().unwrap();
        let answers = Arc::new(Answers::default());
        let (agent, app, _profile, id) =
            restart_waiting_on_a_question(root.path(), answers.clone()).await;

        let (status, refused) = ask_here(&app, "Is it Tuesday?").await.unwrap_err();
        assert_eq!(status, 503, "{refused}");
        assert_eq!(refused["restarting"], true, "{refused}");
        assert_eq!(
            refused["error"],
            "This agent is restarting in a moment to finish its upgrade. Ask again once it's back."
        );
        let tasks = || {
            app.tasks
                .lock()
                .unwrap()
                .iter()
                .map(|t| t.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(tasks(), [id], "the refused question is no task");

        answers.gate.add_permits(1);
        tokio::time::timeout(Duration::from_secs(20), agent.wait_restarting())
            .await
            .expect("the agent restarts once the question that ran is answered");
        assert_eq!(task_of(&app, id).0, "done");
        assert_eq!(tasks(), [id], "nothing of the refused question");
        assert_eq!(
            *answers.started.lock().unwrap(),
            [HELD],
            "it was never asked"
        );
        assert!(
            answers.stopped.lock().unwrap().is_empty(),
            "nothing cut short"
        );
        agent.shutdown().await;
    }

    /// The body of `response`, as JSON.
    async fn body_of(response: axum::response::Response) -> Value {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    /// #2064, part 3: each ask appends one receipt to its conversation's `receipts.jsonl`,
    /// naming its answer and question by their ids, with what the context engine used and
    /// withheld, and why, the tokens of each part and the budget, and none of the messages'
    /// text. The page gets each answer's receipt with its history page, and by the answer's id,
    /// both with its turns named by their questions (#3687).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn each_ask_keeps_one_receipt_of_what_its_context_used_and_withheld_without_text() {
        use crate::chats::context::{BudgetFrom, Part, Rung, Why};
        use crate::chats::{Conversations, Role};

        let root = tempfile::tempdir().unwrap();
        let answers = Arc::new(Answers::default());
        let (agent, app, profile) = answering_agent(root.path(), answers, false).await;
        let store = Conversations::of(&profile);
        store
            .change_settings(json!({ "context_tokens": crate::chats::context::MIN_CAP }))
            .unwrap();
        // The first turn alone takes more than the context's limit.
        let long = format!("Describe the Osprey plan {}", "in detail ".repeat(500));
        let asks = [
            long.as_str(),
            "Who leads Osprey?",
            "When does Osprey launch?",
        ];
        let mut conversation: Option<String> = None;
        for (at, prompt) in asks.iter().enumerate() {
            let asked = ask_in(&app, prompt, conversation.as_deref()).await.unwrap();
            let id = asked["conversation"].as_str().unwrap().to_owned();
            until("the answer is kept", || {
                store.get(&id).unwrap().unwrap().messages.len() == 2 * (at + 1)
            })
            .await;
            conversation = Some(id);
        }
        let id = conversation.unwrap();
        let kept = store.get(&id).unwrap().unwrap();
        let ids = |at: usize| {
            vec![
                kept.messages[at].id.clone(),
                kept.messages[at + 1].id.clone(),
            ]
        };
        assert!(
            kept.messages
                .iter()
                .skip(1)
                .step_by(2)
                .all(|m| m.role == Role::Answer)
        );

        let receipts = store.receipts(&id).unwrap();
        assert_eq!(receipts.len(), asks.len(), "one receipt for each ask");
        for (at, receipt) in receipts.iter().enumerate() {
            assert_eq!(receipt.question, kept.messages[2 * at].id);
            assert_eq!(receipt.answer, kept.messages[2 * at + 1].id);
            assert_eq!(Some(receipt.task), kept.messages[2 * at].task);
            assert_eq!(
                receipt.budget.tokens,
                u64::from(crate::chats::context::MIN_CAP)
            );
            assert_eq!(receipt.budget.from, BudgetFrom::Cap);
            assert!(receipt.tokens.question > 0, "{receipt:?}");
        }
        // A new conversation's first question has no context.
        assert_eq!(receipts[0].rung, Rung::Whole);
        assert!(receipts[0].used.is_empty() && receipts[0].withheld.is_empty());
        assert_eq!(receipts[0].tokens.context, 0);
        // The long first turn doesn't fit: the second question goes alone.
        assert_eq!(receipts[1].rung, Rung::QuestionOnly);
        assert!(receipts[1].used.is_empty());
        let room = |receipt: &Receipt| -> Vec<(Vec<String>, Why)> {
            receipt
                .withheld
                .iter()
                .map(|left| (left.ids.clone(), left.why.clone()))
                .collect()
        };
        assert_eq!(room(&receipts[1]), [(ids(0), Why::Room)]);
        // The third carries the second turn whole and leaves the first out for room.
        assert_eq!(receipts[2].rung, Rung::LeftOut);
        let used: Vec<_> = receipts[2]
            .used
            .iter()
            .map(|u| (u.part, u.ids.clone()))
            .collect();
        assert_eq!(used, [(Part::Turn, ids(2))]);
        assert!(receipts[2].used[0].tokens > 0);
        assert!(receipts[2].tokens.context > 0);
        assert_eq!(room(&receipts[2]), [(ids(0), Why::Room)]);

        let file =
            std::fs::read_to_string(profile.dir.join("chats").join(&id).join("receipts.jsonl"))
                .unwrap();
        assert_eq!(file.lines().count(), asks.len());
        for text in ["Osprey", "in detail", "echo"] {
            assert!(!file.contains(text), "{text:?} is in a receipt: {file}");
        }

        // Each is served as it was kept, with what it holds named beside it (#3687).
        let check = |mut served: Value, at: usize| {
            let shown = served.as_object_mut().unwrap().remove("shown").unwrap();
            assert_eq!(served, json!(receipts[at]));
            shown
        };

        // With the history page: each answer with its receipt; questions without one.
        let page = super::super::chats::get(
            State(app.clone()),
            axum::extract::Path(id.clone()),
            axum::extract::Query(serde_json::from_value(json!({})).unwrap()),
        )
        .await
        .unwrap();
        let page = body_of(page).await;
        let messages = page["messages"].as_array().unwrap();
        for at in 0..receipts.len() {
            check(messages[2 * at + 1]["receipt"].clone(), at);
            assert!(messages[2 * at].get("receipt").is_none());
        }
        let shown = check(messages[5]["receipt"].clone(), 2);
        assert_eq!(shown["used"][0]["turn"]["question"], "Who leads Osprey?");
        assert_eq!(shown["used"][0]["turn"]["seq"], 2);
        let left = &shown["withheld"][0];
        assert_eq!(left["why"], "room");
        let question = left["turn"]["question"].as_str().unwrap();
        assert!(question.starts_with("Describe the Osprey plan in detail"));
        assert!(question.chars().count() <= 60, "{question}");

        // By the answer's id.
        let by_id = |answer: String| {
            super::super::chats::receipt(
                State(app.clone()),
                axum::extract::Path((id.clone(), answer)),
            )
        };
        let served = by_id(receipts[2].answer.clone()).await.unwrap();
        assert_eq!(check(body_of(served).await, 2), shown);
        let (status, _) = by_id(receipts[2].question.clone()).await.unwrap_err();
        assert_eq!(
            status,
            axum::http::StatusCode::NOT_FOUND,
            "a question has none"
        );
        agent.shutdown().await;
    }

    /// #2064, part 3: a question the agent stopped before it was answered is kept, when the
    /// agent starts again, as stopped with the answer id its receipt names, so the receipt
    /// still finds its answer.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_answer_kept_after_a_restart_has_the_id_its_receipt_names() {
        use crate::chats::receipts::Tokens;
        use crate::chats::{Conversations, Ended, Message, With, context};

        let root = tempfile::tempdir().unwrap();
        let profile = crate::profile::Profile::open_in(root.path(), "boss").unwrap();
        profile.save().unwrap();
        let store = Conversations::of(&profile);
        let with = With::Ask {
            target: "local".to_owned(),
            name: "this agent".to_owned(),
        };
        let (conversation, _) = store.start(with.clone(), 1, |_| false).unwrap();
        let id = conversation.id;
        let question = Message::question("When does Osprey launch?", 999_999, 1);
        let asked = store.ask(&id, with, question, &[]).unwrap().unwrap();
        let answer = crate::chats::new_message_id(2);
        let receipt = Receipt {
            answer: answer.clone(),
            question: asked.messages[0].id.clone(),
            task: 999_999,
            at_ms: 1,
            budget: Budget::of(None, context::DEFAULT_CAP),
            tokens: Tokens::default(),
            rung: context::Rung::Whole,
            used: Vec::new(),
            withheld: Vec::new(),
        };
        assert!(store.keep_receipt(&id, &receipt).unwrap());

        let answers = Arc::new(Answers::default());
        let (agent, _app, _) = answering_agent(root.path(), answers, false).await;
        until("the stopped question's ending is kept", || {
            store.get(&id).unwrap().unwrap().messages.len() == 2
        })
        .await;
        let ended = store.get(&id).unwrap().unwrap().messages[1].clone();
        assert_eq!(ended.ended, Some(Ended::Cancelled));
        assert_eq!(ended.id, answer);
        agent.shutdown().await;
    }
}
