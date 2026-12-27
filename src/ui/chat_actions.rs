//! The next steps a chat answer offers in Microsoft 365 (#1745, see [`crate::chat_actions`]),
//! on the owner's web UI. Once an answer from a responder on the owner's own agent (this
//! agent's model, Microsoft 365 Copilot or a Work IQ agent) is kept in its conversation, this
//! agent's model proposes them in the background ([`propose_after`]), with Work IQ signed in;
//! they are kept in the conversation, each with the item it acts on (a meeting, an event, or
//! the mail a reply answers) as Work IQ's `fetch` reads it, and
//! `GET /api/chat/conversations/{id}` shows them ([`shown`]). Like every route of the owner's
//! conversations, these answer only the owner's own session, and the page is told a
//! conversation changed by its id alone:
//!
//! - `POST /api/chat/conversations/{id}/actions/{action}` edits a draft: `subject`, `text`,
//!   and the recipients `to`, `cc` and `bcc` (a mail's) or `attendees` (an event's), each
//!   given replacing what the draft has. Its digest changes with it. `kind` makes a reminder
//!   (`reminder_create`) a meeting (`event_create`), or a meeting a reminder, first (#4261):
//!   the card's `switches_to` names the kind it can switch to, and its `needs_attendee` says
//!   that the meeting waits for an attendee.
//! - `POST /api/chat/conversations/{id}/actions/{action}/make` with `{"digest": ...}`: the
//!   card's button. It signs off exactly the change whose digest the card showed, and makes
//!   it once through Work IQ's change tools, only when it can be made; it answers how it
//!   ended. A draft that changed since (409), one made or being made already (409), or one
//!   that can't be made now (400, with what is missing) sends nothing.
//! - `POST /api/chat/conversations/{id}/actions/{action}/dismiss`: the owner doesn't want it.
//!
//! An archived or deleted conversation's actions, and those proposed before it was brought
//! back, can't be made any more. Each change made writes an audit line without its words; it,
//! and the read of the items, count against the Work IQ budget (purpose `chat-action`). An
//! action being made when the agent stops is never sent again: when the agent starts, it is
//! kept as of unknown outcome ([`settle`]).
//!
//! The same model call proposes the next steps through the owner's other tools (#1746): it is
//! told the tools the owner has now, and these routes serve those cards too, by their ids (see
//! [`super::chat_tools`]).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::Hash;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::Context;
use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiError, AppState, Shared, bad_request, internal, now_ms};
use crate::audit::{AuditLog, ChatActionOutcome, ChatActionRecord};
use crate::chat_actions::{
    self, Action, Availability, CHANGED, Clicked, Edit, Ended, Grounds, Kind, Missing, Redraft,
    SignedOff, Status,
};
use crate::chat_tools::{Act as ToolAct, Toolbox};
use crate::chats::{self, Conversation, Conversations, Message, Role, With};
use crate::draft_context::{self, Choice};
use crate::llm::{Access, Executor, LlmTask, Provider, TaskContext};
use crate::workiq::audit::{CallContext, Purpose};
use crate::workiq::client::Client;
use crate::workiq::context::{WorkContext, client_for_profile};
use crate::workiq::gateway::{Approval, ChangeApprover};

/// How long this agent's model may take to propose an answer's next steps.
const PROPOSE_WAIT: Duration = Duration::from_secs(300);
/// How long Work IQ may take to read the items the proposed steps act on.
const READ_WAIT: Duration = Duration::from_secs(60);
/// How an action that was being made when the agent stopped ended, as far as is known.
const STOPPED_WHILE_MAKING: &str = "Outcome unknown: the agent stopped while Work IQ was making \
                                    it. Check in Microsoft 365 whether it was made before trying \
                                    again";
pub(super) const ARCHIVED: &str = "this conversation is archived, so its actions can't be made \
                                   any more: copy them or open their items instead";

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn now() -> u64 {
    u64::try_from(now_ms()).unwrap_or(u64::MAX)
}

pub(super) type Holding<K> = Arc<Mutex<HashMap<String, HashSet<K>>>>;

/// Holds `key` in its conversation's set until dropped.
pub(super) struct Held<K: Eq + Hash> {
    holding: Holding<K>,
    conversation: String,
    key: K,
}

impl<K: Eq + Hash + Clone> Held<K> {
    pub(super) fn new(holding: &Holding<K>, conversation: &str, key: K) -> Self {
        lock(holding)
            .entry(conversation.to_owned())
            .or_default()
            .insert(key.clone());
        Self {
            holding: holding.clone(),
            conversation: conversation.to_owned(),
            key,
        }
    }
}

impl<K: Eq + Hash> Drop for Held<K> {
    fn drop(&mut self) {
        let mut holding = lock(&self.holding);
        if let Some(keys) = holding.get_mut(&self.conversation) {
            keys.remove(&self.key);
            if keys.is_empty() {
                holding.remove(&self.conversation);
            }
        }
    }
}

/// The answers whose next steps this agent's model proposes now, and the actions being made
/// now (those through the owner's other tools too, see [`super::chat_tools`]), by
/// conversation.
#[derive(Default)]
pub(super) struct Busy {
    proposing: Holding<u64>,
    pub(super) making: Holding<String>,
}

