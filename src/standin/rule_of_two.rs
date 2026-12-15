//! The Rule of Two for the stand-in's live replies (#2709; the Inbox's is #2668): an answer may
//! have at most two of these three legs and still be posted on its own:
//!
//! - **untrusted**: the stand-in reads text someone untrusted wrote: every question it gets;
//! - **private**: it reaches private data: the topic the question routes to offers MCP tools
//!   (`topics[].mcp`);
//! - **outside**: it changes things outside Proofkin on its own: it posts the answer, in a live
//!   place (see [`PlaceStatus::Live`]), as every place the owner didn't list is.
//!
//! With all three, the answer is held: the asker gets the take-a-message reply, and the answer
//! waits in the owner's queue as a draft (see [`super::drafts`]), as one scored from draft-at
//! up to post-at does. The log entry and the draft say why (see [`Held`]), and `proofkin
//! standin show` warns about each place and topic where the rule holds answers (see
//! [`warnings`]). Practice, Try it and the evals post nothing, so the rule never holds them.
//! The Teams watcher checks the rule again by the settings as they are when a reply would post
//! (see [`StandIn::held_now`]), so an answer decided while its place practiced isn't posted
//! once the owner sets the place live.

use serde::{Deserialize, Serialize};

use super::drafts::Draft;
use super::listening::{Mode, Place, PlaceStatus, same_topic};
use super::{Decision, Judgment, Owner, StandIn, Topic, TopicMode, going_live};
use crate::inbox::actions::RuleOfTwo;
use crate::inbox::actions::rule_of_two::{OUTSIDE, PRIVATE, UNTRUSTED, listed};

/// What held an answer instead of posting it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeldBy {
    /// The Rule of Two.
    RuleOfTwo,
}

impl HeldBy {
    /// The reason as the log keeps it.
    pub fn name(self) -> &'static str {
        match self {
            Self::RuleOfTwo => "rule_of_two",
        }
    }
}

/// An answer the stand-in held as a draft instead of posting it, and why: the log entry and
/// its draft keep it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Held {
    /// What held it.
    pub reason: HeldBy,
    /// The topic it answers from.
    pub topic: String,
    /// The MCP servers whose tools the topic offers.
    pub tools: Vec<String>,
}

impl Held {
    /// What held it, in words, as `proofkin standin log` shows it.
    pub fn describe(&self) -> String {
        format!(
            "the Rule of Two ({}): the topic {} offers the MCP tools of {}, and the place is \
             live",
            self.reason.name(),
            self.topic,
            listed(&self.tools)
        )
    }
}

/// The legs of the Rule of Two of an answer from `topic` in `place`, with how the owner drops
/// each leg they can: the question is always untrusted, and only a place they listed can be
/// set to Practice.
pub fn legs(topic: &Topic, place: &Place) -> RuleOfTwo {
    let private = !topic.mcp.is_empty();
    let outside = place.status == PlaceStatus::Live;
    let mut drop = Vec::new();
    if private {
        drop.push(format!("remove the topic {}'s MCP tools", topic.name));
    }
    if outside && place.name.is_some() {
        drop.push("set the place to Practice".to_owned());
    }
    RuleOfTwo {
        untrusted: true,
        private,
        outside,
        acts_as_ask: private && outside,
        drop,
    }
}

/// What the rule keeps when it holds the answers from `topic` in `place`: when the topic
/// offers MCP tools and the place is live.
pub fn holds(topic: &Topic, place: &Place) -> Option<Held> {
    legs(topic, place).acts_as_ask.then(|| Held {
        reason: HeldBy::RuleOfTwo,
        topic: topic.name.clone(),
        tools: topic.mcp.keys().cloned().collect(),
    })
}

/// The warnings `proofkin standin show` gives about the rule: one for each live place the
/// owner listed where it listens (its mode isn't off) and each topic in answer mode it answers
/// from there that offers MCP tools, and one for each such topic anywhere they didn't list
/// (1:1 chats, other chats, peers and agents), which is always live.
pub fn warnings(standin: &StandIn) -> Vec<String> {
    let mut lines = Vec::new();
    for (listed, place) in going_live::places(standin) {
        let listens = standin
            .listen_of(&listed)
            .is_ok_and(|(listen, _)| listen.mode != Mode::Off);
        if listens {
            lines.extend(held_in(standin, &place));
        }
    }
    lines.extend(held_in(standin, &Place::default()));
    lines
}

/// A warning for each topic whose answers the rule holds in `place`.
fn held_in(standin: &StandIn, place: &Place) -> Vec<String> {
    let name = place
        .name
        .as_deref()
        .unwrap_or("anywhere you didn't list (1:1 chats, other chats, peers and agents)");
    standin
        .topics_in(place)
        .into_iter()
        .filter(|topic| topic.mode == TopicMode::Answer)
        .filter_map(|topic| holds(topic, place).map(|held| (topic, held)))
        .map(|(topic, held)| {
            format!(
                "warning: the Rule of Two holds the stand-in's answers from the topic {} in \
                 {name} as drafts for you, and the asker gets the take-a-message reply: it \
                 {UNTRUSTED}, the topic offers the MCP tools of {}, and it posts there on its \
                 own; to let it post, drop one: {}",
                topic.name,
                listed(&held.tools),
                legs(topic, place).drop.join("; or ")
            )
        })
        .collect()
}

