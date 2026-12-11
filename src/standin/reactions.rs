//! Reactions to a question that mentions the owner (see docs/stand-in.md, "Reactions"): the
//! stand-in picks a fitting one from a small professional set, [`Emoji`], and never a
//! negative one. Each place the owner listed says what it does with it ([`Reactions`]): off,
//! the default; suggest it to the owner, in Waiting for you and the log; or react
//! automatically, with Graph's `setReaction` on the message through Work IQ's `do_action`, as
//! its replies go (see [`super::chats`]). Anywhere the owner didn't list, and for a question
//! that doesn't mention them, it never reacts. A reaction goes with a reply: a question it
//! skips gets none, and an automatic one is added only once its reply was posted, never in a
//! dry run. When Work IQ refuses a reaction (HTTP 403), the stand-in says so once, notes
//! when in `standin.json` ([`StandIn::reactions_refused`]), and only suggests from then on,
//! until the owner sets a place to react again. The log and the digest say which reaction
//! was suggested or added, and why.

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::channels::Thread;
use super::{Decision, StandIn, mentions};
use crate::workiq::changes::{self, Change};

/// What the stand-in does in a place with the reaction it picks for a question that mentions
/// the owner.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Reactions {
    /// It reacts to nothing there.
    #[default]
    Off,
    /// It suggests the reaction to the owner, in Waiting for you and the log.
    Suggest,
    /// It adds the reaction to the message, through Work IQ.
    React,
}

impl Reactions {
    /// The setting in words.
    pub fn describe(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Suggest => "suggest one to you",
            Self::React => "react automatically",
        }
    }
}

/// A reaction the stand-in may pick: a small professional set, with no negative one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Emoji {
    /// 👀 Seen and looking.
    Eyes,
    /// 👍 Acknowledged.
    ThumbsUp,
    /// ✅ Answered or done.
    CheckMark,
    /// 🙏 Thanks.
    FoldedHands,
    /// 🎉 Congratulations.
    PartyPopper,
}

impl Emoji {
    /// Every reaction the stand-in may pick.
    pub const ALL: [Self; 5] = [
        Self::Eyes,
        Self::ThumbsUp,
        Self::CheckMark,
        Self::FoldedHands,
        Self::PartyPopper,
    ];

    /// The emoji itself, as Teams gets it.
    pub fn character(self) -> &'static str {
        match self {
            Self::Eyes => "👀",
            Self::ThumbsUp => "👍",
            Self::CheckMark => "✅",
            Self::FoldedHands => "🙏",
            Self::PartyPopper => "🎉",
        }
    }

    /// What it means.
    pub fn means(self) -> &'static str {
        match self {
            Self::Eyes => "seen and looking",
            Self::ThumbsUp => "acknowledged",
            Self::CheckMark => "answered or done",
            Self::FoldedHands => "thanks",
            Self::PartyPopper => "congratulations",
        }
    }

    /// The emoji and what it means: "👀 (seen and looking)".
    pub fn describe(self) -> String {
        format!("{} ({})", self.character(), self.means())
    }
}

/// What became of a reaction the stand-in picked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum Reacted {
    /// Suggested to the owner, as the place says.
    Suggested,
    /// Added to the message through Work IQ, when.
    Added { at: u64 },
    /// Meant to be added, but only suggested: why it wasn't added.
    NotAdded { why: String },
}

/// The reaction the stand-in picked for a question that mentions the owner, why it fits, what
/// became of it, and when the owner dismissed it, once it was a suggestion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reaction {
    pub emoji: Emoji,
    /// Why it fits, in words.
    pub why: String,
    pub reacted: Reacted,
    /// When the owner dismissed the suggestion, in seconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dismissed: Option<u64>,
}

impl Reaction {
    /// Whether it waits for the owner as a suggestion: it wasn't added, and they haven't
    /// dismissed it.
    pub fn waits(&self) -> bool {
        !matches!(self.reacted, Reacted::Added { .. }) && self.dismissed.is_none()
    }

    /// The reaction in words, as the log and the digest say it: "👀 (seen and looking),
    /// suggested to you: the stand-in saved the question for you to look at".
    pub fn describe(&self) -> String {
        let what = match &self.reacted {
            Reacted::Suggested => "suggested to you".to_owned(),
            Reacted::Added { at } => format!("added {}", super::log::time(*at)),
            Reacted::NotAdded { why } => format!("suggested to you, not added: {why}"),
        };
        let mut text = format!("{}, {what}; it fits as {}", self.emoji.describe(), self.why);
        if let Some(at) = self.dismissed {
            text.push_str(&format!("; you dismissed it {}", super::log::time(at)));
        }
        text
    }
}