impl Busy {
    /// The answers (their tasks) of conversation `conversation` whose next steps this agent's
    /// model proposes now.
    pub(super) fn proposing_in(&self, conversation: &str) -> Vec<u64> {
        let mut tasks: Vec<u64> = lock(&self.proposing)
            .get(conversation)
            .map(|tasks| tasks.iter().copied().collect())
            .unwrap_or_default();
        tasks.sort_unstable();
        tasks
    }

    /// The conversations an action is being made in now: they aren't archived meanwhile.
    pub(super) fn making_in(&self) -> Vec<String> {
        lock(&self.making).keys().cloned().collect()
    }
}

/// Why an action can't be changed as asked.
#[derive(Debug)]
pub(super) enum Refusal {
    /// There is no such action in the conversation (404).
    Unknown,
    /// It isn't a draft any more, its draft changed since its card showed it, or it can't be
    /// made any more (409).
    Conflict(String),
    /// What was asked breaks a rule (400).
    Bad(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::Unknown => f.write_str("there is no such action in this conversation"),
            Refusal::Conflict(why) | Refusal::Bad(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for Refusal {}

pub(super) fn conflict(why: impl ToString) -> ApiError {
    let why = why.to_string();
    // A draft changed since its card showed it: the page says to review it again (#2623).
    if why == CHANGED {
        return super::changed_since(why);
    }
    (StatusCode::CONFLICT, Json(json!({ "error": why })))
}

pub(super) fn not_found(what: &str) -> ApiError {
    (StatusCode::NOT_FOUND, Json(json!({ "error": what })))
}

pub(super) fn no_conversation() -> ApiError {
    not_found("there is no such conversation")
}

/// What an action lacks to be made now, and who can fix it (400).
fn unavailable(missing: &Missing) -> ApiError {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": missing.describe(), "missing": missing.kind() })),
    )
}

pub(super) fn refused(error: anyhow::Error) -> ApiError {
    match error.downcast_ref::<Refusal>() {
        Some(Refusal::Unknown) => not_found("there is no such action in this conversation"),
        Some(Refusal::Conflict(why)) => conflict(why),
        Some(Refusal::Bad(why)) => bad_request(why),
        None => internal(format!("{error:#}")),
    }
}

fn redacted(error: &anyhow::Error) -> String {
    crate::redact::redact(&format!("{error:#}")).0
}

/// Refused unless `action` is a draft.
fn draft(action: &Action) -> Result<(), Refusal> {
    open(action.state, action.ended.as_ref())
}

/// Refused unless an action in `state`, which ended as `ended` says, is a draft.
pub(super) fn open(state: Status, ended: Option<&Ended>) -> Result<(), Refusal> {
    let ended = || ended.map_or_else(String::new, |ended| format!(": {}", ended.text));
    match state {
        Status::Draft => Ok(()),
        Status::Making => Err(Refusal::Conflict(
            "this action is being made now: it is sent once, and never again".into(),
        )),
        Status::Dismissed => Err(Refusal::Conflict("this action was dismissed".into())),
        Status::Done | Status::Refused | Status::Failed | Status::Uncertain => Err(
            Refusal::Conflict(format!("this action was made once already{}", ended())),
        ),
    }
}

/// Changes action `action` of conversation `id`, at hand and still offering it, with `change`
/// under the folder's lock (see [`Conversations::update_at_hand`]). Returns the conversation
/// and what `change` returned. An archived or deleted conversation's actions, and those it
/// offered before it was brought back, can't be changed or made any more.
fn change_action<V>(
    s: &Shared,
    id: &str,
    action: &str,
    change: impl FnOnce(&mut Action) -> Result<V, Refusal>,
) -> Result<(Conversation, V), ApiError> {
    if !chats::is_id(id) {
        return Err(no_conversation());
    }
    let store = Conversations::of(&s.info.profile);
    let changed = store
        .update_at_hand(id, |conversation| {
            let at = conversation
                .actions
                .iter()
                .position(|a| a.id == action)
                .ok_or(Refusal::Unknown)?;
            if !conversation.still_offers(&conversation.actions[at]) {
                return Err(Refusal::Conflict(Missing::Gone.describe()).into());
            }
            Ok(change(&mut conversation.actions[at])?)
        })
        .map_err(refused)?;
    match changed {
        Some(changed) => Ok(changed),
        None => Err(match store.get(id).map_err(internal)? {
            Some(_) => conflict(ARCHIVED),
            None => no_conversation(),
        }),
    }
}

/// Action `action` of conversation `id`, as it is now, if it can still be made: at hand, a
/// draft, and with the digest its card showed (`digest`).
fn signed_off(
    s: &Shared,
    id: &str,
    action: &str,
    digest: &str,
) -> Result<(Conversation, Action), ApiError> {
    if !chats::is_id(id) {
        return Err(no_conversation());
    }
    let store = Conversations::of(&s.info.profile);
    let conversation = store
        .get(id)
        .map_err(internal)?
        .ok_or_else(no_conversation)?;
    if conversation.archived_ms.is_some() {
        return Err(conflict(ARCHIVED));
    }
    let found = conversation
        .actions
        .iter()
        .find(|a| a.id == action)
        .cloned()
        .ok_or_else(|| not_found("there is no such action in this conversation"))?;
    if !conversation.still_offers(&found) {
        return Err(conflict(Missing::Gone.describe()));
    }
    draft(&found).map_err(|refusal| conflict(refusal.to_string()))?;
    if found.sign_off_of(Some(digest)).is_err() {
        return Err(conflict(CHANGED));
    }
    Ok((conversation, found))
}

/// `action` of `conversation` as the page shows it: whether it can be made now (by
/// `available`, and by the draft itself: see [`Action::waits_for`]), else what it lacks.
fn view(conversation: &Conversation, action: &Action, available: &Availability) -> Value {
    let grounds = conversation
        .turn(action.task)
        .map(|(question, answer)| Grounds::new(&question.text, &answer.text, &answer.sources));
    let missing = if conversation.still_offers(action) {
        available
            .missing(&action.change.tool, action.tool_offered)
            .or_else(|| action.waits_for())
    } else {
        Some(Missing::Gone)
    };
    action.view(grounds.as_ref(), missing.as_ref())
}

/// The actions of `conversation`'s answers as the page shows them (see [`Action::view`]), then
/// those through the owner's other tools (#1746, see [`super::chat_tools::shown`]).
pub(super) fn shown(s: &Shared, conversation: &Conversation) -> Value {
    let mut shown: Vec<Value> = Vec::new();
    if !conversation.actions.is_empty() {
        let available = Availability::of(&s.profile_now());
        shown.extend(
            conversation
                .actions
                .iter()
                .map(|action| view(conversation, action, &available)),
        );
    }
    shown.extend(super::chat_tools::shown(s, conversation));
    Value::Array(shown)
}

/// Action `action` as the page shows it, in `conversation` when that is still kept.
fn shown_one(s: &Shared, conversation: Option<&Conversation>, action: &Action) -> Value {
    match conversation {
        Some(conversation) => view(conversation, action, &Availability::of(&s.profile_now())),
        None => action.view(None, None),
    }
}

/// Writes the audit line of `action` of conversation `conversation`, which ended: its kind,
/// tool, path and how it ended, never its words.
fn audit(s: &Shared, conversation: &str, action: &Action) {
    let outcome = match action.state {
        Status::Done => ChatActionOutcome::Done,
        Status::Refused => ChatActionOutcome::Refused,
        Status::Failed => ChatActionOutcome::Failed,
        Status::Uncertain => ChatActionOutcome::Uncertain,
        Status::Draft | Status::Dismissed | Status::Making => return,
    };
    AuditLog::new(s.info.profile.audit_path()).record_chat_action(ChatActionRecord {
        ts_ms: 0,
        chat_action: outcome,
        kind: action.kind,
        tool: action.change.tool.clone(),
        path: action.change.path.clone(),
        conversation: conversation.to_owned(),
        action: action.id.clone(),
    });
}

/// Keeps how `action` of conversation `id` ended (`status`, `ended`), wherever the
/// conversation is now, and writes its audit line. Returns the conversation, unless it is gone,
/// and the action as it ended.
fn finish(
    s: &Shared,
    id: &str,
    mut action: Action,
    status: Status,
    ended: Ended,
) -> (Option<Conversation>, Action) {
    action.state = status;
    action.ended = Some(ended);
    let kept = Conversations::of(&s.info.profile).update_kept(id, |conversation| {
        if let Some(found) = conversation.actions.iter_mut().find(|a| a.id == action.id) {
            found.state = action.state;
            found.ended.clone_from(&action.ended);
        }
        Ok(())
    });
    let conversation = match kept {
        Ok(kept) => kept.map(|(conversation, ())| conversation),
        Err(e) => {
            s.system(
                "warn",
                format!(
                    "How a change made from Chat ended couldn't be kept in its conversation: \
                     {e:#}. The audit log has it."
                ),
            );
            None
        }
    };
    audit(s, id, &action);
    (conversation, action)
}

/// The task of `message`, an answer, when its next steps are proposed: a responder on the
/// owner's own agent gave it (this agent's model, Microsoft 365 Copilot or a Work IQ agent).
pub(super) fn proposes(message: &Message) -> Option<u64> {
    let by = message.by.as_deref()?;
    let ours = by == "local" || With::is_workiq(by);
    (message.role == Role::Answer && message.ended.is_none() && ours)
        .then_some(message.task)
        .flatten()
}

/// Has this agent's model propose, in the background, the next steps the answer to task
/// `task` in conversation `id` points to: only with Work IQ signed in (without it, nothing
/// changes) and a model on this agent, and not while a restart its owner asked for waits
/// (#1800).
pub(super) fn propose_after(s: &AppState, id: &str, task: u64) {
    if s.executor.is_none() || s.profile_now().workiq_account().is_err() {
        return;
    }
    let (s, id) = (s.clone(), id.to_owned());
    tokio::spawn(async move { propose(&s, &id, task).await });
}

/// How the model is told who answered: `by`, a responder as Chat names it.
fn responder(by: &str) -> String {
    match (by, by.strip_prefix("workiq:")) {
        ("local", _) => "this agent's model".to_owned(),
        ("workiq", _) => "Microsoft 365 Copilot".to_owned(),
        (_, Some(agent)) => format!("the Work IQ agent {agent}"),
        _ => "the responder".to_owned(),
    }
}

/// The model that proposes the next steps of the answer to task `task`, of those this agent
/// `serves`: the one the owner asked, when this agent's model answered, else the first
/// provider's default.
fn proposer(s: &Shared, serves: &[Provider], task: u64) -> Option<(Provider, Option<String>)> {
    let asked = lock(&s.tasks)
        .iter()
        .find(|t| t.id == task)
        .and_then(|t| t.chat.clone());
    if let Some(asked) = asked.filter(|asked| asked.target == "local")
        && let Some(provider) = asked.provider.filter(|p| serves.contains(p))
    {
        return Some((provider, asked.model));
    }
    serves.first().map(|provider| (*provider, None))
}

/// This agent's model proposes the next steps the answer to task `task` in conversation `id`
/// points to (see [`propose_turn`]).
async fn propose(s: &AppState, id: &str, task: u64) {
    let store = Conversations::of(&s.info.profile);
    let Ok(Some(conversation)) = store.get(id) else {
        return;
    };
    let Some((question, answer)) = conversation.turn(task) else {
        return;
    };
    let turn = Turn {
        question: question.text.clone(),
        answer: answer.text.clone(),
        sources: answer.sources.clone(),
        by: responder(answer.by.as_deref().unwrap_or_default()),
    };
    propose_turn(s, id, task, &turn, true).await;
}

/// What next steps are proposed from: the owner's question, the answer with its sources, and
/// who gave it, as the model is told.
struct Turn {
    question: String,
    answer: String,
    sources: Vec<crate::workiq::content::Source>,
    by: String,
}

/// Has this agent's model propose the next steps in Microsoft 365 that the result of a task
/// the owner sent a digital worker from a card (#1746) points to: `asked`, the task as they
/// signed it off, and `output`, the worker's result, its secrets redacted. They are #1745's
/// cards, under the answer (task `task`) that offered the worker's, each signed off on its
/// own; nothing else comes from it. Only with Work IQ signed in and a model on this agent.
pub(super) async fn propose_worker_result(
    s: &AppState,
    id: &str,
    task: u64,
    asked: &str,
    output: &str,
    worker: &str,
) {
    if s.executor.is_none() || s.profile_now().workiq_account().is_err() {
        return;
    }
    // What the worker read may hold a secret: the model never sees it.
    let turn = Turn {
        question: asked.to_owned(),
        answer: crate::redact::redact(output).0,
        sources: Vec::new(),
        by: format!("your owner's digital worker {worker}"),
    };
    propose_turn(s, id, task, &turn, false).await;
}

/// This agent's model proposes the next steps `turn`, the answer to task `task` in
/// conversation `id`, points to, from the question, the answer, what the owner's Work IQ tools
/// can do and, with `others`, the owner's other tools now (#1746, see
/// [`super::chat_tools::toolbox`]): see [`chat_actions::prompt`]. The ones that pass the checks
/// are kept in the conversation, if it is still at hand: those in Microsoft 365 each with the
/// item it acts on as Work IQ's `fetch` reads it, in one call (purpose `chat-action`), when
/// Work IQ offers `fetch` (see [`chat_actions::Item`]), and those through the owner's other
/// tools as [`crate::chat_tools::check`] holds them; a plan card's plan is then drafted (see
/// [`super::chat_tools::draft_plans`]). With none, or when it can't be asked, none is shown.
async fn propose_turn(s: &AppState, id: &str, task: u64, turn: &Turn, others: bool) {
    let Some(executor) = s.executor.clone() else {
        return;
    };
    let profile = s.profile_now();
    let Ok((holder, account)) = profile.workiq_account() else {
        return;
    };
    let store = Conversations::of(&s.info.profile);
    let Some((provider, model)) = proposer(s, &executor.providers(), task) else {
        return;
    };
    // New work: while a restart its owner asked for waits, none is proposed (#1800).
    let Ok(_work) = s.agent.try_new_work(crate::agent::WorkKind::ChatQuestion) else {
        return;
    };
    let _label = s
        .agent
        .name_active_work("Chat: next steps in Microsoft 365".into());
    let proposing = Held::new(&s.chats.actions.proposing, id, task);
    super::chats::told(s, id);
    let asked = async {
        let client = client_for_profile(&holder)?;
        let tools = client.list_tools().await?;
        let toolbox = if others {
            super::chat_tools::toolbox(s, &profile).await
        } else {
            Toolbox {
                profile: profile.name.clone(),
                workiq_changes: Availability::of(&profile).missing("", true).is_none(),
                ..Toolbox::default()
            }
        };
        let prompt = chat_actions::prompt(
            &turn.question,
            &turn.by,
            &turn.answer,
            &turn.sources,
            &tools,
            &toolbox,
            &chat_actions::owner_zone(),
        );
        let mut ask = LlmTask::new(provider, prompt);
        ask.model = model.clone();
        ask.question_only = true;
        let folder = crate::factory::draft::EmptyFolder::new()?;
        let ctx = TaskContext::new(Access::ReadOnly, folder.path());
        let ran = s.agent.while_online(executor.execute(&ask, &ctx)).await?;
        anyhow::Ok((ran.output, tools, client, toolbox))
    };
    let mut drafting = Vec::new();
    if let Ok(Ok((output, tools, client, toolbox))) =
        tokio::time::timeout(PROPOSE_WAIT, asked).await
    {
        let grounds = Grounds::new(&turn.question, &turn.answer, &turn.sources);
        let proposed = chat_actions::proposed(&output);
        let mut actions = chat_actions::check(proposed, &grounds, task, now());
        for action in &mut actions {
            action.tool_offered = tools.iter().any(|tool| tool.name == action.change.tool);
        }
        let paths = chat_actions::item_paths(&actions);
        if !paths.is_empty() && tools.iter().any(|tool| tool.name == "fetch") {
            // A read the owner's own cards show; one that fails leaves them without it.
            let urls: Vec<&str> = paths.iter().map(String::as_str).collect();
            let context = CallContext::local(Purpose::ChatAction);
            let read = tokio::time::timeout(READ_WAIT, client.fetch_in(&context, &urls)).await;
            if let Ok(Ok(result)) = read {
                chat_actions::keep_items(&mut actions, &paths, &result, &account.upn);
            }
        }
        let around = Around {
            executor: executor.as_ref(),
            provider,
            model: model.clone(),
            client: &client,
            own: &account.upn,
            fetches: tools.iter().any(|tool| tool.name == "fetch"),
        };
        read_around(
            s,
            &around,
            (&turn.question, &turn.answer),
            &mut actions,
            &HashMap::new(),
        )
        .await;
        let room = chat_actions::MAX_PER_ANSWER.saturating_sub(actions.len());
        let mut tool_actions = if others {
            let proposed = crate::chat_tools::proposed(&output);
            crate::chat_tools::check(proposed, &grounds, &toolbox, task, now(), room)
        } else {
            Vec::new()
        };
        for action in &mut tool_actions {
            if let ToolAct::Plan {
                goal,
                issue,
                plan: None,
            } = &action.act
            {
                if toolbox.plans {
                    // Held as being drafted from before it is kept, so its card never shows
                    // it as not drafted meanwhile.
                    drafting.push(super::chat_tools::ToDraft {
                        action: action.id.clone(),
                        goal: goal.clone(),
                        issue: issue.clone(),
                        held: s.chats.tools.drafting(id, &action.id),
                    });
                } else {
                    let missing = crate::chat_tools::Missing::Model(profile.name.clone());
                    action.draft_failed = Some(missing.describe());
                }
            }
        }
        if !(actions.is_empty() && tool_actions.is_empty())
            && let Err(e) = store.update_at_hand(id, |conversation| {
                conversation.add_actions(actions);
                conversation.add_tool_actions(tool_actions);
                Ok(())
            })
        {
            drafting.clear();
            s.system(
                "warn",
                format!(
                    "The next steps an answer points to couldn't be kept in its conversation: \
                     {e:#}"
                ),
            );
        }
    }
    drop(proposing);
    super::chats::told(s, id);
    super::chat_tools::draft_plans(s, id, drafting).await;
}

/// What reading around replies needs: this agent's model, which redrafts them, and the
/// owner's Work IQ client, which reads, as `own` (the account's address).
struct Around<'a> {
    executor: &'a dyn Executor,
    provider: Provider,
    model: Option<String>,
    client: &'a Client,
    own: &'a str,
    /// Whether Work IQ offers `fetch` to the account.
    fetches: bool,
}

/// Why a reply's draft goes without what is around it when Work IQ can't read it.
const NO_FETCH: &str = "Work IQ doesn't offer fetch to this account";

/// Reads around each reply among `actions` before its card shows it (#2826, see
/// [`chat_actions::asked`]), as the owner chose in `choices` by action id (the default for the
/// others): its Teams chat or channel thread, or its mail's conversation, each in one Work IQ
/// call (purpose `chat-action`), and a chat's earlier pages one more call each (see
/// [`draft_context::read_thread`]). This agent's model redrafts, in one call, the replies that
/// read anything, from `turn` (the owner's question and its answer); a mail reply's draft gets
/// only the mails each of its recipients was on (see [`chat_actions::reply_recipients`]), and
/// it then answers the newest of those from someone else than the owner, once its words fit it
/// (see [`chat_actions::settle_reply`]). Each reply keeps what it used; one that read nothing
/// keeps its words and says why.
async fn read_around(
    s: &AppState,
    around: &Around<'_>,
    turn: (&str, &str),
    actions: &mut [Action],
    choices: &HashMap<String, Choice>,
) {
    let call = CallContext::local(Purpose::ChatAction);
    let work = draft_context::Through(around.client);
    let no_mcp = BTreeMap::new();
    let mut read: Vec<(usize, String, Option<draft_context::Mail>)> = Vec::new();
    for (at, action) in actions.iter_mut().enumerate() {
        let Some(asked) = chat_actions::asked(action) else {
            continue;
        };
        let choice = choices.get(&action.id).cloned().unwrap_or_default();
        let recipients = chat_actions::reply_recipients(action);
        let request = draft_context::Request {
            asked: &asked,
            topic: None,
            allowed_mcp: &no_mcp,
            choice: &choice,
            call: &call,
            recipients: &recipients,
        };
        let through: Result<&dyn WorkContext, &str> = if around.fetches {
            Ok(&work)
        } else {
            Err(NO_FETCH)
        };
        let context =
            match tokio::time::timeout(READ_WAIT, draft_context::gather(through, &request)).await {
                Ok(context) => context,
                Err(_) => {
                    draft_context::gather(Err("Work IQ took too long to answer"), &request).await
                }
            };
        let latest = context.reply_to(Some(around.own), &recipients).cloned();
        action.context = Some(context.record(&choice, Some(around.own), &recipients));
        let prompt = context.prompt();
        if !prompt.trim().is_empty() {
            read.push((at, prompt, latest));
        }
    }
    if read.is_empty() {
        return;
    }
    let prompt = {
        let replies: Vec<Redraft<'_>> = read
            .iter()
            .map(|(at, prompt, _)| Redraft {
                action: &actions[*at],
                around: prompt.clone(),
            })
            .collect();
        chat_actions::redraft_prompt(turn.0, turn.1, &replies)
    };
    let mut ask = LlmTask::new(around.provider, prompt);
    ask.model = around.model.clone();
    ask.question_only = true;
    let asked = async {
        let folder = crate::factory::draft::EmptyFolder::new()?;
        let ctx = TaskContext::new(Access::ReadOnly, folder.path());
        let ran = s
            .agent
            .while_online(around.executor.execute(&ask, &ctx))
            .await?;
        anyhow::Ok(ran.output)
    };
    let Ok(Ok(output)) = tokio::time::timeout(PROPOSE_WAIT, asked).await else {
        for (at, _, latest) in &read {
            let action = &mut actions[*at];
            chat_actions::settle_reply(action, latest.as_ref(), false, around.own);
            if let Some(used) = &mut action.context {
                used.line += NOT_REDRAFTED;
            }
        }
        return;
    };
    let redrafts = chat_actions::redrafted(&output);
    for (at, _, latest) in &read {
        let action = &mut actions[*at];
        // A reply the model left out is right as it is. Words the kind's rules refuse leave
        // the draft, and the mail it answers, as they were.
        let fit = redrafts
            .iter()
            .find(|(id, _)| *id == action.id)
            .is_none_or(|(_, text)| action.redraft(text).is_ok());
        chat_actions::settle_reply(action, latest.as_ref(), fit, around.own);
    }
}

/// What a reply's line adds when this agent's model couldn't redraft it from what was read.
const NOT_REDRAFTED: &str = " This agent's model couldn't redraft the reply with it, so its \
                             first words stay.";

/// `POST /api/chat/conversations/{id}/actions/{action}/context`: the owner's choice of what a
/// reply's draft reads around it (`off`, `left_out` and `added`, see [`draft_context::Choice`]).
/// It is read again with that choice and redrafted from its first words and the mail it was
/// proposed to answer (or from the owner's words, when they edited it), as when it was
/// proposed. A draft that changed meanwhile (409) keeps
/// what it had.
pub(super) async fn choose_context(
    State(s): State<AppState>,
    Path((id, action)): Path<(String, String)>,
    body: Result<Json<Value>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let refuse = |why: &str| -> ApiError {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": why, "field": "context" })),
        )
    };
    let Ok(Json(body)) = body else {
        return Err(refuse(
            "Give what the draft reads: off, left_out and added.",
        ));
    };
    let choice: Choice = serde_json::from_value(body)
        .map_err(|_| refuse("Give what the draft reads: off, left_out and added, as lists."))?;
    choice.check().map_err(|why| refuse(&why))?;
    if !chats::is_id(&id) {
        return Err(no_conversation());
    }
    let store = Conversations::of(&s.info.profile);
    let conversation = store
        .get(&id)
        .map_err(internal)?
        .ok_or_else(no_conversation)?;
    if conversation.archived_ms.is_some() {
        return Err(conflict(ARCHIVED));
    }
    let found = conversation
        .actions
        .iter()
        .find(|a| a.id == action)
        .cloned()
        .ok_or_else(|| not_found("there is no such action in this conversation"))?;
    if !conversation.still_offers(&found) {
        return Err(conflict(Missing::Gone.describe()));
    }
    draft(&found).map_err(|refusal| conflict(refusal.to_string()))?;
    if chat_actions::asked(&found).is_none() {
        return Err(bad_request("Only a reply reads what is around it."));
    }
    let Some(executor) = s.executor.clone() else {
        return Err(bad_request(
            "This agent has no model to redraft the reply with.",
        ));
    };
    let profile = s.profile_now();
    let (holder, account) = profile
        .workiq_account()
        .map_err(|e| bad_request(e.to_string()))?;
    let (provider, model) = proposer(&s, &executor.providers(), found.task)
        .ok_or_else(|| bad_request("This agent has no model to redraft the reply with."))?;
    let (question, answer) = conversation
        .turn(found.task)
        .map(|(question, answer)| (question.text.clone(), answer.text.clone()))
        .ok_or_else(|| conflict(Missing::Gone.describe()))?;
    let _work = s
        .agent
        .try_new_work(crate::agent::WorkKind::ChatQuestion)
        .map_err(|e| conflict(e.to_string()))?;
    let client = client_for_profile(&holder).map_err(internal)?;
    let digest = found.digest();
    let mut redrafted = found.clone();
    redrafted
        .restore_first()
        .map_err(|why| internal(anyhow::anyhow!(why)))?;
    let around = Around {
        executor: executor.as_ref(),
        provider,
        model,
        client: &client,
        own: &account.upn,
        fetches: true,
    };
    let choices = HashMap::from([(found.id.clone(), choice)]);
    read_around(
        &s,
        &around,
        (&question, &answer),
        std::slice::from_mut(&mut redrafted),
        &choices,
    )
    .await;
    let (conversation, changed) = change_action(&s, &id, &action, |now| {
        draft(now)?;
        if now.digest() != digest {
            return Err(Refusal::Conflict(CHANGED.into()));
        }
        *now = redrafted;
        Ok(now.clone())
    })?;
    super::chats::told(&s, &id);
    Ok(Json(shown_one(&s, Some(&conversation), &changed)))
}

