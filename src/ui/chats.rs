//! The owner's routes for their kept chat conversations (#1744, see [`crate::chats`]): those
//! at hand and archived, one with all its messages and the images sent with them, renaming
//! and pinning one, archiving and restoring it, deleting it with undo, a search over their
//! titles and messages, and the retention setting. Like every route of the web UI's API but
//! the sign-in ones, they answer only the owner's own session: no peer, and no agent connected
//! over MCP or A2A, lists, reads or searches a conversation.
//!
//! What an ask and a private message keep in their conversation, and how an ask's answer is
//! kept once it comes, is here too (see [`keep_question`], [`keep_private`] and [`follow`]).
//! An answer kept from a responder on the owner's own agent then gets the next steps it points
//! to in Microsoft 365 proposed (see [`super::chat_actions`]).
//! The page is told a conversation changed by its id alone, never what it says. A deleted
//! conversation is removed from the disk when its undo time ends, and the retention runs
//! hourly, whether the page is opened again or not (see [`watch`]).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::Context;
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::chat::no_store;
use super::{ApiError, AppState, Shared, TaskView, bad_request, internal, now_ms};
use crate::agent::PrivateChat;
use crate::chats::{self, Conversation, Conversations, Ended, Message, Settings, With};
use crate::images::NewImage;

/// How often the retention runs while the owner has one.
const RETENTION_EVERY_MS: u64 = 60 * 60 * 1000;

/// The asks whose answer is coming, and what wakes the [`watch`].
#[derive(Default)]
pub(super) struct Chats {
    /// The asks whose answer is coming, by their task's id.
    asking: Mutex<HashMap<u64, Asking>>,
    /// Told when a conversation is deleted or the retention changes.
    changed: Arc<Notify>,
    /// The next steps being proposed and the actions being made (see [`super::chat_actions`]).
    pub(super) actions: super::chat_actions::Busy,
    /// The plans being drafted for cards, and where the cards of the owner's other tools reach
    /// (see [`super::chat_tools`]).
    pub(super) tools: super::chat_tools::Tools,
}

/// An ask whose answer is coming: its conversation, and the responder asked.
struct Asking {
    conversation: String,
    target: String,
    /// Its answer may hold Microsoft 365 content.
    m365: bool,
}

impl Chats {
    fn asking(&self) -> MutexGuard<'_, HashMap<u64, Asking>> {
        self.asking.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The conversations an answer is coming in, or an action is being made in: they aren't
    /// archived.
    fn answering(&self) -> HashSet<String> {
        let mut busy: HashSet<String> = self
            .asking()
            .values()
            .map(|asking| asking.conversation.clone())
            .collect();
        busy.extend(self.actions.making_in());
        busy
    }
}

fn now() -> u64 {
    u64::try_from(now_ms()).unwrap_or(u64::MAX)
}

fn refused(e: anyhow::Error) -> ApiError {
    bad_request(format!("{e:#}"))
}

fn not_found() -> ApiError {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": "there is no such conversation" })),
    )
}

/// Tells the owner's pages that conversation `id` changed: its id alone.
pub(super) fn told(s: &Shared, id: &str) {
    s.send(json!({ "type": "chats", "conversation": id }));
}

fn find(s: &Shared, id: &str) -> Result<Conversation, ApiError> {
    if !chats::is_id(id) {
        return Err(not_found());
    }
    Conversations::of(&s.info.profile)
        .get(id)
        .map_err(internal)?
        .ok_or_else(not_found)
}

/// Conversation `id`, which an ask goes on in: an Ask an agent conversation at hand, with
/// room for a question and its answer.
pub(super) fn open(s: &Shared, id: &str) -> Result<Conversation, ApiError> {
    let conversation = find(s, id)?;
    if conversation.archived_ms.is_some() {
        return Err(bad_request(
            "this conversation is archived: restore it to go on",
        ));
    }
    if matches!(conversation.with, With::Private { .. }) {
        return Err(bad_request(
            "this is a private chat: send its members a private message to go on",
        ));
    }
    conversation.check_room().map_err(refused)?;
    Ok(conversation)
}

