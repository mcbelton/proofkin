//! The working memory on the owner's web UI: its updates (#2065, see
//! [`crate::chats::memory::update`]) and its panel (#2067, see
//! [`crate::chats::memory::owner`]). Once an answer is kept in its conversation, an update of
//! that conversation's memory is queued ([`queue`]) and the answer goes on without waiting for
//! it. Each update runs on this agent, through its own executor, with the light model the chat
//! settings name (`memory_model`): never on a peer. Without one named, nothing is updated.
//!
//! The panel, "What this conversation remembers", is served by the owner's own routes only, as
//! every route of the web UI's API but the sign-in ones: no peer, and no agent connected over
//! MCP or A2A, reads or changes it. The owner sees the items with the messages they cite
//! ([`panel`]), edits ([`edit`]), pins ([`pin`]), forgets and restores ([`forget`]) one, keeps
//! one in their knowledge ([`keep`]), and marks an answer as a correction ([`correction`]),
//! which queues an update. Each change, and each update when it ends, tells the owner's pages
//! by the conversation's id alone (`{"type": "chat-memory", "conversation": id}`).

use std::sync::{Arc, Weak};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};

use super::chat::no_store;
use super::chats::{find, not_found};
use super::{ApiError, AppState, Shared, bad_request, internal};
use crate::chats::Conversations;
use crate::chats::memory::Kind;
use crate::chats::memory::keep::{self, To};
use crate::chats::memory::owner::{self, Change};
use crate::chats::memory::update::{Light, Model, Updates};
use crate::knowledge::scope::Scope;
use crate::llm::{Access, LlmTask, TaskContext};
use crate::workiq::content::Audience;

/// How long the light model may take to answer one prompt.
const LIGHT_WAIT: Duration = Duration::from_secs(120);

/// Queues an update of conversation `id`'s working memory and returns at once: only with a
/// model on this agent and a light model named in the chat settings. The owner's pages are told
/// once the conversation's updates end.
pub(super) fn queue(s: &AppState, id: &str) {
    if s.executor.is_none() {
        return;
    }
    let named = Conversations::of(&s.info.profile)
        .settings()
        .map(|settings| settings.memory_model.is_some());
    if matches!(named, Ok(true)) {
        let updates = updates(s);
        // An update running already tells when it ends, after the pass this one makes.
        let running = updates.updating(id);
        updates.queue(id);
        if !running {
            let (shared, id) = (Arc::downgrade(s), id.to_owned());
            tokio::spawn(async move {
                updates.settled(&id).await;
                if let Some(s) = shared.upgrade() {
                    changed(&s, &id);
                }
            });
        }
    }
}

/// Tells the owner's pages that conversation `id`'s working memory changed: its id alone.
fn changed(s: &Shared, id: &str) {
    s.send(json!({ "type": "chat-memory", "conversation": id }));
}

/// This agent's working memory updates, made on first use.
pub(super) fn updates(s: &AppState) -> Arc<Updates> {
    s.chats
        .memory
        .get_or_init(|| {
            let profile = s.info.profile.clone();
            let shared = Arc::downgrade(s);
            Updates::new(move || Conversations::of(&profile), move || light(&shared))
        })
        .clone()
}

/// The light model the chat settings name now, on this agent; none when they name none, or the
/// agent is gone.
fn light(shared: &Weak<Shared>) -> Result<Option<Arc<dyn Model>>> {
    let Some(s) = shared.upgrade() else {
        return Ok(None);
    };
    let settings = Conversations::of(&s.info.profile).settings()?;
    let Some(light) = settings.memory_model else {
        return Ok(None);
    };
    let labels = light.labels();
    Ok(Some(Arc::new(Local {
        s: shared.clone(),
        light,
        labels,
    })))
}

/// The light model, run by this agent's own executor.
struct Local {
    s: Weak<Shared>,
    light: Light,
    labels: Audience,
}

#[async_trait::async_trait]
impl Model for Local {
    fn labels(&self) -> &Audience {
        &self.labels
    }

    async fn ask(&self, prompt: String) -> Result<String> {
        let s = self.s.upgrade().context("the agent stopped")?;
        let executor = s.executor.clone().context("this agent runs no model")?;
        let provider = self.light.provider;
        ensure!(
            executor.providers().contains(&provider),
            "this agent has no {provider} model to update the working memory with"
        );
        let mut task = LlmTask::new(provider, prompt);
        task.model.clone_from(&self.light.model);
        task.question_only = true;
        let folder = crate::factory::draft::EmptyFolder::new()?;
        let ctx = TaskContext::new(Access::ReadOnly, folder.path());
        let ran = tokio::time::timeout(
            LIGHT_WAIT,
            s.agent.while_online(executor.execute(&task, &ctx)),
        )
        .await
        .context("the light model took too long")??;
        Ok(ran.output)
    }
}

