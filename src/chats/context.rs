//! The context engine (#2064, part 2; #2062 sections 4 and 7): what of a conversation goes
//! with a question to the responder asked, within a token budget, and what stays out.
//!
//! - **Who sees what** is decided per message ([`Conversation::seen_by`]). Work IQ gets the
//!   turns it answered there for the same account; a peer's agent the turns it answered
//!   (#2061), its own Microsoft 365 answers among them, never another responder's; this
//!   agent's model every turn whose sensitivity labels its label policy allows. Whether the
//!   conversation as a whole holds Microsoft 365 content ([`Conversation::m365`]) decides
//!   nothing.
//! - **The budget** ([`Budget::of`]) is the responder's model window ([`window`]) less the room
//!   for its answer and its instructions, [`FALLBACK`] tokens when the window isn't known, and
//!   never more than the owner's limit ([`super::Settings::context_tokens`], [`DEFAULT_CAP`]
//!   unless set), less what the question's attachments take beside it ([`Budget::beside`]).
//! - **The pack** ([`pack`]) goes in stable-prefix order: the rule for external content,
//!   pinned items, the summary of earlier turns, excerpts, the latest turns, then the
//!   question. Each turn counts as its messages' stored tokens ([`super::Message::tokens`]).
//! - **The working memory** ([`Conversation::pack_remembering`], #2065) gives the pinned items
//!   and the summary: only its items each of whose cited messages the responder may see
//!   ([`Recalled`]), as last saved; the turns after those it covers go whole.
//! - **Recall** ([`Conversation::pack_recalling`], #2066, see [`super::recall`]) gives the
//!   excerpts: passages of earlier turns the responder may see, found in the chats' search
//!   index, each with its turn's number, never of a turn the pack gives whole, within a share
//!   of the budget, each as external content.
//! - **When the context is full** it goes down a ladder ([`Rung`]): older turns a summary
//!   covers go as the summary; older turns still go out for room; when not even the latest
//!   turn fits whole, its answer is cut; when nothing fits, the question goes alone. Notes in
//!   the context say which turns were summarized, left out, cut or withheld, and how to ask
//!   for them.
//! - Each pack says what it used and what it withheld, and why ([`Pack::used`],
//!   [`Pack::withheld`]), by the messages' ids and never their text. Each ask keeps that as
//!   its answer's receipt (see [`super::receipts`]).

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use super::memory::Memory;
use super::turn_log::estimate_tokens;
use super::{Conversation, Message, Role, Withheld};
use crate::boundary;
use crate::llm::Provider;
use crate::models::{Models, Offers};
use crate::workiq::content::{Audience, UNKNOWN};

/// The most tokens a question's context takes unless the owner sets another limit.
pub const DEFAULT_CAP: u32 = 32_000;
/// The least limit the owner may set, in tokens.
pub const MIN_CAP: u32 = 1_000;
/// The greatest limit the owner may set, in tokens.
pub const MAX_CAP: u32 = 1_000_000;
/// The room a model window keeps for the answer, in tokens.
pub const OUTPUT_ROOM: u64 = 8_000;
/// The room a model window keeps for the runner's own instructions, in tokens.
pub const INSTRUCTIONS_ROOM: u64 = 4_000;
/// The budget when the responder's model window isn't known, in tokens: what a small model's
/// window leaves.
pub const FALLBACK: u64 = 8_000;
/// What a turn's number, labels and envelope take beside its text, in tokens.
const TURN_COST: u64 = 48;
/// The room kept for the notes, in tokens.
const NOTES_ROOM: u64 = 300;
/// The fewest tokens of an answer worth giving cut.
const MIN_CUT: u64 = 200;
const EARLIER: &str = "## Earlier turns of this conversation";
const QUESTION: &str = "## The new question";
const ASK: &str = "If the new question needs them, ask for what you need.";
/// What the summary says before the working memory's items.
const RECALLED: &str = "Noted from the earlier turns of this conversation:";
/// What the excerpts say before the passages.
const EXCERPTS: &str = "Passages of earlier turns that may bear on the new question, each with \
                        its turn's number. Ask for a whole turn by its number if you need it.";
/// Excerpts take at most this part of the room the pinned items and the summary leave: one in
/// this many tokens.
const EXCERPT_SHARE: u64 = 4;

/// How many tokens the context of a question may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Budget {
    /// The most tokens the context and the question take together.
    pub tokens: u64,
    /// The responder's model window, when it is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<u64>,
    /// What set it.
    pub from: BudgetFrom,
}

/// What set a [`Budget`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetFrom {
    /// The model window, less [`OUTPUT_ROOM`] and [`INSTRUCTIONS_ROOM`].
    Window,
    /// The window isn't known: [`FALLBACK`].
    Fallback,
    /// The owner's limit, less than either.
    Cap,
}

impl Budget {
    /// The budget of a responder whose model window is `window` (none, or 0: not known),
    /// never more than `cap` tokens.
    pub fn of(window: Option<u64>, cap: u32) -> Self {
        let window = window.filter(|tokens| *tokens > 0);
        let (tokens, from) = match window {
            Some(window) => (
                window.saturating_sub(OUTPUT_ROOM + INSTRUCTIONS_ROOM),
                BudgetFrom::Window,
            ),
            None => (FALLBACK, BudgetFrom::Fallback),
        };
        let cap = u64::from(cap);
        if tokens > cap {
            Self {
                tokens: cap,
                window,
                from: BudgetFrom::Cap,
            }
        } else {
            Self {
                tokens,
                window,
                from,
            }
        }
    }

    /// This budget less what `carried` takes: text the question carries in the same prompt
    /// beside its context, such as its attachments, which keep their room.
    pub fn beside(self, carried: &str) -> Self {
        Self {
            tokens: self.tokens.saturating_sub(estimate_tokens(carried)),
            ..self
        }
    }
}

/// The model window, in tokens, of the model a question to `provider` asking for `model`
/// (none: the default `models` set) runs on, as `offers` lists it: its smallest window, its
/// normal one. None when the list doesn't say.
pub fn window(
    models: &Models,
    offers: &Offers,
    provider: Provider,
    model: Option<&str>,
) -> Option<u64> {
    let model = crate::models::choice(models, provider)
        .pick(model)
        .ok()
        .flatten()?;
    offers
        .get(&provider)?
        .iter()
        .find(|offered| offered.id.eq_ignore_ascii_case(&model))?
        .windows
        .iter()
        .filter_map(|w| w.tokens)
        .min()
}

/// Who a question goes to, as the engine decides what it sees.
#[derive(Debug, Clone, Copy)]
pub enum Responder<'a> {
    /// This agent's model: the turns whose sensitivity labels `labels` allows.
    Model { labels: &'a Audience },
    /// A peer's agent, by its key: the turns it answered.
    Peer { key: &'a str },
    /// The peer can still see its own answers, but not turns carrying protected quotes.
    PeerWithoutQuotes { key: &'a str },
    /// A Microsoft 365 responder (`workiq`, or `workiq:<agent id>`): the turns it answered for
    /// `account` (see [`super::account_key`]).
    WorkIq { target: &'a str, account: &'a str },
}

impl Responder<'_> {
    /// How the pack speaks to it.
    pub fn voice(&self) -> Voice {
        match self {
            Self::Model { .. } => Voice::Model,
            Self::Peer { .. } | Self::PeerWithoutQuotes { .. } => Voice::Peer,
            Self::WorkIq { .. } => Voice::WorkIq,
        }
    }

    /// Whether it may see the turn of `question` answered `answer`; why not, when not.
    fn sees(&self, question: &Message, answer: &Message) -> Result<(), Why> {
        let by = answer.by.as_deref().unwrap_or_default();
        let another = || {
            if answer.m365 || question.m365 || !question.labels.is_empty() {
                Why::M365
            } else {
                Why::Responder
            }
        };
        match *self {
            Self::PeerWithoutQuotes { key }
                if by == key && protected_labels(question).next().is_some() =>
            {
                Err(Why::Labels {
                    labels: protected_labels(question).map(str::to_owned).collect(),
                })
            }
            Self::Peer { key } | Self::PeerWithoutQuotes { key } if by == key => Ok(()),
            Self::Peer { .. } | Self::PeerWithoutQuotes { .. } => Err(another()),
            Self::WorkIq { target, .. } if by != target => Err(another()),
            Self::WorkIq { account, .. } if answer.account.as_deref() != Some(account) => {
                Err(Why::Account)
            }
            Self::WorkIq { .. } => Ok(()),
            Self::Model { labels } => {
                let mut refused: Vec<String> = labels_of(question)
                    .chain(labels_of(answer))
                    .filter(|label| !labels.allows_named(label))
                    .map(str::to_owned)
                    .collect();
                refused.sort();
                refused.dedup();
                if refused.is_empty() {
                    Ok(())
                } else {
                    Err(Why::Labels { labels: refused })
                }
            }
        }
    }

    /// Whether it may see a message whose turn's audience the chats' search index keeps as
    /// `audience` (see [`super::index::Audience`]), as [`Responder::sees`] decides for the
    /// turn: only a question with the answer it got, neither deleted.
    pub(super) fn sees_indexed(&self, audience: &super::index::Audience) -> bool {
        if !audience.answered {
            return false;
        }
        let by = audience.responder.as_deref().unwrap_or_default();
        match *self {
            Self::Peer { key } | Self::PeerWithoutQuotes { key } => by == key,
            Self::WorkIq { target, account } => {
                by == target && audience.account.as_deref() == Some(account)
            }
            Self::Model { labels } => audience
                .labels
                .iter()
                .all(|label| labels.allows_named(label)),
        }
    }
}

/// The sensitivity labels of what `message` holds: [`UNKNOWN`] for Microsoft 365 content
/// without label information.
pub(crate) fn labels_of(message: &Message) -> impl Iterator<Item = &str> {
    let unknown = (message.m365 && message.labels.is_empty()).then_some(UNKNOWN);
    message
        .labels
        .iter()
        .map(|label| match label.trim() {
            // A Work IQ citation records the display text, not the policy key.
            "no label information" | "" => UNKNOWN,
            name => name,
        })
        .chain(unknown)
}

/// The labels of what `question` quotes and of the earlier turns it was asked with.
fn protected_labels(question: &Message) -> impl Iterator<Item = &str> {
    labels_of(question).chain(question.context_labels.iter().map(String::as_str))
}

/// How a pack speaks to its responder: what its earlier turns are called, and where their
/// answers came from as their envelope says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Voice {
    Model,
    Peer,
    WorkIq,
}

