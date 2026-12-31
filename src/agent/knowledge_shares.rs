//! The owner's knowledge beyond its sharing scope (#1551, see [`crate::knowledge::scope`]), on
//! both sides of a share.
//!
//! On the boss, a plan step that would take a topic or profile skill to a peer outside its
//! scope waits for an approval ([`KnowledgeAsk`]) that names it by its name, size and hash, the
//! peer and why. The owner answers it here (it is among [`Agent::approvals`]), or the boss does
//! for them when they turned on delegated knowledge approvals and the topic may be (see
//! [`crate::knowledge::scope::Part::delegable`]): the peer it would go to never can. An approval
//! may widen the scope for good; a refusal runs the step without it, or stops the step.
//!
//! On a peer, a task from another person's agent that carries their knowledge
//! ([`LlmTask::shared`]) is noted ([`ReceivedKnowledge`]), and the lesson its memory would learn
//! from the task waits: the peer keeps nothing of it, as its own topic or in what its memory
//! learns, until its owner approves that on the peer. What waits is held in memory only, so a
//! restart keeps nothing of it.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;

use anyhow::{Result, anyhow, bail};
use iroh::EndpointId;
use serde::Serialize;

use super::{Agent, ApprovalInfo, Event, Inner};
use crate::factory::memory::Lesson;
use crate::knowledge::KnowledgeBase;
use crate::knowledge::scope::{Kind, SharedKnowledge};
use crate::llm::LlmTask;

/// The most received knowledge a peer holds for its owner: the oldest goes first.
const MAX_RECEIVED: usize = 20;

/// The most lessons that wait for their requesters to take the answers they come from: the
/// oldest goes first, as nothing says when an answer isn't taken.
const MAX_UNACCEPTED: usize = 100;

/// An approval a plan step waits for to take a topic or profile skill of the owner's to a peer
/// outside its sharing scope: what, by its name, scope, size and hash (never its text), the
/// peer and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KnowledgeAsk {
    pub run: String,
    pub step: String,
    pub kind: Kind,
    pub name: String,
    /// Its sharing scope, in words (`own`, `peers @alice, #devboxes`).
    pub scope: String,
    pub chars: usize,
    pub sha256: String,
    /// The peer the step would take it to: its name on the allowlist, and its key.
    pub peer: String,
    pub peer_id: String,
    pub why: String,
}

impl KnowledgeAsk {
    /// How the approvals list titles it.
    pub fn title(&self) -> String {
        format!("Share {} {} with {}", self.kind, self.name, self.peer)
    }

    /// What the approvals list says of it.
    pub fn text(&self) -> String {
        format!(
            "Step {} of run {} would take {} {} ({}, {} characters, SHA-256 {}…) to {}, \
             outside its sharing scope: {}.\n\nApprove to share it this once, or widen its \
             scope for good; refuse to run the step without it, or to stop the step.",
            self.step,
            self.run,
            self.kind,
            self.name,
            self.scope,
            crate::llm::thousands(self.chars as u64),
            &self.sha256[..self.sha256.len().min(12)],
            self.peer,
            self.why
        )
    }

    /// Whether `other` asks for the same share: of the same topic or skill, as its hash says,
    /// to the same peer, in the same step of the same run. Its scope and why may have changed
    /// since, as an approval that widens its scope changes them.
    fn same_share(&self, other: &KnowledgeAsk) -> bool {
        (&self.run, &self.step, self.kind, &self.name)
            == (&other.run, &other.step, other.kind, &other.name)
            && (self.chars, &self.sha256) == (other.chars, &other.sha256)
            && (&self.peer, &self.peer_id) == (&other.peer, &other.peer_id)
    }
}

/// How a [`KnowledgeAsk`] was answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KnowledgeAnswer {
    /// It may go to the peer.
    pub share: bool,
    /// Who answered: `you` (the owner), or the boss for them (see [`crate::signoff`]).
    pub by: String,
    /// Approved: the scope it now has for good, if the approval widened it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub widened: Option<String>,
    /// Refused: the step stops, rather than running without it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub stop: bool,
}

/// Who answers for the owner in the web UI.
pub const OWNER: &str = "you";

