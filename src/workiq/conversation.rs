//! An owner's private Work IQ conversation, kept only while the agent runs.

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
}