/// The words that congratulate, as whole words in any case.
const CONGRATULATING: [&str; 9] = [
    "congrats",
    "congratulations",
    "congratulation",
    "kudos",
    "bravo",
    "well done",
    "great job",
    "good job",
    "great work",
];

/// The words that thank, as whole words in any case.
const THANKING: [&str; 7] = [
    "thanks",
    "thank you",
    "thx",
    "many thanks",
    "much appreciated",
    "appreciate it",
    "grateful",
];

/// The reaction that fits a question of text `text` that the stand-in decided `decision`, and
/// why, or none for a question it skipped. In order: 🎉 for a message that congratulates;
/// 🙏 for one that thanks and asks nothing; ✅ for one it answered; 👀 for one it asked a
/// clarifying question about, or saved for the owner; 👍 for one it saved that asks nothing,
/// as acknowledged.
pub fn pick(text: &str, decision: Decision) -> Option<(Emoji, String)> {
    if !matches!(
        decision,
        Decision::Answer | Decision::Clarify | Decision::TakeMessage
    ) {
        return None;
    }
    let says = |words: &[&str]| words.iter().any(|word| mentions(text, word));
    let asks = super::chats::is_question(text);
    if says(&CONGRATULATING) || text.contains('🎉') {
        let why = "the message congratulates you or shares good news";
        return Some((Emoji::PartyPopper, why.to_owned()));
    }
    if says(&THANKING) && !asks {
        return Some((Emoji::FoldedHands, "the message thanks you".to_owned()));
    }
    let (emoji, why) = match decision {
        Decision::Answer => (Emoji::CheckMark, "the stand-in answered it"),
        Decision::Clarify => (
            Emoji::Eyes,
            "the stand-in asked what it means, and looks into it",
        ),
        _ if !asks => (
            Emoji::ThumbsUp,
            "it asks nothing, and the stand-in saved it for you: acknowledged",
        ),
        _ => (
            Emoji::Eyes,
            "the stand-in saved the question for you to look at",
        ),
    };
    Some((emoji, why.to_owned()))
}

/// The most characters of a message's ID that a reaction's path takes.
const MAX_ID_CHARS: usize = 200;

/// Whether `id` can be a Teams message's ID: letters, digits, dashes and underscores.
fn message_id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_CHARS
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The `do_action` call that adds `emoji` to the message `message`, with Graph's
/// `setReaction`: in the chat `chat`, or, with `thread`, in that thread of the channel `chat`,
/// the thread's first message or a reply in it. None when an ID isn't one Teams gives.
pub(super) fn set_reaction(
    chat: &str,
    thread: Option<&Thread>,
    message: &str,
    emoji: Emoji,
) -> Option<Change> {
    if !message_id_ok(message) {
        return None;
    }
    let path = match thread {
        None => {
            crate::workiq::notice::check_chat_id(chat).ok()?;
            format!("/chats/{chat}/messages/{message}/setReaction")
        }
        Some(thread) => {
            if !super::channels::thread_ok(chat, thread) {
                return None;
            }
            let root = format!(
                "/teams/{}/channels/{chat}/messages/{}",
                thread.team, thread.root
            );
            if thread.root == message {
                format!("{root}/setReaction")
            } else {
                format!("{root}/replies/{message}/setReaction")
            }
        }
    };
    let change = Change {
        tool: changes::ACTION_TOOL.to_owned(),
        path,
        body: Some(json!({ "reactionType": emoji.character() })),
        if_match: None,
    };
    changes::check(&change).is_ok().then_some(change)
}

impl StandIn {
    /// What the stand-in does where its place sets `reactions`: react automatically turns into
    /// suggest while Work IQ's refusal of a reaction holds (see
    /// [`StandIn::reactions_refused`]).
    pub fn reactions_now(&self, reactions: Reactions) -> Reactions {
        match reactions {
            Reactions::React if self.reactions_refused.is_some() => Reactions::Suggest,
            reactions => reactions,
        }
    }

