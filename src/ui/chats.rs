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

use std::collections::{HashMap, HashSet, VecDeque};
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
use crate::chats::memory::Loaded;
use crate::chats::receipts::Receipt;
use crate::chats::receipts::shown::Names;
use crate::chats::{self, Conversation, Conversations, Ended, Message, Role, With};
use crate::images::NewImage;
use crate::settings_history::Origin;

/// How often the retention runs while the owner has one.
const RETENTION_EVERY_MS: u64 = 60 * 60 * 1000;
/// The most questions [`Sent`] remembers.
const MOST_SENT: usize = 1_000;

/// The asks whose answer is coming, and what wakes the [`watch`].
#[derive(Default)]
pub(super) struct Chats {
    /// The asks whose answer is coming, by their task's id.
    asking: Mutex<HashMap<u64, Asking>>,
    /// The questions sent since the agent started.
    sent: Mutex<Sent>,
    /// Told when a conversation is deleted or the retention changes.
    changed: Arc<Notify>,
    /// The next steps being proposed and the actions being made (see [`super::chat_actions`]).
    pub(super) actions: super::chat_actions::Busy,
    /// The plans being drafted for cards, and where the cards of the owner's other tools reach
    /// (see [`super::chat_tools`]).
    pub(super) tools: super::chat_tools::Tools,
    /// The working memory's updates, made on first use (see [`super::chat_memory`]).
    pub(super) memory: std::sync::OnceLock<Arc<chats::memory::update::Updates>>,
}

/// An ask whose answer is coming: its conversation, and the responder asked.
struct Asking {
    conversation: String,
    target: String,
    /// Its answer may hold Microsoft 365 content.
    m365: bool,
    /// The id its answer is kept with, which its receipt names (see [`Ask::answer`]).
    answer: String,
}

/// The questions sent through Ask an agent since the agent started, by their ids (see
/// [`question_id`]): what stops a retry or a second tab asking one twice (see [`claim`]).
#[derive(Default)]
struct Sent {
    /// Where each was kept; none while it is being sent.
    by_id: HashMap<String, Option<SentTo>>,
    /// Their ids, the oldest first: past [`MOST_SENT`], the oldest kept ones are forgotten.
    order: VecDeque<String>,
}

/// Where a question sent was kept: its conversation (none when it couldn't be kept), and the
/// task it was asked as.
#[derive(Clone)]
struct SentTo {
    conversation: Option<String>,
    task: u64,
}

/// A question being sent, by its id, claimed until it is kept (see [`claim`]). Let go of
/// before it is kept, as when its ask is refused, it may be sent again.
pub(super) struct Claim<'a> {
    chats: &'a Chats,
    id: String,
    kept: bool,
}

impl Claim<'_> {
    /// The question's id.
    pub(super) fn id(&self) -> &str {
        &self.id
    }

    /// The question was kept in `conversation` (none when it couldn't be) and asked as task
    /// `task`: sent again, it is refused as sent.
    pub(super) fn kept(mut self, conversation: Option<&str>, task: u64) {
        let mut sent = self.chats.sent();
        sent.by_id.insert(
            self.id.clone(),
            Some(SentTo {
                conversation: conversation.map(str::to_owned),
                task,
            }),
        );
        while sent.order.len() > MOST_SENT {
            let Some(at) = sent
                .order
                .iter()
                .position(|id| sent.by_id.get(id).is_some_and(Option::is_some))
            else {
                break;
            };
            if let Some(id) = sent.order.remove(at) {
                sent.by_id.remove(&id);
            }
        }
        self.kept = true;
    }
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        if self.kept {
            return;
        }
        let mut sent = self.chats.sent();
        sent.by_id.remove(&self.id);
        sent.order.retain(|id| *id != self.id);
    }
}

/// The id of a question the page sends (`id`, a ULID: see [`chats::check_message_id`]), else a
/// new one; refused when it isn't a ULID.
pub(super) fn question_id(id: Option<&str>) -> Result<String, ApiError> {
    match id {
        Some(id) => chats::check_message_id(id).map_err(refused),
        None => Ok(chats::new_message_id(now())),
    }
}