impl Voice {
    fn intro(self) -> &'static str {
        match self {
            Self::Model => {
                "Earlier turns of this conversation, oldest first; each answer says who gave it:"
            }
            Self::Peer | Self::WorkIq => {
                "You answered these questions earlier in this conversation, oldest first:"
            }
        }
    }

    /// The envelope's source of an answer `by` gave.
    pub(super) fn source(self, by: &str) -> String {
        match self {
            Self::Model => format!("chat:{by}"),
            Self::Peer => "chat:your-answer".to_owned(),
            Self::WorkIq => "workiq:ask".to_owned(),
        }
    }
}

/// An earlier turn of a conversation: a question with the answer it got.
#[derive(Debug, Clone, Copy)]
pub struct Turn<'a> {
    pub question: &'a str,
    pub answer: &'a str,
    /// The responder that answered it.
    pub by: &'a str,
    /// Its question's and its answer's ids (empty for turns that aren't kept).
    pub ids: [&'a str; 2],
    /// Its place in its conversation: its answer's, where it ends.
    pub seq: u64,
    /// The tokens its question and answer take, as stored.
    pub tokens: u64,
}

impl<'a> Turn<'a> {
    /// A turn that isn't kept, as the terminal agent's Work IQ conversation has them.
    pub fn new(question: &'a str, answer: &'a str, by: &'a str, seq: u64) -> Self {
        Self {
            question,
            answer,
            by,
            ids: ["", ""],
            seq,
            tokens: estimate_tokens(question) + estimate_tokens(answer),
        }
    }

    fn of(question: &'a Message, answer: &'a Message) -> Self {
        let tokens = |m: &Message| match m.tokens {
            0 => estimate_tokens(&m.text),
            n => n,
        };
        Self {
            question: &question.text,
            answer: &answer.text,
            by: answer.by.as_deref().unwrap_or_default(),
            ids: [&question.id, &answer.id],
            seq: answer.seq,
            tokens: tokens(question) + tokens(answer),
        }
    }

    fn ids(&self) -> Vec<String> {
        ids(&self.ids)
    }
}

fn ids(ids: &[&str]) -> Vec<String> {
    ids.iter()
        .filter(|id| !id.is_empty())
        .map(|id| (*id).to_owned())
        .collect()
}

/// What a responder may see of a conversation: the turns, oldest first, and those withheld
/// from it, with why.
#[derive(Debug, Clone, Default)]
pub struct Seen<'a> {
    pub turns: Vec<Turn<'a>>,
    pub withheld: Vec<Left>,
}

/// A part of a pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    Pinned,
    Summary,
    Excerpt,
    Turn,
}

/// What a pack used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Used {
    pub part: Part,
    /// The ids of the messages it holds, or of the item.
    pub ids: Vec<String>,
    /// The tokens it took.
    pub tokens: u64,
    /// Its answer was cut to fit.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
}

/// What a pack left out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Left {
    pub part: Part,
    /// The ids of the messages it holds, or of the item.
    pub ids: Vec<String>,
    #[serde(flatten)]
    pub why: Why,
}

/// Why a part of a conversation stays out of a pack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "why", rename_all = "snake_case")]
pub enum Why {
    /// The owner turned off carrying the turns a peer answered to its follow-ups (#2061).
    FollowUpsOff,
    /// Another responder answered it.
    Responder,
    /// Another responder answered it, with Microsoft 365 content.
    M365,
    /// Work IQ answered it for another account.
    Account,
    /// Its sensitivity labels aren't ones the responder's label policy allows.
    Labels { labels: Vec<String> },
    /// The summary has it.
    Summarized,
    /// No room was left for it.
    Room,
}

/// How far down the context-full ladder a pack went.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rung {
    /// Every turn the responder may see went whole.
    Whole,
    /// The older turns went as the summary.
    Summarized,
    /// Older turns were left out for room.
    LeftOut,
    /// The latest turn's answer was cut to fit.
    Cut,
    /// No turn fit: the question went alone.
    QuestionOnly,
}

/// An item of a pack beside the turns: pinned.
#[derive(Debug, Clone, Copy)]
pub struct Item<'a> {
    pub id: &'a str,
    pub text: &'a str,
}

/// A passage of an earlier turn recalled for a question (see [`super::recall`]): one chunk of
/// one of its messages, as the chats' search index keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Excerpt {
    /// Its turn's number, as the pack numbers the turns its responder may see: from 1, oldest
    /// first.
    pub turn: usize,
    /// Its message's id.
    pub message: String,
    /// It is from its turn's answer, not its question.
    pub answer: bool,
    pub text: String,
}

/// The summary of a conversation's older turns: what its working memory holds of them (see
/// [`Recalled`]).
#[derive(Debug, Clone, Copy)]
pub struct Summary<'a> {
    /// The ids of what it holds: the working memory's items.
    pub ids: &'a [String],
    pub text: &'a str,
    /// The place of the last message it covers.
    pub through: u64,
}

/// What a pack holds beside the turns. Pinned items and the summary come from the working
/// memory (see [`Recalled`]); excerpts come from recall (see [`super::recall`]).
#[derive(Debug, Clone, Default)]
pub struct Extras<'a> {
    pub pinned: Vec<Item<'a>>,
    pub summary: Option<Summary<'a>>,
    /// Passages of earlier turns, the best first: those of a turn the pack gives whole are
    /// skipped.
    pub excerpts: Vec<Excerpt>,
}

/// A conversation's working memory (see [`super::memory`]) as one responder may see it, ready
/// for its pack: the items each of whose cited messages that responder may see, the others
/// never. Its pinned items go as the pack's pinned items, the others as the summary of the
/// turns it covers; the turns after them go whole. With no item the responder may see, it
/// adds nothing, and the pack is as it is without a memory. The passages recall found for
/// the question go with it as the pack's excerpts ([`Recalled::with_excerpts`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Recalled {
    /// Its pinned items: each one's id, and what it says.
    pinned: Vec<(String, String)>,
    /// The ids of the items the summary holds.
    ids: Vec<String>,
    summary: String,
    /// The place of the last message the memory covers.
    through: u64,
    excerpts: Vec<Excerpt>,
}

impl Recalled {
    /// `memory` as a responder that may see `seen` sees it (see [`Memory::seen_by`]): a
    /// message is visible to it only in one of the turns it may see, so never one the turn log
    /// no longer has. The summary covers the turns up to the last message the memory covers,
    /// but never a turn the memory left out (see [`Memory::left_out`]) that the responder may
    /// see: no item holds it, so it and the turns after it go whole.
    pub fn of(memory: &Memory, seen: &Seen<'_>) -> Self {
        let Some(covers) = &memory.covers else {
            return Self::default();
        };
        let visible: HashSet<&str> = seen
            .turns
            .iter()
            .flat_map(|turn| turn.ids)
            .filter(|id| !id.is_empty())
            .collect();
        let through = seen
            .turns
            .iter()
            .take_while(|turn| turn.seq <= covers.seq)
            .find(|turn| turn.ids.iter().any(|id| memory.leaves_out(id)))
            .map_or(covers.seq, |turn| turn.seq.saturating_sub(1));
        let mut recalled = Self {
            through,
            ..Self::default()
        };
        let mut lines = Vec::new();
        for item in memory.seen_by(|id| visible.contains(id)) {
            let said = item.said();
            if item.pinned {
                recalled.pinned.push((item.id.clone(), said));
            } else {
                recalled.ids.push(item.id.clone());
                lines.push(format!("- {said}"));
            }
        }
        if !lines.is_empty() {
            recalled.summary = format!("{RECALLED}\n{}", lines.join("\n"));
        }
        recalled
    }

    /// It, with `excerpts`, the passages recall found for the question (see
    /// [`super::recall::excerpts`]), the best first.
    #[must_use]
    pub fn with_excerpts(mut self, excerpts: Vec<Excerpt>) -> Self {
        self.excerpts = excerpts;
        self
    }

    /// What it adds to a pack.
    pub fn extras(&self) -> Extras<'_> {
        Extras {
            pinned: self
                .pinned
                .iter()
                .map(|(id, text)| Item { id, text })
                .collect(),
            summary: (!self.ids.is_empty()).then_some(Summary {
                ids: &self.ids,
                text: &self.summary,
                through: self.through,
            }),
            excerpts: self.excerpts.clone(),
        }
    }
}

/// A question's context, packed.
#[derive(Debug, Clone, Serialize)]
pub struct Pack {
    /// The prompt: the context, then the question; the question alone without context. With
    /// no question, the context alone (empty without one), as Work IQ takes it.
    #[serde(skip)]
    pub prompt: String,
    pub budget: Budget,
    /// About how many tokens the prompt takes.
    pub tokens: u64,
    /// About how many of them its context takes: all but the question.
    pub context: u64,
    pub rung: Rung,
    /// What it used, in its order.
    pub used: Vec<Used>,
    /// What it withheld, with why.
    pub withheld: Vec<Left>,
}