    /// What `proofkin standin show` says of reactions: where they go, and when Work IQ refused
    /// one, what that changed and how to try again.
    pub fn describe_reactions(&self, profile: &str) -> String {
        let text = "to questions that mention you, where a place you listed sets them: suggested \
                    to you in Waiting for you and the log, or added automatically; only 👀 👍 ✅ \
                    🙏 🎉, never a negative one";
        match self.reactions_refused {
            Some(at) => format!(
                "{text}; Work IQ refused a reaction {}, so where a place reacts automatically \
                 the stand-in only suggests them; once your admin allows Work IQ's do_action \
                 for setReaction, set a place to react again: proofkin standin place set \
                 <place> --reactions react --profile {profile}",
                super::log::time(u64::try_from(at).unwrap_or_default())
            ),
            None => text.to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The reaction picked for each kind of message and decision is one of the professional
    /// set: congratulations first, thanks for a message that asks nothing, then what the
    /// stand-in did; a skip gets none.
    #[test]
    fn the_reaction_fits_the_message_and_what_the_stand_in_did() {
        let picked = |text: &str, decision: Decision| pick(text, decision).map(|(emoji, _)| emoji);
        let question = "When does the payments release ship?";
        assert_eq!(picked(question, Decision::Answer), Some(Emoji::CheckMark));
        assert_eq!(picked(question, Decision::TakeMessage), Some(Emoji::Eyes));
        assert_eq!(picked("Is it fixed?", Decision::Clarify), Some(Emoji::Eyes));
        assert_eq!(
            picked("FYI the build is green again", Decision::TakeMessage),
            Some(Emoji::ThumbsUp)
        );
        assert_eq!(
            picked(
                "Thanks for the review, much appreciated",
                Decision::TakeMessage
            ),
            Some(Emoji::FoldedHands)
        );
        assert_eq!(
            picked("Thanks! When does it ship?", Decision::Answer),
            Some(Emoji::CheckMark),
            "a question that thanks is answered first"
        );
        assert_eq!(
            picked("Congrats on the launch, well done!", Decision::TakeMessage),
            Some(Emoji::PartyPopper)
        );
        assert_eq!(picked(question, Decision::Skip), None);
        assert_eq!(picked(question, Decision::AnswerCandidate), None);
        let (_, why) = pick(question, Decision::Answer).unwrap();
        assert_eq!(why, "the stand-in answered it");
    }

    /// The set is five reactions, none negative, each with what it means, and only they can be
    /// named: an angry or a sad face isn't one of them.
    #[test]
    fn the_set_is_professional_and_has_no_negative_reaction() {
        let shown: Vec<String> = Emoji::ALL.iter().map(|emoji| emoji.describe()).collect();
        assert_eq!(
            shown,
            [
                "👀 (seen and looking)",
                "👍 (acknowledged)",
                "✅ (answered or done)",
                "🙏 (thanks)",
                "🎉 (congratulations)",
            ]
        );
        for negative in ["angry", "sad", "thumbs-down", "😠", "👎"] {
            assert!(serde_json::from_value::<Emoji>(json!(negative)).is_err());
        }
        assert_eq!(serde_json::to_value(Emoji::ThumbsUp).unwrap(), "thumbs-up");
    }

    /// The reaction goes to the message itself: in a chat, by its ID; in a channel, to the
    /// thread's first message or a reply in it; never with an ID Teams wouldn't give.
    #[test]
    fn set_reaction_names_the_message_in_its_chat_or_thread() {
        let chat = "19:design@thread.v2";
        let change = set_reaction(chat, None, "1700000000001", Emoji::Eyes).unwrap();
        assert_eq!(change.tool, "do_action");
        assert_eq!(
            change.path,
            "/chats/19:design@thread.v2/messages/1700000000001/setReaction"
        );
        assert_eq!(change.body, Some(json!({ "reactionType": "👀" })));
        let channel = "19:releases0a1b2c@thread.tacv2";
        let thread = Thread {
            team: "8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f".to_owned(),
            root: "1001".to_owned(),
        };
        let root = set_reaction(channel, Some(&thread), "1001", Emoji::CheckMark).unwrap();
        assert_eq!(
            root.path,
            "/teams/8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f/channels/19:releases0a1b2c@thread.tacv2\
             /messages/1001/setReaction"
        );
        let reply = set_reaction(channel, Some(&thread), "1002", Emoji::CheckMark).unwrap();
        assert!(
            reply
                .path
                .ends_with("/messages/1001/replies/1002/setReaction"),
            "{}",
            reply.path
        );
        assert_eq!(set_reaction(chat, None, "../../me", Emoji::Eyes), None);
        assert_eq!(set_reaction("../me", None, "1", Emoji::Eyes), None);
    }
}