/// Refused as sent already (409), saying where it was kept.
fn sent_already(conversation: Option<&str>, task: Option<u64>) -> ApiError {
    (
        StatusCode::CONFLICT,
        Json(json!({
            "error": "This question was sent already: its answer shows in its conversation.",
            "conversation": conversation,
            "task": task,
        })),
    )
}

/// Claims question `id` for an ask that goes on in `going_on` (none: a new conversation), until
/// it is kept (see [`Claim::kept`]). Refused (409) while it is being sent, and as sent already
/// when it was sent since the agent started or `going_on` has it, or a conversation that goes on
/// from it past its soft limit (where the store would keep it, see
/// [`Conversations::find_message`]): a retry or a second tab, after a restart too, never asks it
/// twice.
pub(super) fn claim<'a>(
    s: &'a Shared,
    id: &str,
    going_on: Option<&Conversation>,
) -> Result<Claim<'a>, ApiError> {
    let mut sent = s.chats.sent();
    match sent.by_id.get(id) {
        Some(Some(to)) => return Err(sent_already(to.conversation.as_deref(), Some(to.task))),
        Some(None) => {
            return Err((
                StatusCode::CONFLICT,
                Json(json!({ "error": "This question is being sent already: wait for it." })),
            ));
        }
        None => {}
    }
    if let Some(conversation) = going_on
        && let Some((kept_in, task)) = Conversations::of(&s.info.profile)
            .find_message(conversation, id)
            .map_err(internal)?
    {
        return Err(sent_already(Some(&kept_in), task));
    }
    sent.by_id.insert(id.to_owned(), None);
    sent.order.push_back(id.to_owned());
    Ok(Claim {
        chats: &s.chats,
        id: id.to_owned(),
        kept: false,
    })
}

impl Chats {
    fn asking(&self) -> MutexGuard<'_, HashMap<u64, Asking>> {
        self.asking.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn sent(&self) -> MutexGuard<'_, Sent> {
        self.sent.lock().unwrap_or_else(|e| e.into_inner())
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

pub(super) fn not_found() -> ApiError {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": "there is no such conversation" })),
    )
}

/// Tells the owner's pages that conversation `id` changed: its id alone.
pub(super) fn told(s: &Shared, id: &str) {
    s.send(json!({ "type": "chats", "conversation": id }));
}

/// Conversation `id`, at hand or archived; not found when there is none.
pub(super) fn find(s: &Shared, id: &str) -> Result<Conversation, ApiError> {
    if !chats::is_id(id) {
        return Err(not_found());
    }
    Conversations::of(&s.info.profile)
        .get(id)
        .map_err(internal)?
        .ok_or_else(not_found)
}

/// Conversation `id`, which an ask goes on in: an Ask an agent conversation at hand. Past its
/// soft limit, the question goes on in the conversation that continues it (see
/// [`Conversations::ask_with`]).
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
    /// The question's id (see [`question_id`]).
    pub(super) id: &'a str,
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
    /// The labels of the answer it quotes.
    pub(super) quote_labels: &'a [String],
    /// The labels of the earlier turns it is asked with.
    pub(super) context_labels: &'a [String],
    /// Its answer may hold Microsoft 365 content.
    pub(super) m365: bool,
    /// The id its answer is kept with (see [`chats::new_message_id`]), made as it is asked so
    /// its receipt can name it.
    pub(super) answer: &'a str,
    /// What its context used and withheld (see [`Receipt::of`]): kept as its answer's receipt
    /// once the question is kept, with its ids, task and time.
    pub(super) receipt: Receipt,
}

