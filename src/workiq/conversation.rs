//! An owner's private Work IQ conversation. The web UI's are kept in the profile (see
//! [`crate::chats`]) and resumed from their earlier turns for each question (see
//! [`Conversation::resume`]); the terminal agent's is kept only while it runs.

use std::collections::VecDeque;

use anyhow::{Result, bail};

use super::audit::{CallContext, Purpose};
use super::client::ProgressSink;
use super::content::{Section, answer_for_owner};
use super::context::client_for_profile;
use crate::boundary;
use crate::profile::{Profile, WorkIqAccount};
use crate::redact::redact;

const MAX_TURNS: usize = 6;
const MAX_CONTEXT_CHARS: usize = 16_000;

/// Bound to the sign-in and the particular Microsoft 365 responder, not a Proofkin peer.
pub struct Conversation {
    holder: String,
    account: WorkIqAccount,
    agent: Option<String>,
    turns: VecDeque<String>,
}

impl Conversation {
    pub fn new(holder: &Profile, account: WorkIqAccount, agent: Option<&str>) -> Result<Self> {
        if agent.is_some_and(|id| {
            !crate::plan::valid_workiq_agent_id(id) || id.parse::<iroh::EndpointId>().is_ok()
        }) {
            bail!("Choose Microsoft 365 Copilot or a Work IQ agent, not a peer.");
        }
        Ok(Self {
            holder: holder.name.clone(),
            account,
            agent: agent.map(str::to_owned),
            turns: VecDeque::new(),
        })
    }

    /// [`Conversation::new`], going on from its earlier `turns` (each question with the
    /// answer the owner was shown, oldest first): the latest [`MAX_TURNS`] of them within
    /// [`MAX_CONTEXT_CHARS`] go to Work IQ as the next question's context, as when they were
    /// asked while the agent ran.
    pub fn resume<'a>(
        holder: &Profile,
        account: WorkIqAccount,
        agent: Option<&str>,
        turns: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Result<Self> {
        let mut conversation = Self::new(holder, account, agent)?;
        for (question, answer) in turns {
            conversation.remember(question, answer);
        }
        Ok(conversation)
    }

    pub fn agent_id(&self) -> Option<&str> {
        self.agent.as_deref()
    }

    pub fn matches(&self, holder: &Profile, account: &WorkIqAccount, agent: Option<&str>) -> bool {
        self.holder == holder.name && &self.account == account && self.agent.as_deref() == agent
    }

    pub async fn ask(&mut self, holder: &Profile, question: &str) -> Result<Section> {
        self.ask_with_progress(holder, question, None).await
    }

    /// [`Conversation::ask`], passing what Work IQ reports while it answers to `progress`.
    /// The turn is remembered only once the answer is in.
    pub async fn ask_with_progress(
        &mut self,
        holder: &Profile,
        question: &str,
        progress: Option<ProgressSink>,
    ) -> Result<Section> {
        let mut client = client_for_profile(holder)?;
        if let Some(sink) = progress {
            client = client.with_progress(sink);
        }
        let call = CallContext::local(Purpose::ChatAsk);
        let id = self.agent.as_deref();
        let result = if let Some(context) = self.context() {
            client
                .ask_with_context(&call, question, id, &context)
                .await?
        } else {
            client.ask_in(&call, question, id, None).await?
        };
        let section = answer_for_owner(&result)?;
        self.remember(question, &section.text);
        Ok(section)
    }

    fn context(&self) -> Option<String> {
        (!self.turns.is_empty()).then(|| {
            let turns = self
                .turns
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join("\n\n");
            boundary::guard(&turns)
        })
    }

    /// Only the policy-filtered answer goes into a follow-up, not its raw reply.
    fn remember(&mut self, question: &str, answer: &str) {
        let question: String = redact(question).0.chars().take(2_000).collect();
        let answer: String = answer.chars().take(6_000).collect();
        let turn = format!(
            "Question: {question}\nAnswer: {}",
            boundary::wrap("workiq:ask", &answer)
        );
        self.turns.push_back(turn);
        while self.turns.len() > MAX_TURNS || self.context_chars() > MAX_CONTEXT_CHARS {
            self.turns.pop_front();
        }
    }

    fn context_chars(&self) -> usize {
        boundary::DIRECTIVE.chars().count()
            + self
                .turns
                .iter()
                .map(|turn| turn.chars().count() + 2)
                .sum::<usize>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::WorkIqConnection;

    #[test]
    fn ask_context_keeps_only_recent_turns_within_the_count_and_size_limits() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "owner").unwrap();
        let account = WorkIqAccount {
            connection: WorkIqConnection::Cli {
                account: None,
                program: None,
            },
            upn: "owner@example.test".into(),
            display_name: "Owner".into(),
            tenant_id: "test".into(),
            added: 0,
        };
        let mut thread = Conversation::new(&profile, account, None).unwrap();
        assert!(thread.context().is_none());
        for n in 0..8 {
            thread.remember(&format!("turn-{n}"), "Earlier answer.");
        }
        assert_eq!(thread.turns.len(), 6);
        let context = thread.context().unwrap();
        assert!(!context.contains("turn-0") && !context.contains("turn-1"));
        assert!(context.find("turn-2").unwrap() < context.find("turn-7").unwrap());

        let long = "a".repeat(7_500);
        for question in ["First large turn", "Second large turn", "Third large turn"] {
            thread.remember(question, &long);
        }
        let context = thread.context().unwrap();
        assert!(context.chars().count() <= MAX_CONTEXT_CHARS);
        assert!(!context.contains("First large turn"));
        assert!(context.contains("Second large turn") && context.contains("Third large turn"));
    }

    /// A conversation resumed from its kept turns, after a restart, gives Work IQ the same
    /// context as one that went on while the agent ran: its latest turns within the count and
    /// size limits.
    #[test]
    fn a_resumed_conversation_gives_work_iq_its_latest_turns_within_the_limits() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "owner").unwrap();
        let account = WorkIqAccount {
            connection: WorkIqConnection::Cli {
                account: None,
                program: None,
            },
            upn: "owner@example.test".into(),
            display_name: "Owner".into(),
            tenant_id: "test".into(),
            added: 0,
        };
        let questions: Vec<String> = (0..8).map(|n| format!("turn-{n}")).collect();
        let kept = questions.iter().map(|q| (q.as_str(), "Earlier answer."));
        let resumed = Conversation::resume(&profile, account.clone(), None, kept).unwrap();
        let mut ran = Conversation::new(&profile, account, None).unwrap();
        for question in &questions {
            ran.remember(question, "Earlier answer.");
        }
        let context = resumed.context().unwrap();
        assert_eq!(Some(&context), ran.context().as_ref());
        assert!(!context.contains("turn-0") && !context.contains("turn-1"));
        assert!(context.find("turn-2").unwrap() < context.find("turn-7").unwrap());
        let peer = iroh::SecretKey::generate().public().to_string();
        let refused = Conversation::resume(&profile, ran.account.clone(), Some(&peer), []);
        assert!(refused.is_err(), "a peer isn't a Microsoft 365 responder");
    }
}