/// The conversation at hand that Work IQ responder `target` answered ask `task` in for
/// `account` (see [`chats::account_key`]), as the page named it by that task before
/// conversations were kept; refused as no longer available when there is none.
pub(super) fn with_turn(
    s: &Shared,
    task: u64,
    target: &str,
    account: &str,
) -> Result<Conversation, ApiError> {
    let conversation = Conversations::of(&s.info.profile)
        .with_task(task)
        .map_err(internal)?
        .filter(|conversation| conversation.answered_for(task, target, account))
        .ok_or_else(|| {
            bad_request(
                "This Microsoft 365 conversation is no longer available. Start a new conversation.",
            )
        })?;
    conversation.check_room().map_err(refused)?;
    Ok(conversation)
}

/// Refused, saying why, when a new conversation couldn't be started now (see
/// [`Conversations::check_room`]).
pub(super) fn check_room(s: &Shared) -> Result<(), ApiError> {
    let answering = s.chats.answering();
    Conversations::of(&s.info.profile)
        .check_room(|id| answering.contains(id))
        .map_err(refused)
}

/// An ask, as its conversation keeps it.
pub(super) struct Ask<'a> {
    /// The responder, as `POST /api/chat/ask` names it, and its name.
    pub(super) target: &'a str,
    pub(super) name: String,
    pub(super) question: &'a str,
    /// The task it runs as, under Tasks.
    pub(super) task: u64,
    pub(super) images: &'a [NewImage],
    /// The text of the documents, topics and links attached to it (#1840), kept beside its
    /// images.
    pub(super) attached: &'a [crate::attachments::AttachedText],
    /// Its answer may hold Microsoft 365 content.
    pub(super) m365: bool,
}

/// Keeps `ask`'s question in the conversation it goes on in (`going_on`, see [`open`]) or a
/// new one, and follows its task until it ends to keep its answer (see [`follow`]). Returns
/// the conversation's id and the id of another one archived to make room for it; none when
/// the question couldn't be kept, which the feed says, never with what was asked.
pub(super) fn keep_question(
    s: &AppState,
    going_on: Option<&Conversation>,
    ask: Ask,
) -> (Option<String>, Option<String>) {
    let store = Conversations::of(&s.info.profile);
    let with = With::Ask {
        target: ask.target.to_owned(),
        name: ask.name,
    };
    let at = now();
    let kept = (|| -> anyhow::Result<(String, Option<String>)> {
        let (id, archived) = match going_on {
            Some(conversation) => (conversation.id.clone(), None),
            None => {
                let answering = s.chats.answering();
                let (conversation, archived) =
                    store.start(with.clone(), at, |id| answering.contains(id))?;
                (conversation.id, archived)
            }
        };
        let question = Message::question(ask.question, ask.task, at);
        store
            .ask_with(&id, with, question, ask.images, ask.attached)?
            .context("the conversation is no longer at hand")?;
        Ok((id, archived))
    })();
    match kept {
        Ok((id, archived)) => {
            follow(s, &id, ask.task, ask.target, ask.m365);
            told(s, &id);
            if let Some(other) = &archived {
                told(s, other);
            }
            (Some(id), archived)
        }
        Err(e) => {
            s.system(
                "warn",
                format!(
                    "A question couldn't be kept in its conversation: {e:#}. Its answer is under \
                     Tasks."
                ),
            );
            (None, None)
        }
    }
}

/// Follows ask `task` in conversation `conversation` until its task ends, then keeps there
/// how it ended (see [`keep_ending`]), unless it is kept already. The conversation is
/// answering meanwhile: it isn't archived.
fn follow(s: &AppState, conversation: &str, task: u64, target: &str, m365: bool) {
    s.chats.asking().insert(
        task,
        Asking {
            conversation: conversation.to_owned(),
            target: target.to_owned(),
            m365,
        },
    );
    let s = s.clone();
    tokio::spawn(async move {
        loop {
            // Made before looking, so a change in between still wakes it.
            let changed = s.changed.notified();
            tokio::pin!(changed);
            let ended = {
                let tasks = s.tasks.lock().unwrap();
                tasks
                    .iter()
                    .find(|t| t.id == task)
                    .map(|t| (t.status != "running").then(|| t.clone()))
            };
            match ended {
                Some(Some(view)) => {
                    keep_ending(&s, task, &view);
                    break;
                }
                Some(None) => {}
                // Let go of before it ended: there is nothing to keep.
                None => break,
            }
            tokio::select! {
                () = &mut changed => {}
                () = s.agent.wait_stopped() => break,
            }
        }
        s.chats.asking().remove(&task);
    });
}