/// The open [`KnowledgeAsk`]s, by approval id, and the answered ones until their run takes
/// the answer.
#[derive(Debug, Default)]
pub(super) struct KnowledgeAsks {
    open: BTreeMap<u64, KnowledgeAsk>,
    /// When each open one was asked, in Unix milliseconds.
    since: BTreeMap<u64, u64>,
    answered: BTreeMap<u64, (KnowledgeAsk, KnowledgeAnswer)>,
}

impl KnowledgeAsks {
    /// The answer to the same share as `ask` (see [`KnowledgeAsk::same_share`]), taken.
    fn take_answer(&mut self, ask: &KnowledgeAsk) -> Option<KnowledgeAnswer> {
        let id = self
            .answered
            .iter()
            .find(|(_, (asked, _))| asked.same_share(ask))
            .map(|(id, _)| *id)?;
        self.answered.remove(&id).map(|(_, answer)| answer)
    }
}

/// Knowledge of another person's that a task from their agent carried, waiting for this
/// agent's owner to keep it or not: each topic or skill by its name, size and hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReceivedKnowledge {
    pub id: u64,
    /// The agent that sent it: its name on the allowlist, and its key.
    pub from: String,
    pub from_id: String,
    pub task_id: u64,
    /// When it came, in Unix milliseconds.
    pub at_ms: u64,
    pub parts: Vec<ReceivedPart>,
    /// The lesson this agent's memory would learn from the task waits for its owner.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub lesson: bool,
}

/// One topic or skill of a [`ReceivedKnowledge`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReceivedPart {
    #[serde(flatten)]
    pub part: SharedKnowledge,
    /// Its text was in the task with its hash: it can be kept as a topic.
    pub keepable: bool,
}

#[derive(Debug)]
pub(super) struct Received {
    info: ReceivedKnowledge,
    /// Each part's text, as the task had it.
    texts: Vec<Option<String>>,
    held: Option<Lesson>,
}

/// A lesson from a plan step whose requester hasn't said yet that it takes the step's answer
/// (#4569).
#[derive(Debug)]
pub(super) struct Unaccepted {
    from: EndpointId,
    task_id: u64,
    /// Whether its task carried another person's knowledge.
    others: bool,
    lesson: Lesson,
}

/// What [`Inner::note_received`] noted, by id.
#[derive(Debug, Default)]
pub(super) struct ReceivedStore(BTreeMap<u64, Received>);

impl Agent {
    /// The answer to `ask` once it has one, taken once: none while it waits. Asks the owner
    /// first, unless the same approval is open already.
    pub(crate) fn knowledge_approval(&self, ask: &KnowledgeAsk) -> Option<KnowledgeAnswer> {
        let mut asks = self.inner.knowledge_asks.lock().unwrap();
        if let Some(answer) = asks.take_answer(ask) {
            return Some(answer);
        }
        if asks.open.values().any(|open| open.same_share(ask)) {
            return None;
        }
        let id = self.inner.next_task_id.fetch_add(1, Ordering::Relaxed);
        asks.open.insert(id, ask.clone());
        asks.since.insert(id, crate::check_history::now_ms());
        drop(asks);
        let _ = self.inner.events.send(Event::ApprovalRequested {
            id,
            from: self.inner.name.clone(),
            title: ask.title(),
        });
        None
    }

    /// The answer `ask` got, taken once, if it was asked and answered; it asks nothing. For a
    /// share within its scope now that an approval of it widened the scope: who approved it
    /// goes in the audit.
    pub(crate) fn answered_knowledge(&self, ask: &KnowledgeAsk) -> Option<KnowledgeAnswer> {
        self.inner.knowledge_asks.lock().unwrap().take_answer(ask)
    }