fn now() -> u64 {
    super::chat_actions::now()
}

fn refused(e: anyhow::Error) -> ApiError {
    bad_request(format!("{e:#}"))
}

/// What the panel of conversation `id`'s working memory shows now (see [`owner::panel`]), with
/// the conversation's id, whether an update of it runs or waits to (`updating`), and whether a
/// light model is named to update it (`light_model`); not found when there is no such
/// conversation.
fn panel_now(s: &AppState, id: &str) -> Result<Value, ApiError> {
    let conversation = find(s, id)?;
    let store = Conversations::of(&s.info.profile);
    let settings = store.settings().map_err(internal)?;
    let loaded = store.memory(id);
    let shown = owner::panel(&conversation, &loaded, settings.memory_cap(), now());
    let mut panel = serde_json::to_value(&shown).map_err(internal)?;
    panel["conversation"] = json!(conversation.id);
    panel["updating"] = json!(updates(s).updating(id));
    panel["light_model"] = json!(settings.memory_model.is_some());
    Ok(panel)
}

/// `GET /api/chat/conversations/{id}/memory`: what conversation `id`'s working memory holds
/// ("What this conversation remembers"), at hand or archived: its items, each with the messages
/// it cites (`cites`: each by its id, with its place `seq` to link to when the conversation holds
/// it), the Microsoft 365 labels of what it cites and whether it cites a correction; its
/// forgotten items apart (`forgotten`), the turns marked as corrections, how far it is behind,
/// and, at the end of a long conversation, the items offered to keep (`candidates`). Showing it
/// changes nothing.
pub(super) async fn panel(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    Ok(no_store(Json(panel_now(&s, &id)?)).into_response())
}