/// Keeps how ask `task` ended, as its task `view` says, in its conversation (see [`ending`]).
fn keep_ending(s: &AppState, task: u64, view: &TaskView) {
    let Some((conversation, target, m365)) = s
        .chats
        .asking()
        .get(&task)
        .map(|a| (a.conversation.clone(), a.target.clone(), a.m365))
    else {
        return;
    };
    keep_answer(s, &conversation, ending(&target, task, view, m365, now()));
}

/// How ask `task` to responder `target` ended at `at`, as its task `view` says: its answer,
/// with Microsoft 365's citations (holding Microsoft 365 content when `m365`), or why none
/// came.
fn ending(target: &str, task: u64, view: &TaskView, m365: bool, at: u64) -> Message {
    let output = view.output.as_deref().unwrap_or_default();
    match view.status {
        "done" => {
            let answer = Message::answer(target, output, task, at).with_model(view.model.clone());
            match &view.workiq_ask {
                Some(workiq) => answer.with_sources(&workiq.sources, workiq.withheld),
                None => answer.holding_m365(m365),
            }
        }
        "cancelled" => {
            let why = Some(output)
                .filter(|o| !o.is_empty())
                .unwrap_or("Stopped before it was answered.");
            Message::ended(target, Ended::Cancelled, why, task, at)
        }
        _ => {
            let why = Some(output)
                .filter(|o| !o.is_empty())
                .unwrap_or("It couldn't be answered.");
            Message::ended(target, Ended::Failed, why, task, at)
        }
    }
}

/// Keeps, in the conversations at hand and archived, how the questions the agent stopped
/// before answering ended, as their tasks say (cancelled with the agent, as a rule): their
/// asks don't outlive the agent, so nothing else would. A question still followed, or whose
/// task still runs, is left to its ask. Each ending is kept as of when its task ended, else
/// as of the conversation's last activity: the agent starting again isn't activity, so it
/// moves no conversation up the list nor puts off its retention. An answer is kept as the
/// responder its task asked, as its ask would have, not the one the conversation's latest
/// question asked: a follow-up carries a turn back only to the peer that answered it (#2061).
fn settle(s: &AppState) {
    let store = Conversations::of(&s.info.profile);
    let kept = store.list().and_then(|mut all| {
        all.extend(store.archived()?);
        Ok(all)
    });
    let conversations = match kept {
        Ok(conversations) => conversations,
        Err(e) => {
            s.system(
                "warn",
                format!(
                    "The chat conversations couldn't be read to keep how the questions the \
                     agent stopped before answering ended: {e:#}"
                ),
            );
            return;
        }
    };
    for conversation in conversations {
        let With::Ask { target, .. } = &conversation.with else {
            continue;
        };
        let active = conversation.last_activity_ms();
        for task in conversation.unanswered() {
            if s.chats.asking().contains_key(&task) {
                continue;
            }
            let view = s
                .tasks
                .lock()
                .unwrap()
                .iter()
                .find(|t| t.id == task)
                .cloned();
            let message = match view {
                Some(view) if view.status == "running" => continue,
                Some(view) => {
                    let ended = view.finished_ms.and_then(|at| u64::try_from(at).ok());
                    let asked = view
                        .chat
                        .as_ref()
                        .map_or(target.as_str(), |c| c.target.as_str());
                    ending(asked, task, &view, false, ended.unwrap_or(active))
                }
                None => Message::ended(target, Ended::Cancelled, super::STOPPED, task, active),
            };
            keep_answer(s, &conversation.id, message);
        }
    }
}