    /// Withdraws the approvals run `run` waits for: of step `step` only, but those for peer
    /// `but` (none: every step's, and every peer's), answered or not.
    pub(crate) fn withdraw_knowledge_asks(&self, run: &str, step: Option<&str>, but: Option<&str>) {
        let gone = |ask: &KnowledgeAsk| {
            ask.run == run
                && step.is_none_or(|step| ask.step == step)
                && but.is_none_or(|peer| ask.peer != peer)
        };
        let closed: Vec<u64> = {
            let mut asks = self.inner.knowledge_asks.lock().unwrap();
            asks.answered.retain(|_, (ask, _)| !gone(ask));
            let closed: Vec<u64> = asks
                .open
                .iter()
                .filter(|(_, ask)| gone(ask))
                .map(|(id, _)| *id)
                .collect();
            for id in &closed {
                asks.open.remove(id);
                asks.since.remove(id);
            }
            closed
        };
        for id in closed {
            let _ = self.inner.events.send(Event::ApprovalClosed { id });
        }
    }

    /// The approvals to share knowledge beyond its scope that wait for the owner, by id.
    pub fn knowledge_asks(&self) -> Vec<(u64, KnowledgeAsk)> {
        let asks = self.inner.knowledge_asks.lock().unwrap();
        asks.open
            .iter()
            .map(|(id, ask)| (*id, ask.clone()))
            .collect()
    }

    /// The approval `id` waits for, if it is one to share knowledge.
    pub fn knowledge_ask(&self, id: u64) -> Option<KnowledgeAsk> {
        self.inner
            .knowledge_asks
            .lock()
            .unwrap()
            .open
            .get(&id)
            .cloned()
    }

    /// Answers knowledge approval `id` as its owner (see [`KnowledgeAnswer`]); its run takes
    /// the answer when it next looks. Fails if no such approval waits.
    pub fn answer_knowledge(&self, id: u64, answer: KnowledgeAnswer) -> Result<KnowledgeAsk> {
        let ask = {
            let mut asks = self.inner.knowledge_asks.lock().unwrap();
            let ask = asks
                .open
                .remove(&id)
                .ok_or_else(|| anyhow!("there is no open approval to share knowledge {id}"))?;
            asks.since.remove(&id);
            asks.answered.insert(id, (ask.clone(), answer));
            ask
        };
        let _ = self.inner.events.send(Event::ApprovalClosed { id });
        Ok(ask)
    }

    /// Answers approval request `id` if it is one to share knowledge: approved, it is shared
    /// this once; rejected, the step runs without it. Only its owner answers it. None when it
    /// isn't one.
    pub(super) fn answer_knowledge_approval(
        &self,
        id: u64,
        answer: super::Answer,
        delegated: bool,
    ) -> Option<Result<()>> {
        self.knowledge_ask(id)?;
        if delegated {
            return Some(Err(anyhow!(
                "the boss approves sharing knowledge only as delegated knowledge approvals let it"
            )));
        }
        let share = match answer {
            super::Answer::Approve => true,
            super::Answer::Reject => false,
            super::Answer::Changes => {
                return Some(Err(anyhow!("request {id} can only be approved or refused")));
            }
        };
        let answered = KnowledgeAnswer {
            share,
            by: OWNER.to_owned(),
            widened: None,
            stop: false,
        };
        Some(self.answer_knowledge(id, answered).map(|_| ()))
    }

    /// The open knowledge approvals as the approvals list shows them.
    pub(super) fn knowledge_approval_infos(&self) -> Vec<ApprovalInfo> {
        let asks = self.inner.knowledge_asks.lock().unwrap();
        asks.open
            .iter()
            .map(|(id, ask)| ApprovalInfo {
                id: *id,
                from: self.inner.name.clone(),
                title: ask.title(),
                text: ask.text(),
                asked_ms: asks.since.get(id).copied().unwrap_or_default(),
                preview: None,
                plan_signoff: false,
                changes: false,
                delegation_error: None,
                pull_request: None,
                knowledge: Some(ask.clone()),
            })
            .collect()
    }

    /// The knowledge of other people's that tasks from their agents carried, waiting for this
    /// agent's owner to keep it or not.
    pub fn received_knowledge(&self) -> Vec<ReceivedKnowledge> {
        let received = self.inner.received.lock().unwrap();
        received.0.values().map(|r| r.info.clone()).collect()
    }