/// Makes the owner's `change` to item `item` of conversation `id`'s working memory (see
/// [`Conversations::change_memory_item`]): the panel as it is then.
fn change(s: &AppState, id: &str, item: &str, change: &Change) -> Result<Json<Value>, ApiError> {
    find(s, id)?;
    Conversations::of(&s.info.profile)
        .change_memory_item(id, item, change, now())
        .map_err(refused)?
        .ok_or_else(not_found)?;
    changed(s, id);
    Ok(Json(panel_now(s, id)?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EditBody {
    text: String,
    /// What it is now, when that changes too.
    #[serde(default)]
    kind: Option<Kind>,
}

/// `POST /api/chat/conversations/{id}/memory/items/{item}` with `{"text": "...", "kind"?:
/// "fact"}`: the owner gives an item their words (one line, secrets redacted), of another kind
/// when given. It cites the messages it cited, so it goes to the responders it went to; no
/// update changes its words after. Answers the panel.
pub(super) async fn edit(
    State(s): State<AppState>,
    Path((id, item)): Path<(String, String)>,
    body: Result<Json<EditBody>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(body) = body.map_err(|e| bad_request(e.body_text()))?;
    let edit = Change::Edit {
        text: body.text,
        kind: body.kind,
    };
    change(&s, &id, &item, &edit)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PinBody {
    pinned: bool,
}

/// `POST /api/chat/conversations/{id}/memory/items/{item}/pin` with `{"pinned": true}`: pins an
/// item, which goes with each question's pinned items to the responders that may see what it
/// cites, or unpins it. Answers the panel.
pub(super) async fn pin(
    State(s): State<AppState>,
    Path((id, item)): Path<(String, String)>,
    body: Result<Json<PinBody>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(body) = body.map_err(|e| bad_request(e.body_text()))?;
    change(&s, &id, &item, &Change::Pin(body.pinned))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ForgetBody {
    forgotten: bool,
}

/// `POST /api/chat/conversations/{id}/memory/items/{item}/forget` with `{"forgotten": true}`:
/// forgets an item, which is archived and goes to no responder, or restores a forgotten one as
/// it was (`false`). Each writes a line in the audit log naming the item and its conversation by
/// their ids. Answers the panel.
pub(super) async fn forget(
    State(s): State<AppState>,
    Path((id, item)): Path<(String, String)>,
    body: Result<Json<ForgetBody>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(body) = body.map_err(|e| bad_request(e.body_text()))?;
    change(&s, &id, &item, &Change::Forget(body.forgotten))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct KeepBody {
    /// `topic` or `decisions`.
    to: String,
    /// The topic's name, to keep it in a topic.
    #[serde(default)]
    topic: Option<String>,
    /// The topic's sharing scope: `private`, `own`, `peers` (with `peers` and `squads`) or
    /// `any`; left out, a new topic gets a new topic's, and one there is keeps its own.
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    peers: Vec<String>,
    #[serde(default)]
    squads: Vec<String>,
}

impl KeepBody {
    /// Where the owner keeps the item; refused, saying why, when the body doesn't say one place.
    fn to(self) -> Result<To, ApiError> {
        let scoped = self.scope.is_some() || !self.peers.is_empty() || !self.squads.is_empty();
        match self.to.as_str() {
            "decisions" if self.topic.is_none() && !scoped => Ok(To::Decisions),
            "decisions" => Err(bad_request("your decisions take no topic or scope")),
            "topic" => {
                let name = self
                    .topic
                    .filter(|name| !name.trim().is_empty())
                    .ok_or_else(|| bad_request("name the knowledge topic to keep it in"))?;
                let scope = match &self.scope {
                    Some(scope) => {
                        Some(Scope::parse(scope, &self.peers, &self.squads).map_err(refused)?)
                    }
                    None if !scoped => None,
                    None => return Err(bad_request("name the scope its peers and squads go with")),
                };
                Ok(To::Topic { name, scope })
            }
            _ => Err(bad_request(
                "keep it in a knowledge topic (\"topic\") or in your decisions (\"decisions\")",
            )),
        }
    }
}

/// `POST /api/chat/conversations/{id}/memory/items/{item}/keep` with `{"to": "topic", "topic":
/// "launch-notes", "scope"?: "own"}` or `{"to": "decisions"}`: "Keep this". Only on this
/// request, the owner's, the item goes to a knowledge topic or to their decisions, naming the
/// conversation and the messages it comes from by their ids (see [`keep::keep`]); the item
/// records where it went, and a line in the audit log says so by their ids. An item holding
/// Microsoft 365 content keeps its labels, and is refused where they couldn't go. Answers the
/// panel, with where it went (`kept`).
pub(super) async fn keep(
    State(s): State<AppState>,
    Path((id, item)): Path<(String, String)>,
    body: Result<Json<KeepBody>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(body) = body.map_err(|e| bad_request(e.body_text()))?;
    let to = body.to()?;
    find(&s, &id)?;
    let profile = s.profile_now();
    let kb = profile.knowledge();
    let recipients = crate::plan::Recipients::of(&s.agent, &profile);
    let squads = s.squads.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let at = now();
    let (_, kept) = Conversations::of(&s.info.profile)
        .keep_memory_item(&id, &item, at, |conversation, found| {
            keep::keep(&kb, conversation, found, &to, &recipients, &squads, at)
        })
        .map_err(refused)?
        .ok_or_else(not_found)?;
    s.system(
        "info",
        format!(
            "Kept item {item} of a chat conversation's memory in knowledge topic {}",
            kept.topic
        ),
    );
    // The knowledge list is part of the ops view.
    s.send(json!({ "type": "ops" }));
    changed(&s, &id);
    let mut panel = panel_now(&s, &id)?;
    panel["kept"] = json!(kept);
    Ok(Json(panel))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CorrectionBody {
    correction: bool,
}

/// `POST /api/chat/conversations/{id}/messages/{message}/correction` with `{"correction":
/// true}`: the owner marks answer `message` (its id) as a correction, or no longer
/// (`false`). Marked, an update is queued: it sends the light model the answer's turn again,
/// saying it is a correction, so the items it corrects are updated. Answers the panel.
pub(super) async fn correction(
    State(s): State<AppState>,
    Path((id, message)): Path<(String, String)>,
    body: Result<Json<CorrectionBody>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(body) = body.map_err(|e| bad_request(e.body_text()))?;
    find(&s, &id)?;
    Conversations::of(&s.info.profile)
        .mark_correction(&id, &message, body.correction, now())
        .map_err(refused)?
        .ok_or_else(not_found)?;
    changed(&s, &id);
    if body.correction {
        queue(&s, &id);
    }
    Ok(Json(panel_now(&s, &id)?))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use axum::extract::Query;
    use serde_json::json;
    use tokio::sync::Semaphore;

    use super::*;
    use crate::agent::{Agent, AgentConfig, Network};
    use crate::chats::memory::update::{JUDGE_ASK, Outcome, PATCH_ASK};
    use crate::chats::memory::{Loaded, Memory};
    use crate::chats::{Message, With};
    use crate::llm::{Executor, Provider, Ran};
    use crate::models::Offered;
    use crate::profile::Profile;
    use crate::ui::{UiInfo, chats, models, settings_history, start};

    /// A call this agent's executor got: its provider, model, whether it was a question only,
    /// its access, and its prompt.
    type Call = (Provider, Option<String>, bool, Access, String);

    /// This agent's executor: it keeps each call, says yes to each item it weighs, and adds a
    /// fact for each answer it is sent once `gate` lets it.
    struct Light {
        calls: Mutex<Vec<Call>>,
        gate: Semaphore,
    }

    impl Light {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                calls: Mutex::new(Vec::new()),
                gate: Semaphore::new(0),
            })
        }
    }

    #[async_trait::async_trait]
    impl Executor for Light {
        fn providers(&self) -> Vec<Provider> {
            vec![Provider::Copilot]
        }

        async fn list_models(&self, provider: Provider) -> Result<Vec<Offered>> {
            assert_eq!(provider, Provider::Copilot);
            Ok(vec![
                Offered {
                    id: "light-1".into(),
                    ..Offered::default()
                },
                Offered {
                    id: "blocked".into(),
                    policy: Some("disabled".into()),
                    ..Offered::default()
                },
            ])
        }

        async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> Result<Ran> {
            self.calls.lock().unwrap().push((
                task.provider,
                task.model.clone(),
                task.question_only,
                ctx.access,
                task.prompt.clone(),
            ));
            if task.prompt.contains(JUDGE_ASK) {
                return Ok(Ran::new("yes", None));
            }
            self.gate.acquire().await?.forget();
            let ops: Vec<_> = task
                .prompt
                .lines()
                .filter_map(|line| line.strip_prefix("Answer "))
                .filter_map(|line| line.split_once(" from "))
                .map(|(id, _)| {
                    json!({
                        "op": "add", "kind": "decision", "text": "The launch moved to May 4.",
                        "sources": [id], "confidence": 0.9,
                    })
                })
                .collect();
            Ok(Ran::new(json!({ "ops": ops }).to_string(), None))
        }
    }

    /// #2065 Done when 2: an answer from a peer's agent is kept, and its page told, while the
    /// conversation's memory update it queued is held; the update then runs on this agent's
    /// own executor, with the light model the chat settings name (read-only, a question only),
    /// never as a task sent to the peer, saves the memory and records its metrics. Without a
    /// light model named, an answer queues no update.
    #[tokio::test]
    async fn an_answer_is_kept_while_its_memory_update_runs_held_on_this_agent() {
        let root = tempfile::tempdir().unwrap();
        let light = Light::new();
        let (agent, server) = served(root.path(), Some(light.clone())).await;
        let s = server.shared.clone();
        let store = Conversations::of(&s.info.profile);
        let peer = "7".repeat(64);
        let with = With::Ask {
            target: peer.clone(),
            name: "Ada's agent".into(),
        };
        let at = super::super::chat_actions::now();
        let ask = |task: u64| {
            let (conversation, _) = store.start(with.clone(), at, |_| false).unwrap();
            let question = Message::question("When is the launch?", task, at);
            store
                .ask(&conversation.id, with.clone(), question, &[])
                .unwrap()
                .unwrap();
            conversation.id
        };
        let answer = |task: u64| Message::answer(&peer, "The launch moved to May 4.", task, at);

        let unnamed = ask(1);
        super::super::chats::keep_answer(&s, &unnamed, answer(1));
        assert!(!updates(&s).updating(&unnamed));
        assert!(
            light.calls.lock().unwrap().is_empty(),
            "no light model named"
        );

        let Json(choices) = models::get_own(State(s.clone())).await.unwrap();
        assert_eq!(choices["providers"], json!(["copilot"]));
        assert_eq!(choices["listed"]["copilot"][0]["id"], "light-1");
        let model = json!({
            "provider": "copilot", "model": "light-1", "labels": ["General", "unlabeled"]
        });
        let saved = save(&s, json!({ "memory_model": model })).await.unwrap();
        assert_eq!(saved["memory_model"], model);
        let id = ask(2);
        super::super::chats::keep_answer(&s, &id, answer(2));
        let kept = store.get(&id).unwrap().unwrap();
        let answered = kept.messages.last().unwrap().clone();
        assert_eq!(answered.text, "The launch moved to May 4.");
        tokio::time::timeout(Duration::from_secs(30), async {
            while light.calls.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the update asked the light model");
        assert!(updates(&s).updating(&id), "the update is held");
        assert_eq!(store.memory(&id), Loaded::Missing, "nothing saved yet");

        light.gate.add_permits(1);
        tokio::time::timeout(Duration::from_secs(30), updates(&s).settled(&id))
            .await
            .expect("the update ended");
        let Loaded::Kept(memory) = store.memory(&id) else {
            panic!("the memory wasn't saved");
        };
        let Memory { covers, items, .. } = memory;
        assert_eq!(covers.unwrap().id, answered.id);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].sources, std::slice::from_ref(&answered.id));
        let panel = panel_now(&s, &id).unwrap();
        assert_eq!(panel["light_model"], true);
        assert_eq!(panel["items"][0]["text"], "The launch moved to May 4.");
        let calls = light.calls.lock().unwrap().clone();
        assert_eq!(calls.len(), 2, "one patch, one item weighed");
        assert!(calls[0].4.contains(PATCH_ASK));
        for (provider, model, question_only, access, _) in &calls {
            assert_eq!(*provider, Provider::Copilot);
            assert_eq!(model.as_deref(), Some("light-1"));
            assert!(*question_only);
            assert_eq!(*access, Access::ReadOnly);
        }
        assert!(
            s.tasks.lock().unwrap().is_empty(),
            "no task was started, so none went to the peer"
        );
        let records = store.memory_updates(&id).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].outcome, Outcome::Saved);
        assert_eq!(records[0].lag.turns, 1);
        assert_eq!(store.memory_updates(&unnamed).unwrap(), []);
        drop(server);
        agent.shutdown().await;
    }

    /// This agent and its web UI, on a profile in `root`.
    async fn served(
        root: &std::path::Path,
        executor: Option<Arc<dyn Executor>>,
    ) -> (Agent, crate::ui::UiServer) {
        let profile = Profile::open_in(root, "owner").unwrap();
        let mut config = AgentConfig::new("owner", profile.identity().unwrap());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        let (agent, events) = Agent::bind(config).await.unwrap();
        let info = UiInfo {
            profile,
            network: Network::Local,
            serving: false,
            access: Access::Full,
            workspace: root.to_path_buf(),
            providers: vec![Provider::Copilot],
            accounts: Vec::new(),
            workers: None,
        };
        let server = start(
            agent.clone(),
            events,
            info,
            executor,
            "127.0.0.1:0".parse().unwrap(),
        )
        .await
        .unwrap();
        (agent, server)
    }

    async fn settings(s: &AppState) -> Value {
        let query = Query(serde_json::from_value(json!({})).unwrap());
        let Json(reply) = chats::settings(State(s.clone()), query).await.unwrap();
        reply["settings"].clone()
    }

    async fn save(s: &AppState, body: Value) -> Result<Value, ApiError> {
        let Json(reply) = chats::set_settings(State(s.clone()), Ok(Json(body))).await?;
        Ok(reply["settings"].clone())
    }

    #[tokio::test]
    async fn chat_memory_refuses_unavailable_models_without_saving_any_change() {
        let root = tempfile::tempdir().unwrap();
        let (agent, server) = served(root.path(), Some(Light::new())).await;
        let s = &server.shared;
        for (provider, model, why) in [
            ("other", "light-1", "This agent has no provider other"),
            ("claude", "light-1", "This agent has no provider claude"),
            (
                "copilot",
                "missing",
                "This agent has no model missing on copilot",
            ),
            (
                "copilot",
                "blocked",
                "This agent has no model blocked on copilot",
            ),
        ] {
            let change = json!({
                "memory_model": { "provider": provider, "model": model }, "memory_chars": 800
            });
            let (status, Json(error)) = save(s, change).await.unwrap_err();
            assert_eq!(status, 400);
            assert_eq!(error["error"], why);
        }
        let mut models = crate::models::Models::new();
        crate::models::set_allowed(&mut models, Provider::Copilot, &["other".into()]).unwrap();
        agent.set_models(models);
        let change = json!({ "memory_model": { "provider": "copilot", "model": "light-1" } });
        let (status, Json(error)) = save(s, change).await.unwrap_err();
        assert_eq!(status, 400);
        assert!(error["error"].as_str().unwrap().contains("light-1"));
        let got = settings(s).await;
        assert_eq!(got.get("memory_model"), Some(&Value::Null));
        assert_eq!(got["memory_chars"], 2_000);
        assert!(!crate::settings_history::History::path(&s.info.profile.dir).exists());
        drop(server);
        agent.shutdown().await;
    }

    #[tokio::test]
    async fn chat_memory_limits_include_both_endpoints_and_say_the_range_on_refusal() {
        let root = tempfile::tempdir().unwrap();
        let (agent, server) = served(root.path(), None).await;
        let s = &server.shared;
        for chars in [500, 20_000] {
            save(s, json!({ "memory_chars": chars })).await.unwrap();
            assert_eq!(settings(s).await["memory_chars"], chars);
        }
        for chars in [-1_i64, 499, 20_001, 4_294_967_296] {
            let (status, Json(error)) =
                save(s, json!({ "memory_chars": chars })).await.unwrap_err();
            assert_eq!(status, 400);
            assert!(
                error["error"].as_str().unwrap().contains("500 to 20000"),
                "{error}"
            );
        }
        assert_eq!(settings(s).await["memory_chars"], 20_000);
        let reset = save(s, json!({ "memory_chars": null })).await.unwrap();
        assert_eq!(reset["memory_chars"], 2_000);
        drop(server);
        agent.shutdown().await;
    }

    #[tokio::test]
    async fn chat_memory_settings_round_trip_and_record_only_changes_in_history() {
        let root = tempfile::tempdir().unwrap();
        let (agent, server) = served(root.path(), Some(Light::new())).await;
        let s = &server.shared;
        let mut model = json!({
            "provider": "copilot", "model": "light-1", "labels": ["General", "unlabeled"]
        });
        let body = json!({ "memory_model": model, "memory_chars": 800 });
        for _ in 0..2 {
            save(s, body.clone()).await.unwrap();
        }
        let got = settings(s).await;
        assert_eq!(got["memory_model"], model);
        assert_eq!(got["memory_chars"], 800);
        model["labels"] = json!(["General"]);
        save(s, json!({ "memory_model": model })).await.unwrap();
        let listed = agent.listed().remove(&Provider::Copilot).unwrap();
        agent.set_offers(Provider::Copilot, Vec::new());
        let off = save(s, json!({ "memory_model": null })).await.unwrap();
        assert_eq!(off.get("memory_model"), Some(&Value::Null));
        assert_eq!(settings(s).await, off);
        assert_eq!(off["memory_chars"], 800);

        let query = Query(serde_json::from_value(json!({})).unwrap());
        let Json(history) = settings_history::list(State(s.clone()), query)
            .await
            .unwrap();
        let changes = |key: &str| {
            &history["settings"]
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["setting"] == key)
                .unwrap()["changes"]
        };
        let sizes = changes("chat.memory_chars");
        assert_eq!(sizes.as_array().unwrap().len(), 1);
        assert!(sizes[0]["before"].is_null());
        assert_eq!(sizes[0]["after"], 800);
        assert_eq!(sizes[0]["restorable"], true);
        let models = changes("chat.memory_model");
        assert_eq!(models.as_array().unwrap().len(), 3);
        assert_eq!(models[2]["after"], body["memory_model"]);
        assert_eq!(models[1]["after"], model);
        assert_eq!(models[1]["restorable"], false);
        assert_eq!(models[0]["before"], model);
        assert!(models[0]["after"].is_null());
        assert_eq!(models[0]["by"]["kind"], "owner");
        assert_eq!(models[0]["via"], "web_ui");
        let restore = |setting: &str| {
            let body = json!({ "setting": setting, "change": changes(setting)[0]["id"] });
            settings_history::restore(
                State(s.clone()),
                Json(serde_json::from_value(body).unwrap()),
            )
        };
        let error = restore("chat.memory_model").await.unwrap_err();
        assert_eq!(error.0, 400);
        assert_eq!(settings(s).await, off);
        agent.set_offers(Provider::Copilot, listed);
        let Json(restored) = restore("chat.memory_model").await.unwrap();
        assert_eq!(
            restored["settings"][0]["changes"][0]["restores"],
            models[0]["id"]
        );
        assert_eq!(settings(s).await["memory_model"], model);
        assert_eq!(restore("chat.memory_model").await.unwrap_err().0, 409);
        let Json(_) = restore("chat.memory_chars").await.unwrap();
        let got = settings(s).await;
        assert_eq!(got["memory_chars"], 2_000);
        assert_eq!(got["memory_model"], model);
        drop(server);
        agent.shutdown().await;
    }

    /// The web UI's answer to `method` `path` with `body`, sent with bearer `token` (none: no
    /// token): its status and JSON.
    async fn call(
        s: &Shared,
        token: Option<&str>,
        method: reqwest::Method,
        path: &str,
        body: Value,
    ) -> (u16, Value) {
        let port = s.port.load(std::sync::atomic::Ordering::Relaxed);
        let client = crate::workiq::client::http_client_builder(Duration::from_secs(60))
            .unwrap()
            .no_proxy()
            .build()
            .unwrap();
        let mut request = client.request(method, format!("http://127.0.0.1:{port}{path}"));
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        if !body.is_null() {
            request = request
                .header("content-type", "application/json")
                .body(body.to_string());
        }
        let reply = request.send().await.unwrap();
        let status = reply.status().as_u16();
        let text = reply.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(json!(text)))
    }

    /// What the owner did with memory items, as the profile's audit log has it.
    fn audited(s: &Shared) -> Vec<crate::audit::ChatMemoryRecord> {
        crate::audit::AuditLog::read_records(&s.info.profile.audit_path(), 100)
            .unwrap()
            .into_iter()
            .filter_map(|record| match record {
                crate::audit::AuditRecord::ChatMemory(record) => Some(*record),
                _ => None,
            })
            .collect()
    }

    /// #2067: only the owner's own session reaches a conversation's working memory. Without the
    /// web UI's token, or with the integration token of an agent connected over MCP or A2A, the
    /// panel isn't served, and editing, pinning, forgetting or keeping an item, or marking an
    /// answer as a correction, is refused: nothing changes, nothing is kept in the knowledge
    /// base, nothing is audited. With it, the panel shows each item with the messages it cites,
    /// linked by their places; forgetting one archives it, with an audit line by its id that the
    /// audit list shows; "Keep this" writes the topic naming the conversation and the messages,
    /// only when the request says where; and an answer marked as a correction is pending.
    #[tokio::test]
    async fn only_the_owners_session_reads_and_changes_a_conversations_memory() {
        use reqwest::Method;

        let root = tempfile::tempdir().unwrap();
        let (agent, server) = served(root.path(), None).await;
        let s = server.shared.clone();
        let store = Conversations::of(&s.info.profile);
        let local = With::Ask {
            target: "local".into(),
            name: "this agent".into(),
        };
        let at = super::super::chat_actions::now();
        let (conversation, _) = store.start(local.clone(), at, |_| false).unwrap();
        let id = conversation.id;
        let mut turns = Vec::new();
        for (task, question, answer) in [
            (1, "When is the launch?", "On May 4."),
            (2, "Has it moved?", "Yes: to May 6."),
        ] {
            let question = Message::question(question, task, at);
            store
                .ask(&id, local.clone(), question, &[])
                .unwrap()
                .unwrap();
            let answer = Message::answer("local", answer, task, at);
            let (kept, _) = store.answered(&id, answer).unwrap().unwrap();
            turns.push(kept.messages.last().unwrap().id.clone());
        }
        let (first, second) = (turns[0].clone(), turns[1].clone());
        let add = |kind: Kind, text: &str, source: &str| crate::chats::memory::Op::Add {
            kind,
            text: text.to_owned(),
            sources: vec![source.to_owned()],
            confidence: 0.9,
        };
        let patch = crate::chats::memory::Patch {
            base: 0,
            covers: crate::chats::memory::Covers {
                id: second.clone(),
                seq: 3,
            },
            ops: vec![
                add(Kind::Fact, "The launch is on May 4", &first),
                add(Kind::Step, "Book the venue", &second),
            ],
        };
        store
            .commit_memory(&id, &patch, &[], 2_000)
            .unwrap()
            .unwrap();
        let owner = Some(s.token.as_str());
        let (status, connected) = call(&s, owner, Method::POST, "/api/connect", Value::Null).await;
        assert_eq!(status, 200, "{connected}");
        let integration = connected["token"].as_str().unwrap().to_owned();

        let base = format!("/api/chat/conversations/{id}");
        let item = |n: &str, what: &str| format!("{base}/memory/items/{n}{what}");
        let correction = format!("{base}/messages/{second}/correction");
        let requests = [
            (Method::GET, format!("{base}/memory"), Value::Null),
            (
                Method::POST,
                item("i1", ""),
                json!({ "text": "We launch on May 6" }),
            ),
            (Method::POST, item("i1", "/pin"), json!({ "pinned": true })),
            (
                Method::POST,
                item("i2", "/forget"),
                json!({ "forgotten": true }),
            ),
            (
                Method::POST,
                item("i1", "/keep"),
                json!({ "to": "topic", "topic": "launch" }),
            ),
            (
                Method::POST,
                item("i1", "/keep"),
                json!({ "to": "decisions" }),
            ),
            (
                Method::POST,
                correction.clone(),
                json!({ "correction": true }),
            ),
        ];
        let before = store.memory(&id);
        for token in [None, Some(integration.as_str())] {
            for (method, path, body) in &requests {
                let (status, denied) = call(&s, token, method.clone(), path, body.clone()).await;
                assert_eq!(status, 401, "{method} {path}: {denied}");
                assert!(!denied.to_string().contains("May"), "{path}: {denied}");
            }
        }
        assert_eq!(store.memory(&id), before, "nothing changed");
        let kb = s.info.profile.knowledge();
        for topic in ["launch", crate::knowledge::decisions::TOPIC] {
            assert_eq!(kb.read_if_exists(topic).unwrap(), None, "{topic}");
        }
        assert!(audited(&s).is_empty());

        let (status, panel) = call(&s, owner, Method::GET, &requests[0].1, Value::Null).await;
        assert_eq!(status, 200, "{panel}");
        assert_eq!(panel["conversation"], json!(id));
        assert_eq!(panel["state"], "kept");
        assert_eq!(panel["light_model"], false);
        assert_eq!(panel["items"][0]["text"], "The launch is on May 4");
        assert_eq!(
            panel["items"][0]["cites"],
            json!([{ "id": first, "seq": 1, "role": "answer" }])
        );
        assert_eq!(panel["items"][1]["kind"], "step");

        let (status, forgot) = call(
            &s,
            owner,
            Method::POST,
            &item("i2", "/forget"),
            json!({ "forgotten": true }),
        )
        .await;
        assert_eq!(status, 200, "{forgot}");
        assert_eq!(forgot["forgotten"][0]["id"], "i2");
        assert_eq!(forgot["items"].as_array().unwrap().len(), 1);
        for wrong in [
            json!({ "to": "somewhere" }),
            json!({ "to": "topic" }),
            json!({ "to": "decisions", "topic": "launch" }),
        ] {
            let (status, refused) =
                call(&s, owner, Method::POST, &item("i1", "/keep"), wrong).await;
            assert_eq!(status, 400, "{refused}");
        }
        let (status, kept) = call(
            &s,
            owner,
            Method::POST,
            &item("i1", "/keep"),
            json!({ "to": "topic", "topic": "launch" }),
        )
        .await;
        assert_eq!(status, 200, "{kept}");
        assert_eq!(kept["kept"]["topic"], "launch");
        assert_eq!(kept["items"][0]["by_owner"]["kept"][0]["topic"], "launch");
        let line = kb.read("launch").unwrap();
        assert!(
            line.contains(&format!("chat conversation {id}, messages {first}")),
            "{line}"
        );

        let (status, marked) = call(
            &s,
            owner,
            Method::POST,
            &correction,
            json!({ "correction": true }),
        )
        .await;
        assert_eq!(status, 200, "{marked}");
        assert_eq!(marked["corrections"][0]["answer"], json!(second));
        assert_eq!(marked["corrections"][0]["pending"], true);
        assert_eq!(marked["corrections"][0]["seq"], 3);

        let records: Vec<_> = audited(&s)
            .into_iter()
            .map(|record| (record.chat_memory, record.item, record.topic))
            .collect();
        let forgotten = crate::audit::ChatMemoryEvent::Forgotten;
        let kept_in = crate::audit::ChatMemoryEvent::Kept;
        assert_eq!(
            records,
            [
                (forgotten, "i2".to_owned(), None),
                (kept_in, "i1".to_owned(), Some("launch".to_owned())),
            ]
        );
        let (status, audit) = call(&s, owner, Method::GET, "/api/audit", Value::Null).await;
        assert_eq!(status, 200, "{audit}");
        let said = format!("Item i2 of chat conversation {id}'s memory forgotten");
        let lines: Vec<&Value> = audit["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| &entry["conversation_text"])
            .collect();
        assert!(lines.contains(&&json!(said)), "{audit}");
        drop(server);
        agent.shutdown().await;
    }
}