/// Keeps `message`, how a question ended, in conversation `id`, unless it is kept already;
/// the feed says when it can't be, never what it says. An answer newly kept from a responder
/// on the owner's own agent then gets its next steps proposed (see [`super::chat_actions`]).
pub(super) fn keep_answer(s: &AppState, id: &str, message: Message) {
    let proposes = super::chat_actions::proposes(&message);
    match Conversations::of(&s.info.profile).answered(id, message) {
        Ok(Some((_, true))) => {
            told(s, id);
            if let Some(task) = proposes {
                super::chat_actions::propose_after(s, id, task);
            }
        }
        Ok(_) => {}
        Err(e) => s.system(
            "warn",
            format!("An answer couldn't be kept in its conversation: {e:#}. It is under Tasks."),
        ),
    }
}

/// Keeps private chat `message` in its members' conversation (see
/// [`Conversations::keep_private`]). Returns its id; none when it couldn't be kept, which
/// the feed says, never with what the message says.
pub(super) fn keep_private(s: &Shared, message: &PrivateChat) -> Option<String> {
    let members = message.members.iter().map(ToString::to_string).collect();
    let from = (message.from != s.agent.id()).then(|| message.from.to_string());
    let at = now();
    let kept = Message::private(from.as_deref(), &message.text, at);
    let answering = s.chats.answering();
    match Conversations::of(&s.info.profile)
        .keep_private(members, kept, at, |id| answering.contains(id))
    {
        Ok((conversation, archived)) => {
            told(s, &conversation.id);
            if let Some(other) = &archived {
                told(s, other);
            }
            Some(conversation.id)
        }
        Err(e) => {
            s.system(
                "warn",
                format!(
                    "A private message couldn't be kept in its conversation: {e:#}. It shows until \
                     the agent restarts."
                ),
            );
            None
        }
    }
}

/// A conversation as a list shows it: its summary, and whether an answer is coming in it
/// (`answering`).
fn listed(conversation: &Conversation, answering: &HashSet<String>) -> Value {
    let mut listed = serde_json::to_value(conversation.summary()).unwrap_or_else(|_| json!({}));
    listed["answering"] = json!(answering.contains(&conversation.id));
    listed
}

/// A conversation with all its messages, as the page shows it: when it was last active,
/// whether an answer is coming in it, the images sent with its questions, each with the
/// link that serves it, the next steps its answers offer (`actions`, see
/// [`super::chat_actions`]) and the answers (by their tasks) whose next steps are being proposed
/// (`proposing`).
fn view(s: &Shared, conversation: &Conversation) -> Value {
    let mut view = serde_json::to_value(conversation).unwrap_or_else(|_| json!({}));
    view["last_activity_ms"] = json!(conversation.last_activity_ms());
    view["answering"] = json!(s.chats.answering().contains(&conversation.id));
    view["actions"] = super::chat_actions::shown(s, conversation);
    view["proposing"] = json!(s.chats.actions.proposing_in(&conversation.id));
    if let Some(messages) = view["messages"].as_array_mut() {
        for (at, (message, kept)) in messages.iter_mut().zip(&conversation.messages).enumerate() {
            if !kept.images.is_empty() {
                let base = format!(
                    "/api/chat/conversations/{}/messages/{at}/images",
                    conversation.id
                );
                message["images"] = json!(crate::images::shown(&kept.images, &base));
            }
        }
    }
    view
}

fn limits() -> Value {
    json!({
        "at_hand": chats::MAX_AT_HAND,
        "archived": chats::MAX_ARCHIVED,
        "messages": chats::MAX_MESSAGES,
        "message_chars": chats::MAX_MESSAGE_CHARS,
        "retention_days": chats::MAX_RETENTION_DAYS,
    })
}