    /// The owner keeps what `id` carried: each topic `save` names (its name, then the name of
    /// the topic it becomes) saved in `kb` as their own, and with `learn`, the lesson this
    /// agent's memory held back from its task learned. It waits no more. Returns what was kept,
    /// in words.
    pub fn keep_received(
        &self,
        id: u64,
        kb: &KnowledgeBase,
        save: &[(String, String)],
        learn: bool,
    ) -> Result<Vec<String>> {
        let mut received = self.inner.received.lock().unwrap();
        let entry = received
            .0
            .get(&id)
            .ok_or_else(|| anyhow!("there is no received knowledge {id}"))?;
        if save.is_empty() && !learn {
            bail!("say which topics to keep, or to let this agent's memory learn from the task");
        }
        let mut texts = Vec::new();
        for (name, topic) in save {
            let at = entry
                .info
                .parts
                .iter()
                .position(|p| &p.part.name == name && p.part.kind == Kind::Topic)
                .ok_or_else(|| anyhow!("it carried no topic '{name}'"))?;
            let text = entry.texts[at]
                .clone()
                .ok_or_else(|| anyhow!("topic '{name}' wasn't in the task as its hash says"))?;
            crate::profile::validate_name(topic)?;
            texts.push((at, topic.clone(), text));
        }
        if learn && entry.held.is_none() {
            bail!("this agent's memory holds no lesson from that task");
        }
        let memory = if learn {
            Some(
                self.inner
                    .memory
                    .clone()
                    .ok_or_else(|| anyhow!("this agent has no memory to learn with"))?,
            )
        } else {
            None
        };
        let entry = received.0.remove(&id).expect("it waits");
        drop(received);
        let mut kept = Vec::new();
        for (at, topic, text) in texts {
            let part = &entry.info.parts[at].part;
            let source = format!(
                "shared by {} ({}), kept by this agent's owner",
                entry.info.from,
                part.named()
            );
            kb.write(&topic, &text, &source)?;
            kept.push(format!("{} as topic {topic}", part.named()));
        }
        if let (Some(memory), Some(lesson)) = (memory, &entry.held) {
            memory.learn(lesson)?;
            kept.push(format!("the lesson of task #{}", entry.info.task_id));
        }
        Ok(kept)
    }

    /// The owner keeps nothing of what `id` carried: whether it waited.
    pub fn drop_received(&self, id: u64) -> bool {
        self.inner.received.lock().unwrap().0.remove(&id).is_some()
    }

    /// Writes `record`, a share of the owner's knowledge, in `profile`'s audit log, else in
    /// this agent's own (none: nowhere).
    pub(crate) fn record_knowledge_share(
        &self,
        profile: Option<&crate::profile::Profile>,
        record: crate::audit::KnowledgeShareRecord,
    ) {
        match (profile, &self.inner.audit) {
            (Some(profile), _) => {
                crate::audit::AuditLog::new(profile.audit_path()).record_knowledge_share(record)
            }
            (None, Some(audit)) => audit.record_knowledge_share(record),
            (None, None) => {}
        }
    }
}

impl Inner {
    /// Notes the knowledge of another person's that task `task_id` from `id` (`from`)
    /// carries, for this agent's owner to keep or not; nothing for a task that carries none, or
    /// one from the owner's own (see [`crate::trust::TrustStore::owns`]).
    pub(super) fn note_received(&self, id: &EndpointId, from: &str, task_id: u64, task: &LlmTask) {
        if !self.carries_others_knowledge(id, task) {
            return;
        }
        let texts: Vec<Option<String>> = task
            .shared
            .iter()
            .map(|part| part.text_in(&task.prompt))
            .collect();
        let parts = task
            .shared
            .iter()
            .zip(&texts)
            .map(|(part, text)| ReceivedPart {
                part: part.clone(),
                keepable: part.kind == Kind::Topic && text.is_some(),
            })
            .collect();
        let at_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let id_here = self.next_task_id.fetch_add(1, Ordering::Relaxed);
        let mut received = self.received.lock().unwrap();
        // The same task again (its requester asked again after a reconnect) is noted once.
        if received
            .0
            .values()
            .any(|r| r.info.from_id == id.to_string() && r.info.task_id == task_id)
        {
            return;
        }
        received.0.insert(
            id_here,
            Received {
                info: ReceivedKnowledge {
                    id: id_here,
                    from: from.to_owned(),
                    from_id: id.to_string(),
                    task_id,
                    at_ms,
                    parts,
                    lesson: false,
                },
                texts,
                held: None,
            },
        );
        while received.0.len() > MAX_RECEIVED {
            received.0.pop_first();
        }
    }

