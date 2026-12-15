//! An owner's private Work IQ conversation. The web UI's are kept in the profile (see
//! [`crate::chats`]) and resumed from their earlier turns for each question (see
//! [`Conversation::resume`]); the terminal agent's is kept only while it runs. Either way the
//! context engine packs the turns that go to Work IQ (see [`crate::chats::context`]).

use anyhow::{Result, bail};

use super::audit::{CallContext, Purpose};
use super::client::ProgressSink;
use super::content::{Section, answer_for_owner};
use super::context::client_for_profile;
use crate::chats::context::{self, Budget, Left, Pack, Recalled, Seen, Turn, Voice};
use crate::profile::{Profile, WorkIqAccount};
use crate::redact::redact;

/// Bound to the sign-in and the particular Microsoft 365 responder, not a Proofkin peer.
pub struct Conversation {
    holder: String,
    account: WorkIqAccount,
    agent: Option<String>,
    /// Its earlier turns, oldest first: each question with the answer the owner was shown.
    turns: Vec<Kept>,
    /// The turns of its kept conversation withheld from Work IQ, with why.
    withheld: Vec<Left>,
    /// What Work IQ may see of its kept conversation's working memory (#2065).
    recalled: Recalled,
    budget: Budget,
}

/// An earlier turn, as a conversation keeps it while it goes on.
#[derive(Debug, Clone)]
struct Kept {
    question: String,
    answer: String,
    ids: [String; 2],
    seq: u64,
    tokens: u64,
}

impl Conversation {
    /// A new conversation, whose context Work IQ gets within the owner's limit (see
    /// [`crate::chats::Settings::context_cap`]): its model window isn't known.
    pub fn new(holder: &Profile, account: WorkIqAccount, agent: Option<&str>) -> Result<Self> {
        let cap = crate::chats::Conversations::of(holder)
            .settings()?
            .context_cap();
        Self::with_budget(holder, account, agent, Budget::of(None, cap))
    }

    fn with_budget(
        holder: &Profile,
        account: WorkIqAccount,
        agent: Option<&str>,
        budget: Budget,
    ) -> Result<Self> {
        if agent.is_some_and(|id| {
            !crate::plan::valid_workiq_agent_id(id) || id.parse::<iroh::EndpointId>().is_ok()
        }) {
            bail!("Choose Microsoft 365 Copilot or a Work IQ agent, not a peer.");
        }
        Ok(Self {
            holder: holder.name.clone(),
            account,
            agent: agent.map(str::to_owned),
            turns: Vec::new(),
            withheld: Vec::new(),
            recalled: Recalled::default(),
            budget,
        })
    }

    /// A conversation going on from what Work IQ may see of its kept one (`seen`, see
    /// [`crate::chats::Conversation::seen_by`]): the latest of those turns within `budget` go
    /// to Work IQ as the next question's context, as when they were asked while the agent
    /// ran, with notes on those withheld or left out.
    pub fn resume(
        holder: &Profile,
        account: WorkIqAccount,
        agent: Option<&str>,
        seen: &Seen<'_>,
        budget: Budget,
    ) -> Result<Self> {
        let mut conversation = Self::with_budget(holder, account, agent, budget)?;
        conversation.turns = seen
            .turns
            .iter()
            .map(|turn| Kept {
                question: turn.question.to_owned(),
                answer: turn.answer.to_owned(),
                ids: turn.ids.map(str::to_owned),
                seq: turn.seq,
                tokens: turn.tokens,
            })
            .collect();
        conversation.withheld = seen.withheld.clone();
        Ok(conversation)
    }

    /// It, with `recalled`, its kept conversation's working memory as Work IQ may see it (see
    /// [`Recalled::of`]): its items go in the context in the summary's place, and the turns
    /// after those it covers whole.
    pub fn recalling(mut self, recalled: Recalled) -> Self {
        self.recalled = recalled;
        self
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
        self.ask_counted(holder, question, progress, None).await
    }