/// `GET /api/chat/conversations`: the conversations at hand, the latest active first, each
/// with its title, who it is with, when it was last active and whether an answer is coming;
/// how conversations are kept (`kept`), the owner's `settings` and the `limits`.
pub(super) async fn list(State(s): State<AppState>) -> Result<Response, ApiError> {
    let store = Conversations::of(&s.info.profile);
    let kept = store.kept(now()).map_err(internal)?;
    let answering = s.chats.answering();
    let conversations: Vec<Value> = store
        .list()
        .map_err(internal)?
        .iter()
        .map(|conversation| listed(conversation, &answering))
        .collect();
    let settings = store.settings().map_err(internal)?;
    Ok(no_store(Json(json!({
        "conversations": conversations,
        "kept": kept,
        "settings": settings,
        "limits": limits(),
    })))
    .into_response())
}

/// `GET /api/chat/archive`: the archived conversations, the latest active first, and how
/// conversations are kept.
pub(super) async fn list_archived(State(s): State<AppState>) -> Result<Response, ApiError> {
    let store = Conversations::of(&s.info.profile);
    let kept = store.kept(now()).map_err(internal)?;
    let answering = s.chats.answering();
    let conversations: Vec<Value> = store
        .archived()
        .map_err(internal)?
        .iter()
        .map(|conversation| listed(conversation, &answering))
        .collect();
    Ok(no_store(Json(
        json!({ "conversations": conversations, "kept": kept }),
    ))
    .into_response())
}

/// `GET /api/chat/conversations/{id}`: a conversation, at hand or archived, with all its
/// messages.
pub(super) async fn get(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let conversation = find(&s, &id)?;
    Ok(no_store(Json(view(&s, &conversation))).into_response())
}

/// `DELETE /api/chat/conversations/{id}`: stops the answers coming in it, deletes it (at hand
/// or archived) and writes its audit line; `POST /api/chat/conversations/{id}/undelete`
/// brings it back within `undo_ms`, after which it is removed from the disk with its images
/// (see [`watch`]).
pub(super) async fn delete(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    if !chats::is_id(&id) {
        return Err(not_found());
    }
    let coming: Vec<u64> = s
        .chats
        .asking()
        .iter()
        .filter(|(_, asking)| asking.conversation == id)
        .map(|(task, _)| *task)
        .collect();
    for task in coming {
        // One that ends meanwhile has nothing left to stop.
        let _ = super::tasks::cancel_running(&s, task, s.agent.name()).await;
    }
    let at = now();
    if !Conversations::of(&s.info.profile)
        .delete(&id, at)
        .map_err(internal)?
    {
        return Err(not_found());
    }
    forget(&s, &id);
    s.chats.changed.notify_one();
    Ok(Json(json!({
        "deleted": id,
        "undo_ms": chats::UNDO_MS,
        "undo_until_ms": at.saturating_add(chats::UNDO_MS),
    })))
}

/// `POST /api/chat/conversations/{id}/undelete`: brings a conversation deleted less than
/// [`chats::UNDO_MS`] ago back where it was; at hand, that may archive another to make room
/// (`archived`).
pub(super) async fn undelete(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let gone = || {
        (
            StatusCode::NOT_FOUND,
            Json(json!({
                "error": format!(
                    "this conversation can't be brought back: a deleted conversation can be for \
                     {} minutes",
                    chats::UNDO_MS / 60_000
                ),
            })),
        )
    };
    if !chats::is_id(&id) {
        return Err(gone());
    }
    let answering = s.chats.answering();
    let (conversation, other) = Conversations::of(&s.info.profile)
        .undelete(&id, now(), |id| answering.contains(id))
        .map_err(refused)?
        .ok_or_else(gone)?;
    moved(&s, &conversation, other.as_deref());
    let mut view = view(&s, &conversation);
    view["archived"] = json!(other);
    Ok(Json(view))
}