    /// Learns `lesson`, from task `task_id` of `id`. If the task carried another person's
    /// knowledge (`others`), it is held for this agent's owner instead (#1551); if nothing of
    /// the task waits for its owner any more (they answered while it ran, or newer shares
    /// pushed it out), it is dropped: they never let its memory learn from it.
    pub(super) fn take_lesson(&self, id: &EndpointId, task_id: u64, others: bool, lesson: Lesson) {
        if !others {
            if let Some(memory) = &self.memory
                && let Err(e) = memory.learn(&lesson)
            {
                eprintln!("{}: {e:#}", self.name);
            }
            return;
        }
        let mut received = self.received.lock().unwrap();
        let from = id.to_string();
        if let Some(entry) = received
            .0
            .values_mut()
            .find(|r| r.info.from_id == from && r.info.task_id == task_id)
        {
            entry.held = Some(lesson);
            entry.info.lesson = true;
        }
    }

    /// Keeps `lesson`, from task `task_id` of `from`, until its requester takes the task's
    /// answer (see [`Self::answer_accepted`]). In memory only: a restart drops it.
    pub(super) fn await_acceptance(
        &self,
        from: EndpointId,
        task_id: u64,
        others: bool,
        lesson: Lesson,
    ) {
        let mut waiting = self.unaccepted.lock().unwrap();
        waiting.retain(|one| (one.from, one.task_id) != (from, task_id));
        if waiting.len() >= MAX_UNACCEPTED {
            waiting.remove(0);
        }
        waiting.push(Unaccepted {
            from,
            task_id,
            others,
            lesson,
        });
    }

    /// `from` takes the answer of its task `task_id`: what it teaches is learned now.
    pub(super) fn answer_accepted(&self, from: &EndpointId, task_id: u64) {
        let accepted = {
            let mut waiting = self.unaccepted.lock().unwrap();
            let at = waiting
                .iter()
                .position(|one| (&one.from, one.task_id) == (from, task_id));
            at.map(|at| waiting.remove(at))
        };
        if let Some(Unaccepted { others, lesson, .. }) = accepted {
            self.take_lesson(from, task_id, others, lesson);
        }
    }

    /// Whether `task`, from `id`, carries knowledge of another person's: it names some (see
    /// [`LlmTask::shared`]), and `id` isn't this agent's owner's own.
    pub(super) fn carries_others_knowledge(&self, id: &EndpointId, task: &LlmTask) -> bool {
        !task.shared.is_empty() && !self.sent_by_own(id)
    }

    /// Whether `id` is this agent's owner's own: its owner, or a peer the allowlist and its
    /// owner's own say is.
    fn sent_by_own(&self, id: &EndpointId) -> bool {
        self.owner_id.as_ref() == Some(id) || self.trust.lock().unwrap().owns(&self.owners_own, id)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::agent::{AgentConfig, Network};
    use crate::factory::memory::{Memory, WorkerMemory};
    use crate::knowledge::scope::{Part, Scope};
    use crate::llm::Provider;

    /// The lesson a task that carried another person's knowledge would teach this agent's
    /// memory (#1551) is learned only once its owner lets it: held while the share waits for
    /// them, and never learned once nothing of the share waits any more, because they answered
    /// while the task ran or newer shares pushed it out. A task that carries none, or one from
    /// the owner's own, teaches as before.
    #[tokio::test]
    async fn a_lesson_from_another_persons_knowledge_is_learned_only_once_its_owner_lets_it() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("knowledge"));
        let settings = Memory {
            lessons: Some("lessons".into()),
            ..Memory::default()
        };
        let owner = iroh::SecretKey::generate().public();
        let mut config = AgentConfig::new("theirs", iroh::SecretKey::generate());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config.memory = Some(Arc::new(WorkerMemory::new("theirs", kb.clone(), settings)));
        config.owner_id = Some(owner);
        let (agent, _events) = Agent::bind(config).await.unwrap();
        let inner = &agent.inner;
        let boss = iroh::SecretKey::generate().public();
        let glossary = "SKU: stock keeping unit";
        let wrapped = crate::boundary::wrap("knowledge:glossary", glossary);
        let mut task = LlmTask::new(
            Provider::Copilot,
            format!("\n### Knowledge: glossary\n{wrapped}\n"),
        );
        task.shared = vec![Part::of(Kind::Topic, "glossary", Scope::Own, glossary).sent()];
        let lesson = |n: u64| Lesson {
            title: format!("Task {n}"),
            from: "boss".into(),
            checks: vec!["test".into()],
            output: format!("Lesson {n}."),
            labels: Vec::new(),
        };
        let learned = |n: u64| {
            kb.read("lessons")
                .is_ok_and(|text| text.contains(&format!("Lesson {n}.")))
        };
        let waiting = |task_id: u64| {
            let received = agent.received_knowledge();
            received.into_iter().find(|r| r.task_id == task_id)
        };