    /// [`Conversation::ask_with_progress`], counting its tool calls in `tools` (#2757).
    pub async fn ask_counted(
        &mut self,
        holder: &Profile,
        question: &str,
        progress: Option<ProgressSink>,
        tools: Option<&crate::tool_progress::ToolTally>,
    ) -> Result<Section> {
        let mut client = client_for_profile(holder)?;
        if let Some(sink) = progress {
            client = client.with_progress(sink);
        }
        if let Some(tools) = tools {
            client = client.counting_in(tools);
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

    /// What Work IQ gets of its earlier turns beside the next question (see
    /// [`context::pack`]), and what it used and withheld.
    pub fn pack(&self) -> Pack {
        let seen = Seen {
            turns: self
                .turns
                .iter()
                .map(|kept| Turn {
                    question: &kept.question,
                    answer: &kept.answer,
                    by: "",
                    ids: [&kept.ids[0], &kept.ids[1]],
                    seq: kept.seq,
                    tokens: kept.tokens,
                })
                .collect(),
            withheld: self.withheld.clone(),
        };
        context::pack(
            &seen,
            Voice::WorkIq,
            None,
            self.budget,
            &self.recalled.extras(),
        )
    }

    fn context(&self) -> Option<String> {
        Some(self.pack().prompt).filter(|context| !context.is_empty())
    }

    /// Only the policy-filtered answer goes into a follow-up, not its raw reply.
    fn remember(&mut self, question: &str, answer: &str) {
        let question = redact(question).0;
        let seq = self.turns.last().map_or(0, |kept| kept.seq + 1);
        let tokens = Turn::new(&question, answer, "", seq).tokens;
        self.turns.push(Kept {
            question,
            answer: answer.to_owned(),
            ids: Default::default(),
            seq,
            tokens,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chats::context::{Rung, Why};
    use crate::profile::WorkIqConnection;

    fn account() -> WorkIqAccount {
        WorkIqAccount {
            connection: WorkIqConnection::Cli {
                account: None,
                program: None,
            },
            upn: "owner@example.test".into(),
            display_name: "Owner".into(),
            tenant_id: "test".into(),
            added: 0,
        }
    }

    /// #2064: Work IQ's window isn't known, so its context takes the fallback budget: the
    /// latest turns that fit in it, however many, the oldest left out for room with a note
    /// saying so.
    #[test]
    fn ask_context_keeps_the_latest_turns_within_its_token_budget() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "owner").unwrap();
        let mut thread = Conversation::new(&profile, account(), None).unwrap();
        assert_eq!(thread.budget, Budget::of(None, context::DEFAULT_CAP));
        assert!(thread.context().is_none());
        for n in 0..8 {
            thread.remember(&format!("turn-{n}"), "Earlier answer.");
        }
        let context = thread.context().unwrap();
        assert!(context.find("turn-0").unwrap() < context.find("turn-7").unwrap());
        assert_eq!(thread.pack().rung, Rung::Whole);

        let long = "a".repeat(12_000);
        for question in ["First large turn", "Second large turn", "Third large turn"] {
            thread.remember(question, &long);
        }
        let pack = thread.pack();
        let context = pack.prompt.clone();
        assert!(pack.tokens <= context::FALLBACK, "{}", pack.tokens);
        assert!(!context.contains("First large turn") && !context.contains("turn-7"));
        assert!(context.contains("Second large turn") && context.contains("Third large turn"));
        assert!(
            context.contains(
                "Turns 1 to 9 were left out for room: only the latest 2 are given whole."
            ),
            "{context}"
        );
        assert_eq!(pack.rung, Rung::LeftOut);
        assert_eq!(pack.withheld.len(), 9);
        assert!(pack.withheld.iter().all(|left| left.why == Why::Room));
    }

    /// A conversation resumed from what Work IQ may see of its kept one, after a restart,
    /// gives Work IQ the same context as one that went on while the agent ran: its latest
    /// turns within the budget.
    #[test]
    fn a_resumed_conversation_gives_work_iq_its_latest_turns_within_the_limits() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "owner").unwrap();
        let budget = Budget::of(None, 1_000);
        let questions: Vec<String> = (0..8).map(|n| format!("turn-{n}")).collect();
        let answer = "b".repeat(400);
        let seen = Seen {
            turns: (0..)
                .zip(&questions)
                .map(|(seq, q)| Turn::new(q, &answer, "workiq", seq))
                .collect(),
            withheld: Vec::new(),
        };
        let resumed = Conversation::resume(&profile, account(), None, &seen, budget).unwrap();
        let mut ran = Conversation::with_budget(&profile, account(), None, budget).unwrap();
        for question in &questions {
            ran.remember(question, &answer);
        }
        let context = resumed.context().unwrap();
        assert_eq!(Some(&context), ran.context().as_ref());
        assert!(
            !context.contains("turn-0") && context.contains("turn-7"),
            "{context}"
        );
        assert!(context.contains("left out for room"), "{context}");
        let peer = iroh::SecretKey::generate().public().to_string();
        let refused = Conversation::resume(&profile, account(), Some(&peer), &seen, budget);
        assert!(refused.is_err(), "a peer isn't a Microsoft 365 responder");
    }

    /// #2065 Done when 5 and 2, on the path a question to Microsoft 365 takes: resumed from a
    /// kept conversation with its working memory, Work IQ gets the memory's items drawn from
    /// its own turns, never one drawn from a peer's Microsoft 365 turn, then its turns after
    /// those the memory covers, word for word, within its budget.
    #[test]
    fn work_iq_resumed_with_a_memory_gets_only_its_own_items_then_its_newer_turns_verbatim() {
        use crate::chats::context::{Part, Recalled, Responder};
        use crate::chats::memory::{Covers, Item, Kind, Memory, Status};
        use crate::chats::{Conversations, Message, With};

        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "owner").unwrap();
        let store = Conversations::in_dir(home.path().join("chats"), home.path().join("a.jsonl"));
        let asked = |target: &str| With::Ask {
            target: target.to_owned(),
            name: "a responder".to_owned(),
        };
        let peer = "1".repeat(64);
        let (mut c, _) = store.start(asked("workiq"), 1, |_| false).unwrap();
        let id = c.id.clone();
        let latest = "The launch team, on *Friday*:\n  `see the plan`.";
        let turns = [
            ("workiq", "What moved?", "The launch moved to May."),
            (
                peer.as_str(),
                "Any budget news?",
                "The board's budget mail.",
            ),
            ("workiq", "Who moved it?", latest),
        ];
        for (task, (by, question, answer)) in (1..).zip(turns) {
            let question = Message::question(question, task, task * 10);
            store.ask(&id, asked(by), question, &[]).unwrap().unwrap();
            let answer = Message::answer(by, answer, task, task * 10 + 1);
            let answer = if by == "workiq" {
                answer.for_account("acct".to_owned())
            } else {
                answer.holding_m365(true)
            };
            c = store.answered(&id, answer).unwrap().unwrap().0;
        }
        // The memory covers turns 1 and 2 (messages 0 to 3), one item drawn from each.
        let item = |n: u64, text: &str, cited: [usize; 2]| Item {
            id: format!("i{n}"),
            kind: Kind::Fact,
            text: text.to_owned(),
            sources: cited.iter().map(|&at| c.messages[at].id.clone()).collect(),
            revision: 1,
            status: Status::Active,
            pinned: false,
            confidence: 0.9,
            by_owner: Default::default(),
        };
        let memory = Memory {
            revision: 1,
            covers: Some(Covers {
                id: c.messages[3].id.clone(),
                seq: c.messages[3].seq,
            }),
            added: 2,
            items: vec![
                item(1, "The launch is on May 4.", [0, 1]),
                item(2, "The board budget is two million.", [2, 3]),
            ],
            ..Memory::default()
        };

        let responder = Responder::WorkIq {
            target: "workiq",
            account: "acct",
        };
        let seen = c.seen_by(&responder);
        let budget = Budget::of(None, context::DEFAULT_CAP);
        let thread = Conversation::resume(&profile, account(), None, &seen, budget)
            .unwrap()
            .recalling(Recalled::of(&memory, &seen));
        let pack = thread.pack();
        let context = &pack.prompt;
        assert!(
            context.contains("- Fact: The launch is on May 4."),
            "{context}"
        );
        for hidden in ["board budget", "budget mail", "Any budget news?"] {
            assert!(!context.contains(hidden), "{hidden:?} went: {context}");
        }
        assert!(!context.contains("What moved?"), "summarized: {context}");
        let whole = format!(
            "Turn 2. Question: Who moved it?\nAnswer: {}",
            crate::boundary::wrap("workiq:ask", latest)
        );
        assert!(context.contains(&whole), "{whole:?}: {context}");
        let parts: Vec<_> = pack.used.iter().map(|used| used.part).collect();
        assert_eq!(parts, [Part::Summary, Part::Turn]);
        assert_eq!(pack.used[0].ids, ["i1"]);
        assert_eq!(pack.rung, Rung::Summarized);
        assert!(pack.tokens <= budget.tokens, "{}", pack.tokens);
    }
}