/// Conversation `conversation` was archived or came back, and `other` was archived to make
/// room: the page is told.
fn moved(s: &Shared, conversation: &Conversation, other: Option<&str>) {
    if let Some(other) = other {
        told(s, other);
    }
    told(s, &conversation.id);
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TitleBody {
    title: String,
}

/// `POST /api/chat/conversations/{id}/title`: the owner renames a conversation, at hand or
/// archived; it isn't titled after its first answer after that.
pub(super) async fn rename(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<TitleBody>,
) -> Result<Json<Value>, ApiError> {
    if !chats::is_id(&id) {
        return Err(not_found());
    }
    let conversation = Conversations::of(&s.info.profile)
        .rename(&id, &body.title)
        .map_err(refused)?
        .ok_or_else(not_found)?;
    told(&s, &id);
    Ok(Json(view(&s, &conversation)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PinBody {
    pinned: bool,
}

/// `POST /api/chat/conversations/{id}/pin`: pins a conversation at hand, so it is never
/// archived to make room nor deleted by the retention, or unpins it.
pub(super) async fn pin(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<PinBody>,
) -> Result<Json<Value>, ApiError> {
    if !chats::is_id(&id) {
        return Err(not_found());
    }
    let conversation = Conversations::of(&s.info.profile)
        .pin(&id, body.pinned)
        .map_err(refused)?
        .ok_or_else(not_found)?;
    told(&s, &id);
    Ok(Json(view(&s, &conversation)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ArchiveBody {
    archived: bool,
}

/// `POST /api/chat/conversations/{id}/archive`: archives a conversation and writes its audit
/// line (not while an answer is coming in it), or restores an archived one, which may archive
/// another to make room (`archived`).
pub(super) async fn set_archived(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<ArchiveBody>,
) -> Result<Json<Value>, ApiError> {
    if !chats::is_id(&id) {
        return Err(not_found());
    }
    let answering = s.chats.answering();
    let (conversation, other) = Conversations::of(&s.info.profile)
        .set_archived(&id, body.archived, now(), |id| answering.contains(id))
        .map_err(refused)?
        .ok_or_else(not_found)?;
    moved(&s, &conversation, other.as_deref());
    let mut view = view(&s, &conversation);
    view["archived"] = json!(other);
    Ok(Json(view))
}

#[derive(Deserialize)]
pub(super) struct SearchQuery {
    #[serde(default)]
    q: String,
}

/// `GET /api/chat/search?q=…`: the conversations, at hand and archived, whose title or
/// messages have `q`, whatever its case, the latest active first (at most
/// [`chats::MAX_FOUND`]; `more` says whether there were more).
pub(super) async fn search(
    State(s): State<AppState>,
    Query(query): Query<SearchQuery>,
) -> Result<Response, ApiError> {
    let q = chats::check_query(&query.q).map_err(refused)?;
    let mut found = Conversations::of(&s.info.profile)
        .search(&q)
        .map_err(internal)?;
    let more = found.len() > chats::MAX_FOUND;
    found.truncate(chats::MAX_FOUND);
    let answering = s.chats.answering();
    let found: Vec<Value> = found
        .into_iter()
        .map(|found| {
            let mut shown = serde_json::to_value(&found).unwrap_or_else(|_| json!({}));
            shown["conversation"]["answering"] = json!(answering.contains(&found.conversation.id));
            shown
        })
        .collect();
    Ok(no_store(Json(json!({ "query": q, "found": found, "more": more }))).into_response())
}

#[derive(Deserialize)]
pub(super) struct SettingsQuery {
    /// A retention to say, for, how many conversations it would delete now.
    #[serde(default)]
    retention_days: Option<u32>,
}

/// `GET /api/chat/settings[?retention_days=N]`: the owner's settings, their limits, and how
/// many conversations the retention of `N` days (else the one set) would delete now (`due`;
/// 0 without one).
pub(super) async fn settings(
    State(s): State<AppState>,
    Query(query): Query<SettingsQuery>,
) -> Result<Json<Value>, ApiError> {
    let store = Conversations::of(&s.info.profile);
    let settings = store.settings().map_err(internal)?;
    let answering = s.chats.answering();
    let due = match query.retention_days.or(settings.retention_days) {
        Some(days) => store
            .due_count(days, now(), |id| answering.contains(id))
            .map_err(internal)?,
        None => 0,
    };
    Ok(Json(
        json!({ "settings": settings, "limits": limits(), "due": due }),
    ))
}

/// `POST /api/chat/settings`: changes the owner's settings, refused when the retention is out
/// of its range; the retention runs at once. Answers with the ids of the conversations it
/// deleted (`deleted`), which can be brought back for [`chats::UNDO_MS`].
pub(super) async fn set_settings(
    State(s): State<AppState>,
    Json(body): Json<Settings>,
) -> Result<Json<Value>, ApiError> {
    let store = Conversations::of(&s.info.profile);
    let settings = store.set_settings(body).map_err(refused)?;
    let answering = s.chats.answering();
    let deleted = store
        .sweep(now(), |id| answering.contains(id))
        .map_err(internal)?;
    for id in &deleted {
        forget(&s, id);
    }
    s.chats.changed.notify_one();
    s.send(json!({ "type": "chats" }));
    Ok(Json(json!({
        "settings": settings,
        "limits": limits(),
        "deleted": deleted,
    })))
}

/// `GET /api/chat/conversations/{id}/messages/{message}/images/{at}`: an image sent with a
/// question of the conversation.
pub(super) async fn image(
    State(s): State<AppState>,
    Path((id, message, at)): Path<(String, usize, usize)>,
) -> Result<Response, ApiError> {
    find(&s, &id)?;
    let store = Conversations::of(&s.info.profile)
        .images(&id)
        .map_err(|_| super::images::no_image())?;
    super::images::serve(store.read(&message.to_string(), at))
}

/// Conversation `id` was deleted: its private messages leave the page's live list, and the
/// page is told.
fn forget(s: &Shared, id: &str) {
    s.private_chat.lock().unwrap().forget(id);
    s.send(json!({ "type": "chats", "conversation": id, "deleted": true }));
}

/// Deletes the conversations the owner's retention says are due, and removes from the disk
/// the deleted ones whose undo time ended, whether the page is opened again or not: when the
/// agent starts, then when the first deleted one's undo time ends, hourly while a retention
/// is set, and after each deletion or change of the retention, until the agent stops. When
/// the agent starts, it first keeps how the questions it stopped before answering ended (see
/// [`settle`]), and how the actions it was making from Chat did (see
/// [`super::chat_actions::settle`] and [`super::chat_tools::settle`]).
pub(super) fn watch(s: &AppState) {
    let shared = Arc::downgrade(s);
    let (changed, agent) = (s.chats.changed.clone(), s.agent.clone());
    tokio::spawn(async move {
        if let Some(s) = shared.upgrade() {
            settle(&s);
            super::chat_actions::settle(&s);
            super::chat_tools::settle(&s);
        }
        loop {
            let Some(s) = shared.upgrade() else { return };
            let next = tidy(&s);
            drop(s);
            let due = async {
                match next {
                    Some(at) => {
                        tokio::time::sleep(Duration::from_millis(at.saturating_sub(now()))).await;
                    }
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                () = agent.wait_stopped() => return,
                () = due => {}
                () = changed.notified() => {}
            }
        }
    });
}

/// Runs the retention, and removes the deleted conversations whose undo time ended; returns
/// when to do so again. When either fails, the feed says so, and it is tried again later.
fn tidy(s: &Shared) -> Option<u64> {
    let at = now();
    let store = Conversations::of(&s.info.profile);
    let answering = s.chats.answering();
    let retention = match store.sweep(at, |id| answering.contains(id)) {
        Ok(deleted) => {
            for id in &deleted {
                forget(s, id);
            }
            store
                .settings()
                .ok()
                .and_then(|settings| settings.retention_days)
                .map(|_| at.saturating_add(RETENTION_EVERY_MS))
        }
        Err(e) => {
            s.system(
                "warn",
                format!(
                    "The retention of chat conversations couldn't run: {e:#}. The agent tries \
                     again in an hour."
                ),
            );
            Some(at.saturating_add(RETENTION_EVERY_MS))
        }
    };
    let purge = match store.purge_deleted(at) {
        Ok(next) => next,
        Err(e) => {
            s.system(
                "warn",
                format!(
                    "Deleted chat conversations whose undo time ended couldn't be removed from \
                     the disk: {e:#}. The agent tries again in {} minutes.",
                    chats::UNDO_MS / 60_000
                ),
            );
            Some(at.saturating_add(chats::UNDO_MS))
        }
    };
    [retention, purge].into_iter().flatten().min()
}