        let teach = |id: &EndpointId, task_id: u64, task: &LlmTask| {
            let others = inner.carries_others_knowledge(id, task);
            inner.take_lesson(id, task_id, others, lesson(task_id));
        };

        // Held while the share waits, then learned once its owner lets it.
        inner.note_received(&boss, "boss", 1, &task);
        teach(&boss, 1, &task);
        assert!(!learned(1));
        let share = waiting(1).expect("the share waits");
        assert!(share.lesson && share.parts[0].keepable, "{share:?}");
        agent.keep_received(share.id, &kb, &[], true).unwrap();
        assert!(learned(1));

        // Its owner kept nothing while the task ran: the lesson it teaches later isn't learned.
        inner.note_received(&boss, "boss", 2, &task);
        assert!(agent.drop_received(waiting(2).unwrap().id));
        teach(&boss, 2, &task);
        assert!(!learned(2) && waiting(2).is_none());

        // Newer shares pushed it out: nor is that one.
        for task_id in 3..=3 + MAX_RECEIVED as u64 {
            inner.note_received(&boss, "boss", task_id, &task);
        }
        assert!(waiting(3).is_none());
        teach(&boss, 3, &task);
        assert!(!learned(3));

        // A task that carried none, or one from the owner's own, isn't held.
        let plain = LlmTask::new(Provider::Copilot, "Do it");
        teach(&boss, 90, &plain);
        teach(&owner, 91, &task);
        assert!(learned(90) && learned(91));
        agent.shutdown().await;
    }

    /// A knowledge approval says since when it waits, as the web UI's Needs you strip shows it
    /// (#2619), and its time goes with it once it is answered.
    #[tokio::test]
    async fn a_knowledge_approval_says_since_when_it_waits() {
        let mut config = AgentConfig::new("boss", iroh::SecretKey::generate());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        let (agent, _events) = Agent::bind(config).await.unwrap();
        let ask = KnowledgeAsk {
            run: "r1".into(),
            step: "draft".into(),
            kind: Kind::Topic,
            name: "glossary".into(),
            scope: "own".into(),
            chars: 23,
            sha256: "ab".repeat(32),
            peer: "ada".into(),
            peer_id: "ada-key".into(),
            why: "the step reads it".into(),
        };
        let before = crate::check_history::now_ms();
        assert_eq!(agent.knowledge_approval(&ask), None);
        let after = crate::check_history::now_ms();
        let asked = agent
            .approvals()
            .into_iter()
            .find(|a| a.knowledge.is_some());
        let asked = asked.expect("the approval waits");
        assert!((before..=after).contains(&asked.asked_ms), "{asked:?}");
        let answer = KnowledgeAnswer {
            share: true,
            by: OWNER.into(),
            widened: None,
            stop: false,
        };
        agent.answer_knowledge(asked.id, answer).unwrap();
        assert!(agent.approvals().is_empty());
        assert!(agent.inner.knowledge_asks.lock().unwrap().since.is_empty());
        agent.shutdown().await;
    }
}
