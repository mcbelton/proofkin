//! The working memory's updates on the owner's web UI (#2065, see
//! [`crate::chats::memory::update`]). Once an answer is kept in its conversation, an update of
//! that conversation's memory is queued ([`queue`]) and the answer goes on without waiting for
//! it. Each update runs on this agent, through its own executor, with the light model the chat
//! settings name (`memory_model`): never on a peer. Without one named, nothing is updated.

use std::sync::{Arc, Weak};
use std::time::Duration;

use anyhow::{Context, Result, ensure};

use super::{AppState, Shared};
use crate::chats::Conversations;
use crate::chats::memory::update::{Light, Model, Updates};
use crate::llm::{Access, LlmTask, TaskContext};
use crate::workiq::content::Audience;

/// How long the light model may take to answer one prompt.
const LIGHT_WAIT: Duration = Duration::from_secs(120);

/// Queues an update of conversation `id`'s working memory and returns at once: only with a
/// model on this agent and a light model named in the chat settings.
pub(super) fn queue(s: &AppState, id: &str) {
    if s.executor.is_none() {
        return;
    }
    let named = Conversations::of(&s.info.profile)
        .settings()
        .map(|settings| settings.memory_model.is_some());
    if matches!(named, Ok(true)) {
        updates(s).queue(id);
    }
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

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use serde_json::json;
    use tokio::sync::Semaphore;

    use super::*;
    use crate::agent::{Agent, AgentConfig, Network};
    use crate::chats::memory::update::{JUDGE_ASK, Outcome, PATCH_ASK};
    use crate::chats::memory::{Loaded, Memory};
    use crate::chats::{Message, With};
    use crate::llm::{Executor, Provider, Ran};
    use crate::profile::Profile;
    use crate::ui::{UiInfo, start};

    /// A call this agent's executor got: its provider, model, whether it was a question only,
    /// its access, and its prompt.
    type Call = (Provider, Option<String>, bool, Access, String);

    /// This agent's executor: it keeps each call, says yes to each item it weighs, and adds a
    /// fact for each answer it is sent once `gate` lets it.
    struct Light {
        calls: Mutex<Vec<Call>>,
        gate: Semaphore,
    }

    #[async_trait::async_trait]
    impl Executor for Light {
        fn providers(&self) -> Vec<Provider> {
            vec![Provider::Copilot]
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
        let mut config = AgentConfig::new(
            "owner",
            Profile::open_in(root.path(), "owner")
                .unwrap()
                .identity()
                .unwrap(),
        );
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        let (agent, events) = Agent::bind(config).await.unwrap();
        let light = Arc::new(Light {
            calls: Mutex::new(Vec::new()),
            gate: Semaphore::new(0),
        });
        let server = start(
            agent.clone(),
            events,
            UiInfo {
                profile: Profile::open_in(root.path(), "owner").unwrap(),
                network: Network::Local,
                serving: false,
                access: Access::Full,
                workspace: root.path().to_path_buf(),
                providers: vec![Provider::Copilot],
                accounts: Vec::new(),
                workers: None,
            },
            Some(light.clone() as Arc<dyn Executor>),
            "127.0.0.1:0".parse().unwrap(),
        )
        .await
        .unwrap();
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

        store
            .change_settings(json!({
                "memory_model": { "provider": "copilot", "model": "light-1" },
            }))
            .unwrap();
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
}