impl StandIn {
    /// `judged`, decided for `owner` in `place`: an answer the Rule of Two holds (see
    /// [`holds`]) takes a message instead, saying why, its answer, sources and who it names for
    /// the rest waiting as a draft for the owner that says what held it, as an answer scored
    /// from draft-at up to post-at does. Any other judgment stays as it is.
    pub(super) fn held_by_rule_of_two(
        &self,
        owner: &Owner,
        mut judged: Judgment,
        place: &Place,
    ) -> Judgment {
        if judged.decision != Decision::Answer {
            return judged;
        }
        let topic = judged
            .topic
            .as_deref()
            .and_then(|name| self.topics.iter().find(|t| same_topic(&t.name, name)));
        let Some((topic, held)) = topic.and_then(|t| Some((t, holds(t, place)?))) else {
            return judged;
        };
        let Some(answer) = judged.answer.take() else {
            return judged;
        };
        let sources = std::mem::take(&mut judged.sources);
        let rest = judged.ask_for_rest.take();
        let there = match &place.name {
            Some(name) => format!("it would post in {name}, which is live"),
            None => "it would post its answer, anywhere you didn't list".to_owned(),
        };
        let why = format!(
            "the Rule of Two: answering, the stand-in {UNTRUSTED} (the question), {PRIVATE} (the \
             topic {} offers the MCP tools of {}) and {OUTSIDE} ({there}), so the answer waits \
             as a draft for you, and the asker gets the take-a-message reply; to let it post, \
             drop one: {}",
            topic.name,
            listed(&held.tools),
            legs(topic, place).drop.join("; or ")
        );
        let name = topic.name.clone();
        let mut judged = self.taking_message(owner, judged, why);
        judged.draft = Some(Draft::of(&name, answer, sources, rest).with_held_by(held));
        judged
    }

    /// Why the Rule of Two holds `judged`, an answer decided to post in `place`, by the
    /// settings as they are now (see [`holds`]), if it does: the place was set live, or the
    /// answer's topic got MCP tools, while the stand-in decided. Any other judgment: none.
    pub(super) fn held_now(&self, judged: &Judgment, place: &Place) -> Option<String> {
        if judged.decision != Decision::Answer {
            return None;
        }
        let name = judged.topic.as_deref()?;
        let topic = self.topics.iter().find(|t| same_topic(&t.name, name))?;
        let held = holds(topic, place)?;
        Some(format!(
            "the Rule of Two holds the answer: by your settings now, the topic {} offers the \
             MCP tools of {}, and the place is live",
            topic.name,
            listed(&held.tools)
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::standin::listening::{ChatType, ListenedChat};
    use crate::standin::tests::{answering, mcp, profile_with_topics, topic};

    /// `proofkin standin show` warns about each live place and topic where the rule holds the
    /// stand-in's answers, and anywhere the owner didn't list, saying which leg to drop; a place
    /// in practice, a live one where it doesn't listen (its mode is off), and a topic without MCP
    /// tools or that only takes messages, get none.
    #[test]
    fn standin_show_warns_where_the_rule_of_two_holds_answers() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile_with_topics(dir.path());
        let chat = |id: &str, name: &str, status: PlaceStatus| ListenedChat {
            id: id.to_owned(),
            name: name.to_owned(),
            kind: ChatType::Group,
            status: Some(status),
            ..ListenedChat::default()
        };
        let standin = StandIn {
            topics: vec![
                Topic {
                    mcp: mcp(&["tickets=get_ticket"]),
                    ..topic("payments-release")
                },
                topic("onboarding"),
                Topic {
                    mcp: mcp(&["team-wiki=search"]),
                    mode: TopicMode::TakeMessage,
                    ..topic("team-practices")
                },
            ],
            chats: vec![
                chat("19:release@thread.v2", "Release", PlaceStatus::Live),
                chat("19:design@thread.v2", "Design", PlaceStatus::Practice),
                ListenedChat {
                    mode: Mode::Off,
                    ..chat("19:standup@thread.v2", "Standup", PlaceStatus::Live)
                },
            ],
            ..answering()
        };

        let shown = standin.describe(&profile);
        let warned: Vec<&str> = shown
            .lines()
            .filter(|line| line.contains("the Rule of Two"))
            .collect();
        let warning = |place: &str, drop: &str| {
            format!(
                "warning: the Rule of Two holds the stand-in's answers from the topic \
                 payments-release in {place} as drafts for you, and the asker gets the \
                 take-a-message reply: it reads text someone untrusted wrote, the topic offers \
                 the MCP tools of tickets, and it posts there on its own; to let it post, drop \
                 one: remove the topic payments-release's MCP tools{drop}"
            )
        };
        assert_eq!(
            warned,
            [
                warning(
                    "the group chat \"Release\"",
                    "; or set the place to Practice"
                ),
                warning(
                    "anywhere you didn't list (1:1 chats, other chats, peers and agents)",
                    ""
                ),
            ],
            "{shown}"
        );

        let without = StandIn {
            topics: vec![topic("payments-release")],
            ..standin
        };
        let shown = without.describe(&profile);
        assert!(!shown.contains("Rule of Two"), "{shown}");
    }
}