/// Keeps `ask`'s question in the conversation it goes on in (`going_on`, see [`open`]), or the
/// one that continues it past its soft limit, or a new one, with its receipt (see
/// [`Conversations::keep_receipt`]), and follows its task until it ends to keep its answer (see
/// [`follow`]). Returns the id of the conversation it was kept in and the id of another one
/// archived to make room for it; none when the question couldn't be kept, which the feed says,
/// never with what was asked.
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
    let kept = (|| -> anyhow::Result<(String, bool, Option<String>)> {
        let answering = s.chats.answering();
        let busy = |id: &str| answering.contains(id);
        let (id, started) = match going_on {
            Some(conversation) => (conversation.id.clone(), None),
            None => {
                let (conversation, archived) = store.start(with.clone(), at, busy)?;
                (conversation.id, archived)
            }
        };
        let question = Message::question(ask.question, ask.task, at)
            .with_id(ask.id)
            .with_quote_labels(ask.quote_labels)
            .with_context_labels(ask.context_labels);
        let asked = store
            .ask_with(&id, with, question, ask.images, ask.attached, busy)?
            .context("the conversation is no longer at hand")?;
        Ok((
            asked.conversation.id,
            asked.added,
            started.or(asked.archived),
        ))
    })();
    match kept {
        Ok((id, added, archived)) => {
            if added {
                let receipt = Receipt {
                    answer: ask.answer.to_owned(),
                    question: ask.id.to_owned(),
                    task: ask.task,
                    at_ms: at,
                    ..ask.receipt
                };
                if let Err(e) = store.keep_receipt(&id, &receipt) {
                    s.system(
                        "warn",
                        format!(
                            "A question's receipt couldn't be kept in its conversation: {e:#}. \
                             Its answer won't say what its context held."
                        ),
                    );
                }
            }
            follow(s, &id, ask.task, ask.target, ask.m365, ask.answer);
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
/// how it ended (see [`keep_ending`]) as answer `answer` (its id), unless it is kept already.
/// The conversation is answering meanwhile: it isn't archived.
fn follow(s: &AppState, conversation: &str, task: u64, target: &str, m365: bool, answer: &str) {
    s.chats.asking().insert(
        task,
        Asking {
            conversation: conversation.to_owned(),
            target: target.to_owned(),
            m365,
            answer: answer.to_owned(),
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

/// Keeps how ask `task` ended, as its task `view` says, in its conversation (see [`ending`]),
/// with the id its receipt names.
fn keep_ending(s: &AppState, task: u64, view: &TaskView) {
    let Some((conversation, target, m365, answer)) = s.chats.asking().get(&task).map(|a| {
        (
            a.conversation.clone(),
            a.target.clone(),
            a.m365,
            a.answer.clone(),
        )
    }) else {
        return;
    };
    let ended = ending(&target, task, view, m365, now()).with_id(&answer);
    keep_answer(s, &conversation, ended);
}

/// How ask `task` to responder `target` ended at `at`, as its task `view` says: its answer,
/// with Microsoft 365's citations (holding Microsoft 365 content when `m365`), or why none
/// came.
fn ending(target: &str, task: u64, view: &TaskView, m365: bool, at: u64) -> Message {
    let output = view.output.as_deref().unwrap_or_default();
    match view.status {
        "done" => {
            let answer = Message::answer(target, output, task, at).with_model(view.model.clone());
            let answer = match &view.workiq_ask {
                Some(workiq) => answer.with_sources(&workiq.sources, workiq.withheld),
                None => answer.holding_m365(m365),
            };
            match &view.chat {
                Some(ask) => answer.with_quote_labels(&ask.labels()),
                None => answer,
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
        let unanswered = conversation.unanswered();
        let receipts = if unanswered.is_empty() {
            Vec::new()
        } else {
            store.receipts(&conversation.id).unwrap_or_else(|e| {
                s.system(
                    "warn",
                    format!(
                        "A conversation's receipts couldn't be read to keep how the questions \
                         the agent stopped before answering ended: {e:#}. Those answers won't \
                         say what their context held."
                    ),
                );
                Vec::new()
            })
        };
        for task in unanswered {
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
            // The id its receipt names, made when it was asked.
            let asked = conversation
                .messages
                .iter()
                .rev()
                .find(|m| m.role == Role::Owner && m.task == Some(task));
            let receipt = asked.and_then(|q| receipts.iter().rev().find(|r| r.question == q.id));
            let message = match receipt {
                Some(receipt) => message.with_id(&receipt.answer),
                None => message,
            };
            keep_answer(s, &conversation.id, message);
        }
    }
}

/// Keeps `message`, how a question ended, in conversation `id`, unless it is kept already;
/// the feed says when it can't be, never what it says. An answer newly kept from a responder
/// on the owner's own agent then gets its next steps proposed (see [`super::chat_actions`]).
/// An answer newly kept from any responder queues an update of the conversation's working
/// memory, which runs on this agent while this returns (see [`super::chat_memory`]).
pub(super) fn keep_answer(s: &AppState, id: &str, message: Message) {
    let proposes = super::chat_actions::proposes(&message);
    let remembers = message.role == Role::Answer && message.ended.is_none();
    match Conversations::of(&s.info.profile).answered(id, message) {
        Ok(Some((_, true))) => {
            told(s, id);
            if remembers {
                super::chat_memory::queue(s, id);
            }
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

/// A conversation as the page shows it, with a page of its messages (see
/// [`Conversation::page`]): the latest [`chats::PAGE`], else those before message `before`, and
/// whether older ones are left (`more`), with how many it has (`message_count`); when it was
/// last active, whether an answer is coming in it, the images sent with its questions, each with
/// the link that serves it, each answer's receipt (`receipt`, for its Context chip: see
/// [`served`]), the next steps its answers offer (`actions`, see
/// [`super::chat_actions`]) and the answers (by their tasks) whose next steps are being proposed
/// (`proposing`).
fn view(s: &Shared, conversation: &Conversation) -> Value {
    view_page(s, conversation, None)
}

fn view_page(s: &Shared, conversation: &Conversation, before: Option<u64>) -> Value {
    let (page, more) = conversation.page(before);
    let mut view = serde_json::to_value(conversation.holding(page)).unwrap_or_else(|_| json!({}));
    view["last_activity_ms"] = json!(conversation.last_activity_ms());
    view["message_count"] = json!(conversation.messages.len());
    view["more"] = json!(more);
    view["answering"] = json!(s.chats.answering().contains(&conversation.id));
    view["actions"] = super::chat_actions::shown(s, conversation);
    view["proposing"] = json!(s.chats.actions.proposing_in(&conversation.id));
    let receipts = receipts_of(s, conversation, page);
    let memory = if receipts.is_empty() {
        Loaded::Missing
    } else {
        Conversations::of(&s.info.profile).memory(&conversation.id)
    };
    let names = Names::of(conversation, &memory);
    if let Some(messages) = view["messages"].as_array_mut() {
        for (message, kept) in messages.iter_mut().zip(page) {
            if !kept.images.is_empty() {
                let base = format!(
                    "/api/chat/conversations/{}/messages/{}/images",
                    conversation.id, kept.seq
                );
                message["images"] = json!(crate::images::shown(&kept.images, &base));
            }
            if let Some(receipt) = receipts.get(kept.id.as_str()) {
                message["receipt"] = served(receipt, &names);
            }
        }
    }
    view
}

/// `receipt` as the page gets it: all it keeps, with `shown`, what its context used and withheld
/// named by `names` as the memory's panel names it (see [`chats::receipts::shown`]).
fn served(receipt: &Receipt, names: &Names<'_>) -> Value {
    let mut served = json!(receipt);
    served["shown"] = json!(names.shown(receipt));
    served
}

/// The receipts of the answers among `page`, messages of `conversation`, by their answers' ids.
/// When they can't be read, the feed says so and the page shows its answers without them.
fn receipts_of(
    s: &Shared,
    conversation: &Conversation,
    page: &[Message],
) -> HashMap<String, Receipt> {
    let answers: HashSet<&str> = page
        .iter()
        .filter(|m| m.role == Role::Answer)
        .map(|m| m.id.as_str())
        .collect();
    if answers.is_empty() {
        return HashMap::new();
    }
    match Conversations::of(&s.info.profile).receipts(&conversation.id) {
        Ok(receipts) => receipts
            .into_iter()
            .filter(|receipt| answers.contains(receipt.answer.as_str()))
            .map(|receipt| (receipt.answer.clone(), receipt))
            .collect(),
        Err(e) => {
            s.system(
                "warn",
                format!(
                    "A conversation's receipts couldn't be read: {e:#}. Its answers show without \
                     what their context held."
                ),
            );
            HashMap::new()
        }
    }
}

fn limits() -> Value {
    json!({
        "at_hand": chats::MAX_AT_HAND,
        "archived": chats::MAX_ARCHIVED,
        "soft_messages": chats::SOFT_MESSAGES,
        "soft_bytes": chats::SOFT_BYTES,
        "page": chats::PAGE,
        "message_chars": chats::MAX_MESSAGE_CHARS,
        "retention_days": chats::MAX_RETENTION_DAYS,
        "context_tokens": chats::context::MAX_CAP,
        "context_tokens_min": chats::context::MIN_CAP,
        "context_tokens_default": chats::context::DEFAULT_CAP,
        "memory_chars": chats::memory::MAX_CHARS,
        "memory_chars_min": chats::memory::MIN_CHARS,
        "memory_chars_default": chats::memory::DEFAULT_CHARS,
    })
}

fn shown_settings(settings: &chats::Settings) -> Value {
    let mut shown = json!(settings);
    shown["memory_model"] = json!(settings.memory_model);
    shown["memory_chars"] = json!(settings.memory_cap());
    shown
}

/// `GET /api/chat/conversations`: the conversations at hand, the latest active first, each
/// with its title, who it is with, when it was last active and whether an answer is coming;
/// how conversations are kept (`kept`), the owner's `settings` and the `limits`.
pub(super) async fn list(State(s): State<AppState>) -> Result<Response, ApiError> {
    let store = Conversations::of(&s.info.profile);
    let kept = store.kept(s.clock.millis()).map_err(internal)?;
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
        "settings": shown_settings(&settings),
        "limits": limits(),
    })))
    .into_response())
}

/// `GET /api/chat/archive`: the archived conversations, the latest active first, and how
/// conversations are kept.
pub(super) async fn list_archived(State(s): State<AppState>) -> Result<Response, ApiError> {
    let store = Conversations::of(&s.info.profile);
    let kept = store.kept(s.clock.millis()).map_err(internal)?;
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

#[derive(Deserialize)]
pub(super) struct PageQuery {
    /// The page before this message (by its `seq`); the latest page when left out.
    #[serde(default)]
    before: Option<u64>,
}

/// `GET /api/chat/conversations/{id}[?before=SEQ]`: a conversation, at hand or archived, with
/// a page of its messages: the latest [`chats::PAGE`], or those before message `SEQ`; `more`
/// says whether older ones are left.
pub(super) async fn get(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(page): Query<PageQuery>,
) -> Result<Response, ApiError> {
    let conversation = find(&s, &id)?;
    Ok(no_store(Json(view_page(&s, &conversation, page.before))).into_response())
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
        let _ = super::tasks::cancel_running(&s, task, s.agent.name(), None).await;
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
        json!({ "settings": shown_settings(&settings), "limits": limits(), "due": due }),
    ))
}

/// Check only a newly chosen model: an unavailable old one must not prevent turning
/// updates off or changing an unrelated setting. Never wait for a list under the chat lock.
pub(super) async fn check_memory_model(s: &Shared, value: &Value) -> Result<(), ApiError> {
    if value.is_null() {
        return Ok(());
    }
    let name = value["provider"]
        .as_str()
        .ok_or_else(|| bad_request("Choose a provider for the memory model."))?;
    let provider = s
        .executor
        .as_ref()
        .and_then(|e| e.providers().into_iter().find(|p| p.to_string() == name))
        .ok_or_else(|| bad_request(format!("This agent has no provider {name}")))?;
    let light: chats::memory::update::Light =
        serde_json::from_value(value.clone()).map_err(bad_request)?;
    light.check().map_err(refused)?;
    let (listed, errors) = super::models::listed(s, &s.info.profile, &[provider]).await;
    if errors.contains_key(&provider) {
        return Err(bad_request(format!(
            "This agent couldn't list models on {provider}. Try again."
        )));
    }
    let choice = crate::models::choice(&s.agent.models(), provider);
    let model = choice
        .pick(light.model.as_deref())
        .map_err(|error| match &light.model {
            Some(id) => bad_request(format!("This agent doesn't allow model {id} on {provider}")),
            None => refused(error),
        })?;
    let offered = match listed.get(&provider) {
        Some(models) => models.iter().any(|m| {
            m.policy.is_none()
                && model
                    .as_ref()
                    .is_none_or(|id| m.id.eq_ignore_ascii_case(id))
        }),
        // Claude and Codex don't list models. Only their configured names and the
        // provider's own default are known here.
        None => {
            !crate::models::lists_models(provider)
                && model.as_ref().is_none_or(|id| {
                    choice
                        .allowed
                        .iter()
                        .chain(&choice.default)
                        .any(|m| m.eq_ignore_ascii_case(id))
                })
        }
    };
    if !offered {
        return Err(bad_request(match model {
            Some(id) => format!("This agent has no model {id} on {provider}"),
            None => format!("This agent has no model on {provider}"),
        }));
    }
    Ok(())
}

/// `POST /api/chat/settings`: changes the owner's settings the body names, keeping the others
/// (`retention_days`; `context_tokens`: the most tokens a question's context may take;
/// `memory_chars`: the most characters of items a conversation's working memory may hold;
/// `memory_model`: the light model on this agent that updates the working memories; and
/// `embedding_model`: the local embedding model recall fuses with bm25, on this machine),
/// refused when one is out of its range; the retention runs at once. Answers with the ids of
/// the conversations it deleted (`deleted`), which can be brought back for
/// [`chats::UNDO_MS`].
pub(super) async fn set_settings(
    State(s): State<AppState>,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(body) = body.map_err(|_| bad_request("Send the settings to change as JSON."))?;
    check_memory_model(&s, &body["memory_model"]).await?;
    let store = Conversations::of(&s.info.profile);
    let settings = store
        .update_settings(&Origin::web_ui(), |settings| settings.changed(body))
        .map_err(refused)?;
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
        "settings": shown_settings(&settings),
        "limits": limits(),
        "deleted": deleted,
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MessageBody {
    text: String,
}

/// `POST /api/chat/conversations/{id}/messages/{message}`: the owner edits a question or
/// private message of theirs (by its id), at hand or archived, to say `text`. It keeps its id
/// and place, and the conversation's working memory is rebuilt from the turn log after, off
/// any answer's path (see [`super::chat_memory`]).
pub(super) async fn edit_message(
    State(s): State<AppState>,
    Path((id, message)): Path<(String, String)>,
    Json(body): Json<MessageBody>,
) -> Result<Json<Value>, ApiError> {
    if !chats::is_id(&id) {
        return Err(not_found());
    }
    let conversation = Conversations::of(&s.info.profile)
        .edit_message(&id, &message, &body.text, now())
        .map_err(refused)?
        .ok_or_else(not_found)?;
    told(&s, &id);
    super::chat_memory::queue(&s, &id);
    Ok(Json(view(&s, &conversation)))
}

/// `DELETE /api/chat/conversations/{id}/messages/{message}`: the owner deletes a message (by
/// its id) of a conversation at hand or archived: its text, citations and images go, and it
/// keeps only its place, going in no question's context again. Each item of the working
/// memory that cites it goes at once, and the memory is rebuilt from the turn log after, off
/// any answer's path (see [`super::chat_memory`]).
pub(super) async fn delete_message(
    State(s): State<AppState>,
    Path((id, message)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    if !chats::is_id(&id) {
        return Err(not_found());
    }
    let conversation = Conversations::of(&s.info.profile)
        .delete_message(&id, &message, now())
        .map_err(refused)?
        .ok_or_else(not_found)?;
    told(&s, &id);
    super::chat_memory::queue(&s, &id);
    Ok(Json(view(&s, &conversation)))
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

/// `GET /api/chat/conversations/{id}/receipts/{answer}`: the receipt of answer `answer` (its
/// id) of a conversation at hand or archived, for its Context chip: what the context of the
/// question it answers used and withheld, by the messages' ids, with why, the tokens of each
/// part and the budget (see [`chats::receipts`]), and those named (`shown`, see [`served`]). 404
/// when it has no such answer, or the answer has no receipt, as one asked before receipts were
/// kept.
pub(super) async fn receipt(
    State(s): State<AppState>,
    Path((id, answer)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let conversation = find(&s, &id)?;
    let gone = |error: &str| (StatusCode::NOT_FOUND, Json(json!({ "error": error })));
    if !conversation
        .messages
        .iter()
        .any(|m| m.role == Role::Answer && !answer.is_empty() && m.id == answer)
    {
        return Err(gone("this conversation has no such answer"));
    }
    let store = Conversations::of(&s.info.profile);
    let receipt = store
        .receipts(&id)
        .map_err(internal)?
        .into_iter()
        .rev()
        .find(|receipt| receipt.answer == answer)
        .ok_or_else(|| {
            gone("this answer has no receipt: it was asked before receipts were kept")
        })?;
    let memory = store.memory(&id);
    let names = Names::of(&conversation, &memory);
    Ok(no_store(Json(served(&receipt, &names))).into_response())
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