/// `POST /api/chat/conversations/{id}/actions/{action}`: edits a draft's kind, words, subject or
/// recipients (see [`Action::edit`]), or a card's of the owner's other tools: its words, plan
/// or arguments (see [`super::chat_tools::edit`]). Any earlier sign-off doesn't cover it any
/// more.
pub(super) async fn edit(
    State(s): State<AppState>,
    Path((id, action)): Path<(String, String)>,
    body: Result<Json<Edit>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(edit) = body.map_err(|_| {
        bad_request(
            "Give what to change: kind (reminder_create or event_create), subject, text, to, cc, \
             bcc, attendees or arguments.",
        )
    })?;
    if super::chat_tools::holds(&s, &id, &action) {
        return super::chat_tools::edit(&s, &id, &action, &edit).await;
    }
    let (conversation, edited) = change_action(&s, &id, &action, |found| {
        draft(found)?;
        found.edit(&edit).map_err(Refusal::Bad)?;
        found.signed_off = None;
        Ok(found.clone())
    })?;
    super::chats::told(&s, &id);
    Ok(Json(shown_one(&s, Some(&conversation), &edited)))
}

/// `POST /api/chat/conversations/{id}/actions/{action}/dismiss`: the owner doesn't want a
/// draft.
pub(super) async fn dismiss(
    State(s): State<AppState>,
    Path((id, action)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    if super::chat_tools::holds(&s, &id, &action) {
        return super::chat_tools::dismiss(&s, &id, &action);
    }
    let at = now();
    let (conversation, dismissed) = change_action(&s, &id, &action, |found| {
        draft(found)?;
        found.state = Status::Dismissed;
        found.ended = Some(Ended::new(at, "Dismissed"));
        Ok(found.clone())
    })?;
    super::chats::told(&s, &id);
    Ok(Json(shown_one(&s, Some(&conversation), &dismissed)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MakeBody {
    /// The digest of the change, as the action's card showed it. One that names none is
    /// refused as changed since its card showed it (#2623).
    #[serde(default)]
    digest: Option<String>,
}

/// `POST /api/chat/conversations/{id}/actions/{action}/make`: the card's button. The owner
/// signs off exactly the change its card showed, by its digest, and it is made once (see
/// [`make_once`], and [`super::chat_tools::make_once`] for a card of the owner's other tools);
/// answers how it ended. A digest that is missing, or that isn't the change's now, is refused
/// with `"reason": "changed"` (see [`crate::approval_bound`]).
pub(super) async fn make(
    State(s): State<AppState>,
    Path((id, action)): Path<(String, String)>,
    body: Result<Json<MakeBody>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(MakeBody { digest }) = body.map_err(|_| {
        bad_request("Give the digest of the change you sign off, as its card shows it.")
    })?;
    let Some(digest) = digest.filter(|digest| !digest.trim().is_empty()) else {
        return Err(super::changed_since(
            "Give the digest of the change you sign off, as its card shows it.",
        ));
    };
    // Made in a task of its own: a page that goes away meanwhile doesn't stop it halfway, so
    // how it ended is always kept.
    let made = if super::chat_tools::holds(&s, &id, &action) {
        tokio::spawn(super::chat_tools::make_once(s, id, action, digest)).await
    } else {
        tokio::spawn(make_once(s, id, action, digest)).await
    };
    made.map_err(|e| internal(format!("making the change stopped: {e}")))?
}

/// Makes action `action` of conversation `id`, signed off as `digest`, once, as an interactive
/// task's change is made (docs/work-iq.md, section 7): only a draft whose change still has that
/// digest, and only when it can be made (Work IQ signed in, Microsoft 365 changes on for the
/// profile whose account it uses, the tool offered, and a meeting with others naming at least
/// one attendee). It is kept as being made before it is sent, so that a second click, a reload
/// or a restart can't send it again; then how it ended, with its audit line.
async fn make_once(
    s: AppState,
    id: String,
    action: String,
    digest: String,
) -> Result<Json<Value>, ApiError> {
    let (_, shown) = signed_off(&s, &id, &action, &digest)?;
    let tool = shown.change.tool.clone();
    let profile = s.profile_now();
    let missing = Availability::of(&profile)
        .missing(&tool, true)
        .or_else(|| shown.waits_for());
    if let Some(missing) = missing {
        return Err(unavailable(&missing));
    }
    let (holder, _) = profile
        .workiq_account()
        .map_err(|e| bad_request(redacted(&e)))?;
    let client = client_for_profile(&holder).map_err(|e| bad_request(redacted(&e)))?;
    let tools = client
        .list_tools()
        .await
        .map_err(|e| bad_request(redacted(&e)))?;
    let offered = tools.iter().any(|t| t.name == tool);
    if offered != shown.tool_offered {
        let _ = Conversations::of(&s.info.profile).update_kept(&id, |conversation| {
            if let Some(found) = conversation.actions.iter_mut().find(|a| a.id == action) {
                found.tool_offered = offered;
            }
            Ok(())
        });
        super::chats::told(&s, &id);
    }
    if !offered {
        return Err(unavailable(&Missing::Tool(tool)));
    }
    // The click signs off exactly the change its card showed, by its digest, as a task's owner
    // signs off a change.
    let title = format!("{} from Chat", shown.kind.describe());
    let clicked = Clicked {
        digest: digest.clone(),
    };
    match clicked
        .approve(&title, &shown.sign_off_text(), Duration::ZERO)
        .await
    {
        Approval::Approved => {}
        Approval::Declined(why) | Approval::Failed(why) => return Err(conflict(why)),
        Approval::TimedOut => return Err(conflict(CHANGED)),
    }
    let context = CallContext::local(Purpose::ChatAction);
    if shown.kind == Kind::EventTime {
        match organizes(&client, &context, &shown.change.path).await {
            Ok(true) => {}
            Ok(false) => {
                let why = "Not made: you don't organize this meeting, so only its organizer \
                           can move it. Propose a new time instead";
                let (conversation, ended) =
                    finish(&s, &id, shown, Status::Failed, Ended::new(now(), why));
                super::chats::told(&s, &id);
                return Ok(Json(shown_one(&s, conversation.as_ref(), &ended)));
            }
            Err(e) => {
                return Err(bad_request(format!(
                    "Nothing was changed: whether you organize this meeting couldn't be read. {}",
                    redacted(&e)
                )));
            }
        }
    }
    let _making = Held::new(&s.chats.actions.making, &id, action.clone());
    let at = now();
    // Kept as being made before it is sent: it is sent once, as signed off, and never again.
    let (_, making) = change_action(&s, &id, &action, |found| {
        draft(found)?;
        if found.sign_off_of(Some(&digest)).is_err() || found.kind != shown.kind {
            return Err(Refusal::Conflict(CHANGED.into()));
        }
        found.state = Status::Making;
        found.signed_off = Some(SignedOff {
            digest: digest.clone(),
            at_ms: at,
        });
        Ok(found.clone())
    })?;
    super::chats::told(&s, &id);
    let result = client
        .call_tool_in(&context, &tool, making.change.arguments())
        .await;
    if let Err(error) = &result
        && chat_actions::not_sent(error)
    {
        // A budget refused it before it was sent: it is a draft still.
        let _ = Conversations::of(&s.info.profile).update_kept(&id, |conversation| {
            if let Some(found) = conversation.actions.iter_mut().find(|a| a.id == action) {
                found.state = Status::Draft;
                found.signed_off = None;
            }
            Ok(())
        });
        super::chats::told(&s, &id);
        return Err(bad_request(redacted(error)));
    }
    let (status, ended) = chat_actions::ended(&tool, &result, making.web_url.as_deref(), now());
    let (conversation, made) = finish(&s, &id, making, status, ended);
    super::chats::told(&s, &id);
    Ok(Json(shown_one(&s, conversation.as_ref(), &made)))
}

/// Whether the owner organizes the event at `path`, as Microsoft Graph says (`isOrganizer`,
/// read with Work IQ's `fetch`).
async fn organizes(client: &Client, context: &CallContext, path: &str) -> anyhow::Result<bool> {
    let result = client
        .fetch_in(context, &[&format!("{path}?$select=isOrganizer")])
        .await?;
    let (answer, _) = result.answer_with_status();
    let entity = answer.pointer("/results/0").unwrap_or(&*answer);
    if let Some(status) = entity
        .get("statusCode")
        .and_then(Value::as_u64)
        .filter(|status| *status >= 400)
    {
        anyhow::bail!("Microsoft Graph answered {status}");
    }
    entity
        .pointer("/data/isOrganizer")
        .or_else(|| entity.get("isOrganizer"))
        .and_then(Value::as_bool)
        .context("Work IQ didn't say whether you organize it")
}

/// Keeps, when the agent starts, how the actions it was making when it stopped ended: whether
/// Work IQ made them isn't known, so they are never sent again (docs/work-iq.md, section 7).
pub(super) fn settle(s: &Shared) {
    let store = Conversations::of(&s.info.profile);
    let kept = store.list().and_then(|mut all| {
        all.extend(store.archived()?);
        Ok(all)
    });
    // Reading them failed: the conversations' own settling says so.
    let Ok(conversations) = kept else {
        return;
    };
    for conversation in conversations {
        if !conversation
            .actions
            .iter()
            .any(|action| action.state == Status::Making)
        {
            continue;
        }
        let ended = Ended::new(now(), STOPPED_WHILE_MAKING);
        let settled = store.update_kept(&conversation.id, |conversation| {
            let mut settled = Vec::new();
            for action in &mut conversation.actions {
                if action.state == Status::Making {
                    action.state = Status::Uncertain;
                    action.ended = Some(ended.clone());
                    settled.push(action.clone());
                }
            }
            Ok(settled)
        });
        match settled {
            Ok(Some((_, settled))) => {
                for action in &settled {
                    audit(s, &conversation.id, action);
                }
                super::chats::told(s, &conversation.id);
            }
            Ok(None) => {}
            Err(e) => s.system(
                "warn",
                format!(
                    "The actions being made from Chat when the agent stopped couldn't be kept as \
                     of unknown outcome: {e:#}"
                ),
            ),
        }
    }
}