impl Conversation {
    /// The labels of the Microsoft 365 content in the earlier turns `responder` may see: a pack,
    /// summary or recall tool reply can carry it into the answer. A peer's own answers don't
    /// count, as it gets back only what it wrote (see [`Conversation::context_holds_unknown`]).
    pub(crate) fn context_quote_labels(&self, responder: &Responder<'_>) -> Vec<String> {
        let peer = matches!(
            responder,
            Responder::Peer { .. } | Responder::PeerWithoutQuotes { .. }
        );
        let mut labels: Vec<_> = self
            .visible_turns(responder)
            .flat_map(|(question, answer)| {
                let answer = (!peer).then_some(answer);
                protected_labels(question).chain(answer.into_iter().flat_map(labels_of))
            })
            .map(str::to_owned)
            .collect();
        labels.sort();
        labels.dedup();
        labels
    }

    /// Whether an earlier answer `responder` may see holds Microsoft 365 content without label
    /// information, so its next answer may too.
    pub(crate) fn context_holds_unknown(&self, responder: &Responder<'_>) -> bool {
        self.visible_turns(responder)
            .any(|(_, answer)| labels_of(answer).any(|label| label == UNKNOWN))
    }

    /// The messages of the turns `responder` may see: each question with its answer.
    fn visible_turns<'a>(
        &'a self,
        responder: &Responder<'_>,
    ) -> impl Iterator<Item = (&'a Message, &'a Message)> {
        let visible: HashSet<_> = self
            .seen_by(responder)
            .turns
            .into_iter()
            .map(|turn| turn.seq)
            .collect();
        self.messages
            .iter()
            .enumerate()
            .filter(move |(_, m)| m.role == Role::Answer && visible.contains(&m.seq))
            .filter_map(|(at, answer)| {
                let (_, question) = self.question_before(at, answer.task?)?;
                Some((question, answer))
            })
    }

    /// What `responder` may see of it, decided per message: each turn (a question with the
    /// answer it got; never one that got only word of why none came, nor one whose question or
    /// answer the owner deleted), oldest first, and those withheld from it, with why.
    pub fn seen_by<'a>(&'a self, responder: &Responder<'_>) -> Seen<'a> {
        let mut seen = Seen::default();
        for (at, answer) in self.messages.iter().enumerate() {
            if answer.role != Role::Answer || answer.ended.is_some() || answer.is_deleted() {
                continue;
            }
            let Some((_, question)) = answer.task.and_then(|t| self.question_before(at, t)) else {
                continue;
            };
            if question.is_deleted() {
                continue;
            }
            match responder.sees(question, answer) {
                Ok(()) => seen.turns.push(Turn::of(question, answer)),
                Err(why) => seen.withheld.push(Left {
                    part: Part::Turn,
                    ids: ids(&[&question.id, &answer.id]),
                    why,
                }),
            }
        }
        seen
    }

    /// The prompt `responder` gets for `question` asked in it, within `budget` (see
    /// [`pack`]).
    pub fn pack(
        &self,
        responder: &Responder<'_>,
        question: &str,
        budget: Budget,
        extras: &Extras<'_>,
    ) -> Pack {
        pack(
            &self.seen_by(responder),
            responder.voice(),
            Some(question),
            budget,
            extras,
        )
    }

    /// The prompt `responder` gets for `question` asked in it, within `budget`, with its
    /// working memory as last saved (#2065): the items it may see go as the pack's pinned
    /// items and summary, then the turns it may see after those the memory covers, whole, as
    /// room is left (see [`Recalled`]). Without a memory, as [`Conversation::pack`] packs it.
    pub fn pack_remembering(
        &self,
        responder: &Responder<'_>,
        question: &str,
        budget: Budget,
        memory: Option<&Memory>,
    ) -> Pack {
        let seen = self.seen_by(responder);
        let recalled = memory.map_or_else(Recalled::default, |memory| Recalled::of(memory, &seen));
        pack(
            &seen,
            responder.voice(),
            Some(question),
            budget,
            &recalled.extras(),
        )
    }

    /// [`Conversation::pack_remembering`], with the passages of its earlier turns that recall
    /// finds for `question` in the chats' search index `index` as the pack's excerpts (#2066,
    /// see [`super::recall`]): only those of messages `responder` may see, never of a turn the
    /// pack gives whole, each with its turn's number.
    pub fn pack_recalling(
        &self,
        responder: &Responder<'_>,
        question: &str,
        budget: Budget,
        memory: Option<&Memory>,
        index: &super::index::Index,
    ) -> Pack {
        let seen = self.seen_by(responder);
        let excerpts = super::recall::recalled(index, self, responder, &seen, question, memory);
        let recalled = memory
            .map_or_else(Recalled::default, |memory| Recalled::of(memory, &seen))
            .with_excerpts(excerpts);
        pack(
            &seen,
            responder.voice(),
            Some(question),
            budget,
            &recalled.extras(),
        )
    }

    /// What peer `responder` gets for `question` asked in it when the owner turned off carrying
    /// the turns it answered to its follow-ups (#2061): no turn. Each turn it could have seen
    /// is withheld for that ([`Why::FollowUpsOff`]), the others as [`Conversation::seen_by`]
    /// says. Its record is what this pack is for: the question goes alone, not its prompt.
    pub fn pack_without_turns(
        &self,
        responder: &Responder<'_>,
        question: &str,
        budget: Budget,
    ) -> Pack {
        let seen = self.seen_by(responder);
        let mut withheld = seen.withheld;
        withheld.extend(seen.turns.iter().map(|turn| Left {
            part: Part::Turn,
            ids: turn.ids(),
            why: Why::FollowUpsOff,
        }));
        let seen = Seen {
            turns: Vec::new(),
            withheld,
        };
        pack(
            &seen,
            responder.voice(),
            Some(question),
            budget,
            &Extras::default(),
        )
    }
}

/// "Turn 3", or "Turns 1 to 4": turns `from` to `to`, by their numbers.
fn turns_named(from: usize, to: usize) -> String {
    if from == to {
        format!("Turn {from} was")
    } else {
        format!("Turns {from} to {to} were")
    }
}

/// `text` cut to about `tokens` tokens, with `…` where it was cut.
fn cut_to(text: &str, tokens: u64) -> String {
    let chars = usize::try_from(tokens.saturating_mul(4)).unwrap_or(usize::MAX);
    let mut cut: String = text.chars().take(chars.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

/// Where the latest of `turns` that fit whole in `room` start, taking their room from it.
fn latest_fitting(turns: &[Turn<'_>], room: &mut u64) -> usize {
    let mut start = turns.len();
    while let Some(turn) = start.checked_sub(1).map(|at| &turns[at]) {
        let cost = turn.tokens + TURN_COST;
        if cost > *room {
            break;
        }
        *room -= cost;
        start -= 1;
    }
    start
}

/// Packs what a responder may see (`seen`) with `question` within `budget`, in stable-prefix
/// order: the rule for external content, `extras`' pinned items, summary and excerpts, the
/// latest turns, then the question. Pinned items and the summary are each given whole or left
/// out, in that order, while room is left. Then the excerpts, within a [`EXCERPT_SHARE`] part
/// of the room left, skipping those of the turns that would go whole; then the latest turns,
/// newest first, until one doesn't fit. When not even the latest fits, its answer is cut to
/// the room left (when at least [`MIN_CUT`] tokens of it fit), else the question goes alone.
/// Turns are numbered from 1, oldest first, among those the responder may see: the notes and
/// the excerpts name them by those numbers.
pub fn pack(
    seen: &Seen<'_>,
    voice: Voice,
    question: Option<&str>,
    budget: Budget,
    extras: &Extras<'_>,
) -> Pack {
    let mut used = Vec::new();
    let mut withheld = seen.withheld.clone();
    let asked = question.map_or(0, |q| estimate_tokens(q) + estimate_tokens(QUESTION) + 1);
    let fixed = estimate_tokens(boundary::DIRECTIVE)
        + estimate_tokens(EARLIER)
        + estimate_tokens(voice.intro())
        + NOTES_ROOM;
    let mut room = budget.tokens.saturating_sub(asked + fixed);
    let mut fits = |part: Part, ids: Vec<String>, text: &str, room: &mut u64| {
        let cost = estimate_tokens(text) + TURN_COST;
        let fits = cost <= *room;
        if fits {
            *room -= cost;
            used.push(Used {
                part,
                ids,
                tokens: cost,
                cut: false,
            });
        } else {
            withheld.push(Left {
                part,
                ids,
                why: Why::Room,
            });
        }
        fits
    };
    let pinned: Vec<&Item> = extras
        .pinned
        .iter()
        .filter(|item| fits(Part::Pinned, ids(&[item.id]), item.text, &mut room))
        .collect();
    let summary = extras
        .summary
        .filter(|summary| fits(Part::Summary, summary.ids.to_vec(), summary.text, &mut room));

    // The turns the summary covers go as it; the latest of the others whole, while they fit.
    let summarized = summary.map_or(0, |summary| {
        seen.turns
            .iter()
            .take_while(|turn| turn.seq <= summary.through)
            .count()
    });
    let open = &seen.turns[summarized..];
    // Excerpts go first, within a share of the room, only of turns that wouldn't go whole: the
    // turns that then go whole, in the room they leave, are among those, so no turn goes twice.
    let whole: HashSet<&str> = {
        let mut dry = room;
        let start = latest_fitting(open, &mut dry);
        // A latest turn too long to go whole goes cut.
        let from = if start == open.len() {
            start.saturating_sub(1)
        } else {
            start
        };
        open[from..]
            .iter()
            .flat_map(|turn| turn.ids)
            .filter(|id| !id.is_empty())
            .collect()
    };
    let mut share = room / EXCERPT_SHARE;
    let mut excerpts = Vec::new();
    // A passage that doesn't fit is dropped: its turn is recorded as the pack gives it.
    for excerpt in &extras.excerpts {
        if whole.contains(excerpt.message.as_str()) {
            continue;
        }
        let cost = estimate_tokens(&excerpt.text) + TURN_COST;
        if cost <= share {
            share -= cost;
            room -= cost;
            used.push(Used {
                part: Part::Excerpt,
                ids: vec![excerpt.message.clone()],
                tokens: cost,
                cut: false,
            });
            excerpts.push(excerpt);
        }
    }
    let left_items = withheld.len() - seen.withheld.len();
    let mut start = latest_fitting(open, &mut room);
    let mut cut = None;
    if let Some(latest) = open.last().filter(|_| start == open.len()) {
        let asked = estimate_tokens(latest.question) + TURN_COST;
        if room >= asked + MIN_CUT {
            cut = Some(room - asked);
            start -= 1;
        }
    }
    let given = &open[start..];

    let mut notes = Vec::new();
    let rung =
        if !seen.turns.is_empty() && given.is_empty() && summary.is_none() && excerpts.is_empty() {
            notes.push(format!(
                "The {} earlier {} of this conversation {} left out: no room was left for them \
             beside the question. {ASK}",
                seen.turns.len(),
                if seen.turns.len() == 1 {
                    "turn"
                } else {
                    "turns"
                },
                if seen.turns.len() == 1 { "was" } else { "were" },
            ));
            Rung::QuestionOnly
        } else if cut.is_some() {
            Rung::Cut
        } else if start > 0 {
            Rung::LeftOut
        } else if summarized > 0 {
            Rung::Summarized
        } else {
            Rung::Whole
        };
    for turn in &seen.turns[..summarized] {
        withheld.push(Left {
            part: Part::Turn,
            ids: turn.ids(),
            why: Why::Summarized,
        });
    }
    for turn in &open[..start] {
        withheld.push(Left {
            part: Part::Turn,
            ids: turn.ids(),
            why: Why::Room,
        });
    }
    if summarized > 0 {
        notes.push(format!(
            "{} summarized above, not given whole.",
            turns_named(1, summarized)
        ));
    }
    if rung != Rung::QuestionOnly && start > 0 {
        let kept = match given.len() - usize::from(cut.is_some()) {
            0 => String::new(),
            1 => ": only the latest is given whole".to_owned(),
            whole => format!(": only the latest {whole} are given whole"),
        };
        notes.push(format!(
            "{} left out for room{kept}. If the new question needs one, ask for it by its \
             number.",
            turns_named(summarized + 1, summarized + start),
        ));
    }
    if cut.is_some() {
        notes.push(format!(
            "Turn {}'s answer was cut to fit: its end isn't given. If the new question needs \
             it, ask for the rest.",
            seen.turns.len()
        ));
    }
    let others = withheld
        .iter()
        .filter_map(|left| match left.why {
            Why::Responder => Some(Withheld::Others),
            Why::M365 => Some(Withheld::M365),
            _ => None,
        })
        .max();
    if let Some(others) = others {
        notes.push(format!("{} {ASK}", others.said()));
    }
    if withheld.iter().any(|left| left.why == Why::Account) {
        notes.push(
            "Earlier turns answered for another Microsoft 365 account were withheld.".to_owned(),
        );
    }
    let mut labels: Vec<&str> = withheld
        .iter()
        .filter_map(|left| match &left.why {
            Why::Labels { labels } => Some(labels.iter().map(String::as_str)),
            _ => None,
        })
        .flatten()
        .collect();
    labels.sort_unstable();
    labels.dedup();
    if !labels.is_empty() {
        notes.push(format!(
            "Earlier turns of this conversation were withheld: their sensitivity labels ({}) \
             aren't ones you may get. {ASK}",
            labels.join(", ")
        ));
    }
    if left_items > 0 {
        notes.push(format!(
            "Pinned items or the summary were left out for room: {left_items} of them."
        ));
    }

    let mut sections = Vec::new();
    if !pinned.is_empty() {
        let items: Vec<String> = pinned
            .iter()
            .map(|item| boundary::wrap("chat:pinned", item.text))
            .collect();
        sections.push(format!(
            "## Pinned in this conversation\n\n{}",
            items.join("\n\n")
        ));
    }
    if let Some(summary) = summary {
        sections.push(format!(
            "## Summary of earlier turns\n\n{}",
            boundary::wrap("chat:summary", summary.text)
        ));
    }
    if !excerpts.is_empty() {
        let items: Vec<String> = excerpts
            .iter()
            .map(|excerpt| {
                format!(
                    "From turn {}'s {}:\n{}",
                    excerpt.turn,
                    if excerpt.answer { "answer" } else { "question" },
                    boundary::wrap("chat:excerpt", &excerpt.text)
                )
            })
            .collect();
        sections.push(format!(
            "## Excerpts from this conversation\n\n{EXCERPTS}\n\n{}",
            items.join("\n\n")
        ));
    }
    let mut earlier = Vec::new();
    if !given.is_empty() {
        let first = summarized + start + 1;
        let turns: Vec<String> = given
            .iter()
            .zip(first..)
            .map(|(turn, number)| {
                let latest = number == seen.turns.len();
                let answer = match cut.filter(|_| latest) {
                    Some(tokens) => cut_to(turn.answer, tokens),
                    None => turn.answer.to_owned(),
                };
                used.push(Used {
                    part: Part::Turn,
                    ids: turn.ids(),
                    tokens: match cut.filter(|_| latest) {
                        Some(tokens) => estimate_tokens(turn.question) + tokens + TURN_COST,
                        None => turn.tokens + TURN_COST,
                    },
                    cut: latest && cut.is_some(),
                });
                format!(
                    "Turn {number}. Question: {}\nAnswer: {}",
                    turn.question,
                    boundary::wrap(&voice.source(turn.by), &answer)
                )
            })
            .collect();
        earlier.push(voice.intro().to_owned());
        earlier.push(turns.join("\n\n"));
    }
    earlier.extend(notes);
    if !earlier.is_empty() {
        sections.push(format!("{EARLIER}\n\n{}", earlier.join("\n\n")));
    }
    let (prompt, asked) = if sections.is_empty() {
        let question = question.unwrap_or_default().to_owned();
        let asked = estimate_tokens(&question);
        (question, asked)
    } else {
        let mut prompt = sections.join("\n\n");
        let mut asked = 0;
        if let Some(question) = question {
            let part = format!("\n\n{QUESTION}\n\n{question}");
            asked = estimate_tokens(&part);
            prompt.push_str(&part);
        }
        (boundary::guard(&prompt), asked)
    };
    let tokens = estimate_tokens(&prompt);
    Pack {
        tokens,
        context: tokens.saturating_sub(asked),
        prompt,
        budget,
        rung,
        used,
        withheld,
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::chats::With;
    use crate::chats::memory::Status;
    use crate::models::{Offered, Window};
    use crate::workiq::content::Source;

    fn asked(target: &str) -> With {
        With::Ask {
            target: target.to_owned(),
            name: "a responder".to_owned(),
        }
    }

    /// An empty conversation, in memory.
    fn conversation() -> Conversation {
        Conversation::new("c".to_owned(), asked("local"), 1)
    }

    /// Asks `question` in `conversation` as task `task`, answered `answer` (given for `task`).
    fn turn(conversation: &mut Conversation, task: u64, question: &str, answer: Message) {
        let by = answer.by.clone().unwrap();
        assert!(conversation.ask(asked(&by), Message::question(question, task, task * 10)));
        assert!(conversation.answered(answer));
    }

    fn source(label: &str) -> Source {
        Source {
            title: "Launch plan".to_owned(),
            kind: "document".to_owned(),
            label: label.to_owned(),
            link: None,
        }
    }

    fn roomy() -> Budget {
        Budget::of(None, DEFAULT_CAP)
    }

    /// What `seen` turns' ids are.
    fn ids_of(seen: &[Turn<'_>]) -> Vec<Vec<String>> {
        seen.iter().map(Turn::ids).collect()
    }

    /// #2064 part 3, #2061: when the owner turned off carrying a peer's turns to its follow-ups,
    /// the question goes alone, and the record its receipt keeps says so: each turn the peer
    /// could have seen is withheld for that, another responder's for its own reason.
    #[test]
    fn a_follow_up_without_its_turns_records_them_withheld_as_turned_off() {
        let (reader, builder) = ("1".repeat(64), "2".repeat(64));
        let mut c = conversation();
        turn(
            &mut c,
            1,
            "Draft it",
            Message::answer(&reader, "Draft.", 1, 11),
        );
        turn(
            &mut c,
            2,
            "Green?",
            Message::answer(&builder, "Green.", 2, 21),
        );
        let peer = Responder::Peer { key: &reader };

        let pack = c.pack_without_turns(&peer, "Send it?", roomy());
        assert!(pack.used.is_empty());
        let withheld: Vec<_> = pack
            .withheld
            .iter()
            .map(|left| (left.ids.clone(), left.why.clone()))
            .collect();
        let ids = |at: usize| vec![c.messages[at].id.clone(), c.messages[at + 1].id.clone()];
        assert_eq!(
            withheld,
            [(ids(2), Why::Responder), (ids(0), Why::FollowUpsOff)]
        );
        assert!(!pack.prompt.contains("Draft."), "{}", pack.prompt);
    }

    /// #2064, #2062 section 4: a peer's agent gets the turns it answered, its own Microsoft 365
    /// answers among them, even in a conversation that holds Microsoft 365 content; never
    /// another responder's turn, and never another responder's Microsoft 365 turn, which the
    /// notes name as such.
    #[test]
    fn a_peer_gets_its_own_turns_but_never_another_responders_microsoft_365_turn() {
        let (reader, builder) = ("1".repeat(64), "2".repeat(64));
        let mut c = conversation();
        let m365 = Message::answer("workiq", "The launch moved to May.", 1, 11)
            .with_sources(&[source("General")], 0)
            .for_account("acct".to_owned());
        turn(&mut c, 1, "What moved?", m365);
        let own = Message::answer(&reader, "Dear Sunrise, May works.", 2, 21).holding_m365(true);
        turn(&mut c, 2, "Draft a reply", own);
        let theirs = Message::answer(&builder, "Builder holds M365 too.", 3, 31).holding_m365(true);
        turn(&mut c, 3, "Is the build green?", theirs);
        turn(
            &mut c,
            4,
            "Summarize",
            Message::answer("local", "A quiet week.", 4, 41),
        );
        turn(
            &mut c,
            5,
            "And Monday?",
            Message::answer(&reader, "Monday too.", 5, 51),
        );
        assert!(c.m365, "the conversation holds Microsoft 365 content");

        let to_reader = c.pack(
            &Responder::Peer { key: &reader },
            "Send it?",
            roomy(),
            &Extras::default(),
        );
        let prompt = &to_reader.prompt;
        assert!(prompt.contains("Turn 1. Question: Draft a reply\nAnswer: <external_content source=\"chat:your-answer\">\nDear Sunrise, May works."), "{prompt}");
        assert!(prompt.contains("Turn 2. Question: And Monday?"), "{prompt}");
        for withheld in [
            "What moved?",
            "moved to May",
            "build green",
            "Builder holds",
            "quiet week",
        ] {
            assert!(!prompt.contains(withheld), "{withheld:?} went: {prompt}");
        }
        assert!(
            prompt.contains(&format!("{} {ASK}", Withheld::M365.said())),
            "{prompt}"
        );
        let seen = c.seen_by(&Responder::Peer { key: &reader });
        let used: Vec<_> = to_reader.used.iter().map(|u| u.ids.clone()).collect();
        assert_eq!(used, ids_of(&seen.turns));
        let why: Vec<_> = to_reader
            .withheld
            .iter()
            .map(|left| left.why.clone())
            .collect();
        assert_eq!(why, [Why::M365, Why::M365, Why::Responder]);
        assert_eq!(
            to_reader.withheld[0].ids,
            [c.messages[0].id.clone(), c.messages[1].id.clone()]
        );

        // The other peer gets its own Microsoft 365 turn, never the reader's.
        let to_builder = c.pack(
            &Responder::Peer { key: &builder },
            "Green now?",
            roomy(),
            &Extras::default(),
        );
        assert!(to_builder.prompt.contains("Builder holds M365 too."));
        assert!(
            !to_builder.prompt.contains("Dear Sunrise") && !to_builder.prompt.contains("Monday")
        );
        assert_eq!(to_builder.used.len(), 1);
    }

    /// #2064: Work IQ gets the turns it answered for the same account, in its own envelope,
    /// beside the question; never another Microsoft 365 responder's, another account's or
    /// another responder's, which the notes name.
    #[test]
    fn work_iq_gets_its_own_turns_for_its_account() {
        let mut c = conversation();
        let ours = |text: &str, task: u64, account: &str| {
            Message::answer("workiq", text, task, task * 10 + 1)
                .with_sources(&[], 0)
                .for_account(account.to_owned())
        };
        turn(
            &mut c,
            1,
            "What moved?",
            ours("The launch moved.", 1, "acct"),
        );
        turn(
            &mut c,
            2,
            "Summarize",
            Message::answer("local", "A quiet week.", 2, 21),
        );
        turn(
            &mut c,
            3,
            "Who moved it?",
            ours("The launch team.", 3, "acct"),
        );
        let agent = Message::answer("workiq:sales:1", "Sales say yes.", 4, 41)
            .for_account("acct".to_owned());
        turn(&mut c, 4, "Sales?", agent);
        turn(
            &mut c,
            5,
            "Other account?",
            ours("Someone else's mail.", 5, "other"),
        );

        let responder = Responder::WorkIq {
            target: "workiq",
            account: "acct",
        };
        let seen = c.seen_by(&responder);
        let pack = pack(&seen, responder.voice(), None, roomy(), &Extras::default());
        let context = &pack.prompt;
        assert!(context.starts_with(boundary::DIRECTIVE), "{context}");
        assert!(context.contains("Turn 1. Question: What moved?\nAnswer: <external_content source=\"workiq:ask\">\nThe launch moved."), "{context}");
        assert!(
            context.contains("Turn 2. Question: Who moved it?"),
            "{context}"
        );
        for withheld in [
            "quiet week",
            "Sales say",
            "Someone else",
            "## The new question",
        ] {
            assert!(!context.contains(withheld), "{withheld:?} went: {context}");
        }
        assert!(context.contains(Withheld::M365.said()), "{context}");
        assert!(
            context.contains("answered for another Microsoft 365 account were withheld"),
            "{context}"
        );
        let why: Vec<_> = pack.withheld.iter().map(|left| left.why.clone()).collect();
        assert_eq!(why, [Why::Responder, Why::M365, Why::Account]);
        assert_eq!(
            c.workiq_turns("workiq", "acct"),
            [
                ("What moved?", "The launch moved."),
                ("Who moved it?", "The launch team.")
            ]
        );
    }

    /// #2064, #2062 section 4: this agent's model gets every turn whose sensitivity labels its
    /// label policy allows, whoever answered it: all of them on the owner's own agent; with a
    /// narrower policy, a turn with another label, or Microsoft 365 content without label
    /// information, is withheld, and the notes name the labels.
    #[test]
    fn this_agents_model_gets_the_turns_its_label_policy_allows() {
        let peer = "3".repeat(64);
        let mut c = conversation();
        turn(
            &mut c,
            1,
            "Why does it fail?",
            Message::answer("local", "Tabs.", 1, 11),
        );
        let general =
            Message::answer("workiq", "General plan.", 2, 21).with_sources(&[source("General")], 0);
        turn(
            &mut c,
            2,
            "The plan?",
            general.for_account("acct".to_owned()),
        );
        let secret = Message::answer("workiq", "Board numbers.", 3, 31)
            .with_sources(&[source("Confidential")], 0);
        turn(
            &mut c,
            3,
            "The numbers?",
            secret.for_account("acct".to_owned()),
        );
        turn(
            &mut c,
            4,
            "From the peer?",
            Message::answer(&peer, "Unlabeled mail.", 4, 41).holding_m365(true),
        );

        let local = Audience::Local;
        let all = c.pack(
            &Responder::Model { labels: &local },
            "So?",
            roomy(),
            &Extras::default(),
        );
        assert_eq!((all.used.len(), all.withheld.len()), (4, 0));
        assert!(
            all.prompt
                .contains("<external_content source=\"chat:local\">\nTabs."),
            "{}",
            all.prompt
        );
        assert!(
            all.prompt
                .contains("<external_content source=\"chat:workiq\">\nBoard numbers.")
        );
        assert!(
            all.prompt
                .contains(&format!("<external_content source=\"chat:{peer}\">"))
        );

        let narrow = Audience::peer(["General", "unlabeled"]);
        let some = c.pack(
            &Responder::Model { labels: &narrow },
            "So?",
            roomy(),
            &Extras::default(),
        );
        assert!(some.prompt.contains("Tabs.") && some.prompt.contains("General plan."));
        assert!(!some.prompt.contains("Board numbers") && !some.prompt.contains("Unlabeled mail"));
        let why: Vec<_> = some.withheld.iter().map(|left| left.why.clone()).collect();
        assert_eq!(
            why,
            [
                Why::Labels {
                    labels: vec!["Confidential".to_owned()]
                },
                Why::Labels {
                    labels: vec![UNKNOWN.to_owned()]
                },
            ]
        );
        assert!(
            some.prompt.contains(
                "their sensitivity labels (Confidential, unknown) aren't ones you may get."
            ),
            "{}",
            some.prompt
        );
    }

    /// #2064: the budget is the responder's model window, as its models list says, less the
    /// room for its answer and its instructions; a fallback when the window isn't known; and
    /// never more than the owner's limit, 32,000 tokens unless set, kept with the other chat
    /// settings, which a change to another setting leaves as it was.
    #[test]
    fn the_budget_is_the_model_window_less_the_room_for_output_and_instructions_within_its_cap() {
        assert_eq!(
            Budget::of(Some(16_000), DEFAULT_CAP),
            Budget {
                tokens: 4_000,
                window: Some(16_000),
                from: BudgetFrom::Window
            }
        );
        assert_eq!(Budget::of(Some(10_000), DEFAULT_CAP).tokens, 0);
        assert_eq!(
            Budget::of(Some(200_000), DEFAULT_CAP),
            Budget {
                tokens: 32_000,
                window: Some(200_000),
                from: BudgetFrom::Cap
            }
        );
        assert_eq!(Budget::of(Some(200_000), 50_000).tokens, 50_000);
        for unknown in [None, Some(0)] {
            assert_eq!(
                Budget::of(unknown, DEFAULT_CAP),
                Budget {
                    tokens: FALLBACK,
                    window: None,
                    from: BudgetFrom::Fallback
                }
            );
        }
        assert_eq!(
            Budget::of(None, 2_000),
            Budget {
                tokens: 2_000,
                window: None,
                from: BudgetFrom::Cap
            }
        );

        let windows = vec![
            Window {
                tier: "long_context".to_owned(),
                tokens: Some(1_000_000),
            },
            Window {
                tier: "default".to_owned(),
                tokens: Some(200_000),
            },
        ];
        let offers = Offers::from([(
            Provider::Copilot,
            vec![
                Offered {
                    id: "big".to_owned(),
                    windows,
                    ..Default::default()
                },
                Offered {
                    id: "plain".to_owned(),
                    ..Default::default()
                },
            ],
        )]);
        let none = Models::new();
        assert_eq!(
            window(&none, &offers, Provider::Copilot, Some("BIG")),
            Some(200_000)
        );
        assert_eq!(
            window(&none, &offers, Provider::Copilot, Some("plain")),
            None
        );
        assert_eq!(
            window(&none, &offers, Provider::Copilot, Some("gone")),
            None
        );
        assert_eq!(
            window(&none, &offers, Provider::Copilot, None),
            None,
            "the provider's own default"
        );
        let mut models = Models::new();
        models.entry(Provider::Copilot).or_default().default = Some("big".to_owned());
        assert_eq!(
            window(&models, &offers, Provider::Copilot, None),
            Some(200_000)
        );

        let dir = tempfile::tempdir().unwrap();
        let store = super::super::Conversations::in_dir(
            dir.path().join("chats"),
            dir.path().join("audit.jsonl"),
        );
        assert_eq!(store.settings().unwrap().context_cap(), DEFAULT_CAP);
        store
            .change_settings(serde_json::json!({ "retention_days": 30 }))
            .unwrap();
        let set = store
            .change_settings(serde_json::json!({ "context_tokens": 50_000 }))
            .unwrap();
        assert_eq!((set.retention_days, set.context_cap()), (Some(30), 50_000));
        let kept = store
            .change_settings(serde_json::json!({ "retention_days": null }))
            .unwrap();
        assert_eq!((kept.retention_days, kept.context_cap()), (None, 50_000));
        for (wrong, said) in [
            (
                serde_json::json!({ "context_tokens": 999 }),
                "from 1000 to 1000000 tokens, not 999",
            ),
            (
                serde_json::json!({ "context_tokens": 1_000_001 }),
                "not 1000001",
            ),
            (serde_json::json!({ "tokens": 5 }), "unknown field"),
            (serde_json::json!([1]), "a JSON object"),
        ] {
            let refused = store.change_settings(wrong).unwrap_err();
            assert!(format!("{refused:#}").contains(said), "{refused:#}");
        }
        assert_eq!(
            store.settings().unwrap().context_cap(),
            50_000,
            "kept as it was"
        );
    }

    /// A peer conversation of `turns` turns, each answered with `answer_chars` characters.
    fn of_turns(turns: u64, answer_chars: usize) -> (Conversation, String) {
        let peer = "5".repeat(64);
        let mut c = conversation();
        for task in 1..=turns {
            let answer = format!("{task} {}", "x".repeat(answer_chars));
            turn(
                &mut c,
                task,
                &format!("q-{task}?"),
                Message::answer(&peer, &answer, task, task * 10 + 1),
            );
        }
        (c, peer)
    }

    /// The tokens a pack of `seen` takes before its turns, with `question`.
    fn base(question: &str) -> u64 {
        estimate_tokens(boundary::DIRECTIVE)
            + estimate_tokens(EARLIER)
            + estimate_tokens(Voice::Peer.intro())
            + NOTES_ROOM
            + estimate_tokens(question)
            + estimate_tokens(QUESTION)
            + 1
    }

    fn budget(tokens: u64) -> Budget {
        Budget {
            tokens,
            window: None,
            from: BudgetFrom::Fallback,
        }
    }

    /// #2064, #2062 section 7: the context-full ladder. Every turn fits: all go whole. Past the
    /// budget, the oldest are left out for room; with a summary, those it covers go as it, in
    /// stable-prefix order (instructions, pinned items, summary, excerpts, turns, question);
    /// when not even the latest turn fits whole, its answer is cut; when nothing fits, the
    /// question goes alone. The notes say which turns, and how to ask for them, and the pack
    /// says what it used and withheld, within its budget.
    #[test]
    fn each_rung_of_the_context_full_ladder_says_in_its_notes_what_was_left_out() {
        let (c, peer) = of_turns(6, 400);
        let to = Responder::Peer { key: &peer };
        let seen = c.seen_by(&to);
        let per_turn = seen.turns[0].tokens + TURN_COST;
        let packed = |budget: Budget, extras: &Extras<'_>| c.pack(&to, "Next?", budget, extras);
        let none = Extras::default();

        // Whole.
        let whole = packed(budget(10_000), &none);
        assert_eq!((whole.rung, whole.used.len()), (Rung::Whole, 6));
        assert!(whole.withheld.is_empty() && !whole.prompt.contains("left out"));

        // Left out: the latest 3 fit.
        let tight = budget(base("Next?") + 3 * per_turn + 10);
        let left = packed(tight, &none);
        assert_eq!(left.rung, Rung::LeftOut);
        assert!(
            left.tokens <= tight.tokens,
            "{} > {}",
            left.tokens,
            tight.tokens
        );
        assert!(!left.prompt.contains("q-3?") && left.prompt.contains("Turn 4. Question: q-4?"));
        assert!(left.prompt.contains("Turns 1 to 3 were left out for room: only the latest 3 are given whole. If the new question needs one, ask for it by its number."), "{}", left.prompt);
        assert_eq!(
            left.withheld.iter().filter(|l| l.why == Why::Room).count(),
            3
        );
        assert_eq!(
            left.used.iter().map(|u| u.ids.clone()).collect::<Vec<_>>(),
            ids_of(&seen.turns[3..])
        );

        // Summarized: the summary covers turns 1 and 2 (messages 0 to 3), in stable-prefix order.
        let summary_ids = ["sum-1".to_owned()];
        let extras = Extras {
            pinned: vec![Item {
                id: "pin-1",
                text: "The launch is in May.",
            }],
            summary: Some(Summary {
                ids: &summary_ids,
                text: "Turns 1 and 2: tabs.",
                through: 3,
            }),
            excerpts: vec![Excerpt {
                turn: 1,
                message: c.messages[1].id.clone(),
                answer: true,
                text: "Excerpt: spaces.".to_owned(),
            }],
        };
        let summarized = packed(budget(10_000), &extras);
        assert_eq!(summarized.rung, Rung::Summarized);
        let prompt = &summarized.prompt;
        let at = |text: &str| {
            prompt
                .find(text)
                .unwrap_or_else(|| panic!("{text:?}: {prompt}"))
        };
        assert!(prompt.starts_with(boundary::DIRECTIVE));
        assert!(at("## Pinned") < at("## Summary") && at("## Summary") < at("## Excerpts"));
        assert!(
            at("## Excerpts") < at(EARLIER)
                && at(EARLIER) < at("Turn 3. Question")
                && at("Turn 6. Question") < at(QUESTION)
        );
        assert!(!prompt.contains("q-1?") && !prompt.contains("q-2?"));
        assert!(
            prompt.contains("Turns 1 to 2 were summarized above, not given whole."),
            "{prompt}"
        );
        let parts: Vec<_> = summarized.used.iter().map(|u| u.part).collect();
        assert_eq!(
            parts,
            [
                Part::Pinned,
                Part::Summary,
                Part::Excerpt,
                Part::Turn,
                Part::Turn,
                Part::Turn,
                Part::Turn
            ]
        );
        assert_eq!(
            summarized
                .withheld
                .iter()
                .filter(|l| l.why == Why::Summarized)
                .count(),
            2
        );

        // Cut: the latest turn's answer is larger than the room.
        let (mut c, peer) = of_turns(2, 400);
        let huge = format!("start {}", "y".repeat(40_000));
        turn(&mut c, 3, "q-3?", Message::answer(&peer, &huge, 3, 31));
        let small = budget(3_000);
        let cut = c.pack(&Responder::Peer { key: &peer }, "Next?", small, &none);
        assert_eq!(cut.rung, Rung::Cut);
        assert!(
            cut.tokens <= small.tokens,
            "{} > {}",
            cut.tokens,
            small.tokens
        );
        assert!(cut.prompt.contains("Turn 3. Question: q-3?\nAnswer: <external_content source=\"chat:your-answer\">\nstart yyy"));
        assert!(
            cut.prompt.contains("…\n</external_content>"),
            "{}",
            cut.prompt
        );
        assert!(cut.prompt.contains("Turns 1 to 2 were left out for room. If the new question needs one, ask for it by its number."), "{}", cut.prompt);
        assert!(cut.prompt.contains("Turn 3's answer was cut to fit: its end isn't given. If the new question needs it, ask for the rest."));
        assert!(cut.used.len() == 1 && cut.used[0].cut);

        // Question only: no room for any turn.
        let (c, peer) = of_turns(6, 400);
        let alone = c.pack(
            &Responder::Peer { key: &peer },
            "Next?",
            budget(base("Next?") + 50),
            &none,
        );
        assert_eq!(alone.rung, Rung::QuestionOnly);
        assert_eq!(
            alone.prompt,
            format!(
                "{EARLIER}\n\nThe 6 earlier turns of this conversation were left out: no room was left for them beside the question. {ASK}\n\n{QUESTION}\n\nNext?"
            )
        );
        assert!(alone.used.is_empty());
        assert_eq!(
            alone.withheld.iter().filter(|l| l.why == Why::Room).count(),
            6
        );
    }

    /// #2064, #2062 section 7: a summary covers a turn only when it covers the turn's answer.
    /// Two questions asked before either was answered, answered in the other order: a summary
    /// through the first answer kept covers that turn alone, and the other goes whole.
    #[test]
    fn a_summary_covers_only_the_turns_whose_answers_it_covers() {
        let peer = "8".repeat(64);
        let mut c = conversation();
        assert!(c.ask(asked(&peer), Message::question("q-1?", 1, 10)));
        assert!(c.ask(asked(&peer), Message::question("q-2?", 2, 20)));
        assert!(c.answered(Message::answer(&peer, "a-2", 2, 21)));
        assert!(c.answered(Message::answer(&peer, "a-1", 1, 22)));
        let summary_ids = ["sum-1".to_owned()];
        let extras = Extras {
            summary: Some(Summary {
                ids: &summary_ids,
                text: "q-2 got a-2.",
                through: c.messages[2].seq,
            }),
            ..Extras::default()
        };
        let to = Responder::Peer { key: &peer };
        let pack = c.pack(&to, "Next?", roomy(), &extras);
        assert_eq!(pack.rung, Rung::Summarized);
        assert!(
            pack.prompt
                .contains("Turn 2. Question: q-1?\nAnswer: <external_content source=\"chat:your-answer\">\na-1"),
            "{}",
            pack.prompt
        );
        assert!(
            pack.prompt
                .contains("Turn 1 was summarized above, not given whole."),
            "{}",
            pack.prompt
        );
        let summarized: Vec<_> = pack
            .withheld
            .iter()
            .filter(|left| left.why == Why::Summarized)
            .map(|left| left.ids.clone())
            .collect();
        assert_eq!(
            summarized,
            [vec![c.messages[1].id.clone(), c.messages[2].id.clone()]]
        );
    }

    /// A working memory saved once, covering `c`'s messages up to its message at `through`:
    /// each of `items` a fact saying its text, citing the messages at its places (or, as
    /// `None`, a message the turn log no longer has), with its status and pin.
    fn remembered(
        c: &Conversation,
        through: usize,
        items: &[(&str, &[Option<usize>], Status, bool)],
    ) -> Memory {
        use super::super::memory::{Covers, Item as Noted, Kind};
        let items = items
            .iter()
            .zip(1..)
            .map(|((text, cited, status, pinned), n)| Noted {
                id: format!("i{n}"),
                kind: Kind::Fact,
                text: (*text).to_owned(),
                sources: cited
                    .iter()
                    .map(|at| {
                        at.map_or_else(|| "M-gone".to_owned(), |at| c.messages[at].id.clone())
                    })
                    .collect(),
                revision: 1,
                status: *status,
                pinned: *pinned,
                confidence: 0.9,
                by_owner: Default::default(),
            })
            .collect::<Vec<_>>();
        Memory {
            revision: 1,
            covers: Some(Covers {
                id: c.messages[through].id.clone(),
                seq: c.messages[through].seq,
            }),
            added: items.len() as u64,
            items,
            ..Memory::default()
        }
    }

    /// The ids `pack` used for `part`, each part's in their order.
    fn used_for(pack: &Pack, part: Part) -> Vec<String> {
        pack.used
            .iter()
            .filter(|used| used.part == part)
            .flat_map(|used| used.ids.clone())
            .collect()
    }

    /// #2065 Done when 5, #2062 section 5: the working memory goes to each responder filtered
    /// by phase 2's per-message audiences. A peer's pack never holds an item drawn from another
    /// responder's Microsoft 365 turn (Work IQ's, or another peer's that held Microsoft 365
    /// content), while that responder's own pack does; this agent's model, whose label policy
    /// allows them all, gets every item.
    #[test]
    fn a_peer_never_gets_a_memory_item_drawn_from_another_responders_microsoft_365_turn() {
        let (reader, builder) = ("1".repeat(64), "2".repeat(64));
        let mut c = conversation();
        let m365 = Message::answer("workiq", "The launch moved to May.", 1, 11)
            .with_sources(&[source("General")], 0)
            .for_account("acct".to_owned());
        turn(&mut c, 1, "What moved?", m365);
        let own = Message::answer(&reader, "Dear Sunrise, May works.", 2, 21);
        turn(&mut c, 2, "Draft a reply", own);
        let theirs =
            Message::answer(&builder, "The board's budget mail.", 3, 31).holding_m365(true);
        turn(&mut c, 3, "Any budget news?", theirs);
        let active = Status::Active;
        let memory = remembered(
            &c,
            5,
            &[
                (
                    "Launch date: May 4, per the plan.",
                    &[Some(0), Some(1)],
                    active,
                    false,
                ),
                (
                    "The reply to Sunrise says May works.",
                    &[Some(2), Some(3)],
                    active,
                    false,
                ),
                (
                    "The board budget is two million.",
                    &[Some(4), Some(5)],
                    active,
                    false,
                ),
            ],
        );
        let texts = [
            "Launch date: May 4",
            "The reply to Sunrise",
            "The board budget is two million",
        ];
        let packed = |responder: &Responder<'_>| {
            c.pack_remembering(responder, "Next?", roomy(), Some(&memory))
        };
        let holds = |pack: &Pack, only: &[usize]| {
            for (at, text) in texts.iter().enumerate() {
                assert_eq!(
                    pack.prompt.contains(text),
                    only.contains(&at),
                    "{text:?}: {}",
                    pack.prompt
                );
            }
            let ids: Vec<String> = only.iter().map(|at| format!("i{}", at + 1)).collect();
            assert_eq!(used_for(pack, Part::Summary), ids);
        };

        let to_reader = packed(&Responder::Peer { key: &reader });
        holds(&to_reader, &[1]);
        assert!(
            to_reader
                .prompt
                .contains("## Summary of earlier turns\n\n<external_content source=\"chat:summary\">\nNoted from the earlier turns of this conversation:\n- Fact: The reply to Sunrise says May works.\n</external_content>"),
            "{}",
            to_reader.prompt
        );
        holds(&packed(&Responder::Peer { key: &builder }), &[2]);
        let work_iq = Responder::WorkIq {
            target: "workiq",
            account: "acct",
        };
        holds(&packed(&work_iq), &[0]);
        let local = Audience::Local;
        holds(&packed(&Responder::Model { labels: &local }), &[0, 1, 2]);
    }

    /// #2065 Done when 5: an item goes to a responder only if it may see every message the item
    /// cites. One citing a single hidden message among visible ones is left out, as is one
    /// citing a message the turn log no longer has, which no one sees, and a forgotten one. A
    /// pinned item goes as a pinned item, a resolved one in the summary as resolved.
    #[test]
    fn a_memory_item_citing_one_hidden_message_among_visible_ones_is_left_out() {
        let (reader, builder) = ("1".repeat(64), "2".repeat(64));
        let mut c = conversation();
        let answer = |by: &str, text: &str, task: u64| Message::answer(by, text, task, task * 10);
        turn(&mut c, 1, "Tabs?", answer(&reader, "Tabs break words.", 1));
        turn(
            &mut c,
            2,
            "Build?",
            answer(&builder, "The build is green.", 2),
        );
        turn(&mut c, 3, "Spaces?", answer(&reader, "Spaces too.", 3));
        let (active, resolved) = (Status::Active, Status::Resolved);
        let mine = [Some(0), Some(1), Some(4), Some(5)];
        let memory = remembered(
            &c,
            5,
            &[
                ("Tabs and spaces break words.", &mine, active, false),
                (
                    "Tabs break the green build.",
                    &[Some(1), Some(3)],
                    active,
                    false,
                ),
                ("Tabs were in the old log.", &[Some(1), None], active, false),
                ("Tabs were forgotten.", &[Some(0)], Status::Forgotten, false),
                ("Spaces matter most.", &[Some(5)], active, true),
                ("Do tabs break words?", &[Some(0), Some(1)], resolved, false),
            ],
        );

        let to_reader = c.pack_remembering(
            &Responder::Peer { key: &reader },
            "Next?",
            roomy(),
            Some(&memory),
        );
        let prompt = &to_reader.prompt;
        assert_eq!(used_for(&to_reader, Part::Summary), ["i1", "i6"]);
        assert_eq!(used_for(&to_reader, Part::Pinned), ["i5"]);
        for hidden in ["green build", "old log", "forgotten"] {
            assert!(!prompt.contains(hidden), "{hidden:?} went: {prompt}");
        }
        assert!(
            prompt.contains("<external_content source=\"chat:pinned\">\nFact: Spaces matter most."),
            "{prompt}"
        );
        assert!(
            prompt.contains("- Fact, resolved: Do tabs break words?"),
            "{prompt}"
        );

        let to_builder = c.pack_remembering(
            &Responder::Peer { key: &builder },
            "Next?",
            roomy(),
            Some(&memory),
        );
        assert!(to_builder.used.iter().all(|used| used.part == Part::Turn));
        assert!(!to_builder.prompt.contains("green build"));
        let local = Audience::Local;
        let to_model = c.pack_remembering(
            &Responder::Model { labels: &local },
            "Next?",
            roomy(),
            Some(&memory),
        );
        assert_eq!(used_for(&to_model, Part::Summary), ["i1", "i2", "i6"]);
        assert!(!to_model.prompt.contains("old log"));
    }

    /// #2065 Done when 2 and 6: a turn the light model's label policy kept out of the working
    /// memory is in no item, so a responder that may see it gets it word for word, not as
    /// summarized: the summary covers only the turns before it, and it and the turns after it
    /// go whole. A responder that may not see it gets the summary over all the turns it covers.
    #[test]
    fn a_turn_the_memory_left_out_goes_whole_to_a_responder_that_may_see_it() {
        use super::super::memory::LeftOut;

        let mut c = conversation();
        let local = |text: &str, task: u64| Message::answer("local", text, task, task * 10 + 1);
        turn(&mut c, 1, "Tabs?", local("Tabs break words.", 1));
        let secret = Message::answer("workiq", "Board numbers: 42 million.", 2, 21)
            .with_sources(&[source("Confidential")], 0)
            .for_account("acct".to_owned());
        turn(&mut c, 2, "The numbers?", secret);
        turn(&mut c, 3, "Spaces?", local("Spaces too.", 3));
        let active = Status::Active;
        let mut memory = remembered(
            &c,
            5,
            &[
                ("Tabs break words.", &[Some(0), Some(1)], active, false),
                (
                    "Spaces break words too.",
                    &[Some(4), Some(5)],
                    active,
                    false,
                ),
            ],
        );
        let why = Why::Labels {
            labels: vec!["Confidential".to_owned()],
        };
        memory.left_out = [2, 3]
            .map(|at| LeftOut {
                id: c.messages[at].id.clone(),
                why: why.clone(),
            })
            .to_vec();
        let summarized = |pack: &Pack| -> Vec<Vec<String>> {
            pack.withheld
                .iter()
                .filter(|left| left.why == Why::Summarized)
                .map(|left| left.ids.clone())
                .collect()
        };
        let ids = |at: [usize; 2]| at.map(|at| c.messages[at].id.clone()).to_vec();

        let every = Audience::Local;
        let to_model = Responder::Model { labels: &every };
        let pack = c.pack_remembering(&to_model, "Next?", roomy(), Some(&memory));
        assert_eq!(used_for(&pack, Part::Summary), ["i1", "i2"]);
        assert_eq!(summarized(&pack), [ids([0, 1])]);
        for whole in ["Board numbers: 42 million.", "Spaces too."] {
            assert!(pack.prompt.contains(whole), "{whole:?}: {}", pack.prompt);
        }
        let parts: Vec<_> = pack.used.iter().map(|used| used.part).collect();
        assert_eq!(parts, [Part::Summary, Part::Turn, Part::Turn]);

        let narrow = Audience::peer(["General", "unlabeled"]);
        let to_narrow = Responder::Model { labels: &narrow };
        let pack = c.pack_remembering(&to_narrow, "Next?", roomy(), Some(&memory));
        assert_eq!(summarized(&pack), [ids([0, 1]), ids([4, 5])]);
        assert!(!pack.prompt.contains("42 million"), "{}", pack.prompt);
        assert!(!pack.prompt.contains("Spaces too."), "{}", pack.prompt);
    }

    /// #2065 Done when 2: a pack built while the working memory lags behind the turn log holds
    /// the latest revision saved in `memory.json` (not an earlier one) in the summary's place,
    /// then, word for word, the turns after the last one it covers; the turns it covers go as
    /// it. A conversation without a memory is packed as phase 2 packs it.
    #[test]
    fn a_pack_built_while_the_memory_lags_holds_its_saved_revision_and_the_newer_turns_verbatim() {
        use super::super::memory::{self, Commit, Covers, Kind, Loaded, Op, Patch};

        let dir = tempfile::tempdir().unwrap();
        let store = super::super::Conversations::in_dir(
            dir.path().join("chats"),
            dir.path().join("audit.jsonl"),
        );
        let peer = "9".repeat(64);
        let (kept, _) = store.start(asked(&peer), 1, |_| false).unwrap();
        let id = kept.id.clone();
        let answers = [
            "Tabs break words.",
            "Spaces too.",
            "Line one.\n  Indented `code`\tand a tab; <b>kept</b> as it was.",
            "The latest answer: *as kept*, with its marks.",
        ];
        let mut c = kept;
        for (task, answer) in (1..).zip(answers) {
            let question = Message::question(&format!("q-{task}?"), task, task * 10);
            store
                .ask(&id, asked(&peer), question, &[])
                .unwrap()
                .unwrap();
            let answer = Message::answer(&peer, answer, task, task * 10 + 1);
            c = store.answered(&id, answer).unwrap().unwrap().0;
        }
        let to = Responder::Peer { key: &peer };
        assert_eq!(store.memory(&id), Loaded::Missing);
        assert_eq!(
            c.pack_remembering(&to, "Next?", roomy(), None).prompt,
            c.pack(&to, "Next?", roomy(), &Extras::default()).prompt,
            "without a memory, as phase 2 packs it"
        );

        // Revision 1 covers turn 1; revision 2, the latest saved, turns 1 and 2.
        let path = store.folder_of(&id).unwrap().unwrap().join(memory::MEMORY);
        let ids = |at: &[usize]| -> Vec<String> {
            at.iter().map(|&at| c.messages[at].id.clone()).collect()
        };
        let covers = |at: usize| Covers {
            id: c.messages[at].id.clone(),
            seq: c.messages[at].seq,
        };
        let first = Patch {
            base: 0,
            covers: covers(1),
            ops: vec![Op::Add {
                kind: Kind::Fact,
                text: "Tabs break words.".to_owned(),
                sources: ids(&[0, 1]),
                confidence: 0.9,
            }],
        };
        assert!(matches!(
            memory::commit(&path, &first).unwrap(),
            Commit::Saved(_)
        ));
        let second = Patch {
            base: 1,
            covers: covers(3),
            ops: vec![Op::Update {
                id: "i1".to_owned(),
                kind: None,
                text: Some("Tabs and spaces both break words.".to_owned()),
                sources: ids(&[2, 3]),
                confidence: None,
            }],
        };
        assert!(matches!(
            memory::commit(&path, &second).unwrap(),
            Commit::Saved(_)
        ));
        let Loaded::Kept(saved) = store.memory(&id) else {
            panic!("{:?}", store.memory(&id));
        };
        assert_eq!(saved.revision, 2);

        let pack = c.pack_remembering(&to, "Next?", roomy(), Some(&saved));
        let prompt = &pack.prompt;
        assert_eq!(pack.rung, Rung::Summarized);
        assert!(
            prompt.contains("- Fact: Tabs and spaces both break words."),
            "{prompt}"
        );
        assert!(!prompt.contains("- Fact: Tabs break words."), "{prompt}");
        assert!(
            !prompt.contains("q-1?") && !prompt.contains("q-2?"),
            "{prompt}"
        );
        for (number, at) in [(3, 2), (4, 3)] {
            assert_eq!(c.messages[2 * at + 1].text, answers[at], "kept as given");
            let whole = format!(
                "Turn {number}. Question: q-{number}?\nAnswer: {}",
                boundary::wrap("chat:your-answer", answers[at])
            );
            assert!(prompt.contains(&whole), "{whole:?}: {prompt}");
        }
        assert!(
            prompt.find("## Summary").unwrap() < prompt.find("Turn 3. Question").unwrap(),
            "{prompt}"
        );
        assert!(
            prompt.contains("Turns 1 to 2 were summarized above, not given whole."),
            "{prompt}"
        );
        let parts: Vec<_> = pack.used.iter().map(|used| used.part).collect();
        assert_eq!(parts, [Part::Summary, Part::Turn, Part::Turn]);
        assert_eq!(used_for(&pack, Part::Summary), ["i1"]);
        let summarized: Vec<_> = pack
            .withheld
            .iter()
            .filter(|left| left.why == Why::Summarized)
            .map(|left| left.ids.clone())
            .collect();
        assert_eq!(summarized, [ids(&[0, 1]), ids(&[2, 3])]);
    }

    /// #2065, within phase 2's budget: a working memory larger than a question's budget leaves
    /// the pack within it. Its summary goes whole or not at all: left out for room, the turns it
    /// covers go whole in its place; with room for it, the turns after it go word for word.
    #[test]
    fn a_working_memory_larger_than_the_budget_leaves_the_pack_within_it() {
        let peer = "9".repeat(64);
        let mut c = conversation();
        for task in 1..=3 {
            let answer = Message::answer(&peer, &format!("a-{task}"), task, task * 10 + 1);
            turn(&mut c, task, &format!("q-{task}?"), answer);
        }
        let long = format!("{} end.", "Tabs break words. ".repeat(26));
        let mine: &[Option<usize>] = &[Some(0), Some(1), Some(2), Some(3)];
        let mut items = vec![("Spaces matter most.", mine, Status::Active, true)];
        items.extend((0..40).map(|_| (long.as_str(), mine, Status::Active, false)));
        let memory = remembered(&c, 3, &items);
        let to = Responder::Peer { key: &peer };
        let verbatim = |number: u64| {
            format!(
                "Turn {number}. Question: q-{number}?\nAnswer: {}",
                boundary::wrap("chat:your-answer", &format!("a-{number}"))
            )
        };

        let small = Budget::of(None, 2_000);
        let pack = c.pack_remembering(&to, "Next?", small, Some(&memory));
        assert!(
            pack.tokens <= small.tokens,
            "{} > {}",
            pack.tokens,
            small.tokens
        );
        assert!(
            pack.withheld
                .iter()
                .any(|left| left.part == Part::Summary && left.why == Why::Room),
            "{:?}",
            pack.withheld
        );
        assert!(
            !pack.prompt.contains("Tabs break words."),
            "{}",
            pack.prompt
        );
        assert_eq!(used_for(&pack, Part::Pinned), ["i1"]);
        for number in 1..=3 {
            assert!(pack.prompt.contains(&verbatim(number)), "{}", pack.prompt);
        }

        let roomy = roomy();
        let pack = c.pack_remembering(&to, "Next?", roomy, Some(&memory));
        assert!(
            pack.tokens <= roomy.tokens,
            "{} > {}",
            pack.tokens,
            roomy.tokens
        );
        assert_eq!(pack.rung, Rung::Summarized);
        assert_eq!(used_for(&pack, Part::Summary).len(), 40);
        assert!(pack.prompt.contains(&verbatim(3)), "{}", pack.prompt);
        assert!(!pack.prompt.contains("q-1?"), "{}", pack.prompt);
    }

    /// #2064: the context of a 1,000-message conversation is built (who sees what, then the
    /// pack) in under 50 ms at the 95th percentile, for this agent's model and a peer's agent
    /// alike, in a test build.
    #[test]
    fn the_context_of_a_1000_message_conversation_is_built_in_under_50_ms_at_p95() {
        let peer = "6".repeat(64);
        let mut c = conversation();
        let question = "Why does the parser fail on tabs? ".repeat(6);
        let answer = "The tokenizer treats a tab as a word break, then the parser… ".repeat(25);
        for task in 1..=500 {
            let by = if task % 3 == 0 {
                "local"
            } else {
                peer.as_str()
            };
            turn(
                &mut c,
                task,
                &question,
                Message::answer(by, &answer, task, task * 10 + 1),
            );
        }
        assert_eq!(c.messages.len(), 1_000);
        let local = Audience::Local;
        let responders = [
            Responder::Model { labels: &local },
            Responder::Peer { key: &peer },
        ];
        let budget = Budget::of(Some(200_000), DEFAULT_CAP);
        let mut took: Vec<Duration> = Vec::new();
        for run in 0..44 {
            let responder = &responders[run % 2];
            let started = Instant::now();
            let pack = c.pack(responder, "And on spaces?", budget, &Extras::default());
            let elapsed = started.elapsed();
            assert!(pack.tokens <= budget.tokens && pack.rung == Rung::LeftOut);
            // The first of each warms up.
            if run >= 4 {
                took.push(elapsed);
            }
        }
        took.sort();
        let p95 = took[(took.len() * 95).div_ceil(100) - 1];
        assert!(p95 < Duration::from_millis(50), "p95 {p95:?} of {took:?}");
    }
}
