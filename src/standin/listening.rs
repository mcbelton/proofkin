//! Where the stand-in listens (see docs/stand-in.md): for each group chat, meeting chat, team
//! and watched channel the owner lists, its [`Mode`] (off, when the owner is mentioned, or any
//! question to the group) and [`When`] it answers there (while the owner is away, or always);
//! what it does in the chats the owner hasn't listed ([`UnlistedChats`]); and the names besides
//! the owner's display name that count as mentioning them.
//!
//! In `standin.json` they are `chats`, `teams`, `unlisted_chats` and `mention_names`, and the
//! channels are `channels`, which `proofkin standin channel add|remove|list` change and show
//! too (see [`super::channels`]). Each setting left out has its default, which is how the
//! stand-in listened before these settings: 1:1 chats answered, group and meeting chats on
//! @mentions only, and each watched channel on @mentions, all while the owner is away (see
//! [`StandIn::listening_in_chat`] and [`StandIn::listening_in_channel`]). A channel added
//! before them has no mode, so it listens when the owner is mentioned.
//!
//! Each listed chat, team and channel also says what the stand-in answers there (see
//! [`Place`]): the topics it answers from ([`PlaceTopics`]: all of them, the default, or the
//! owner's pick), what it does with a question none of them covers ([`OffSubject`]: it stays
//! quiet where it answers any question to the group, and takes a message where it answers
//! when the owner is mentioned, unless the owner says otherwise), and the owner's brief for
//! the place, at most [`MAX_BRIEF_CHARS`] characters about who asks there and what. A channel
//! without its own topics or brief takes its team's. A topic removed from the stand-in leaves
//! the places that picked it, which note that it did (see [`StandIn::leave_places`]); a pick
//! left empty only takes messages, and never turns into all topics.
//!
//! Each listed chat, team and channel has a status too ([`PlaceStatus`]): in practice, the
//! stand-in reads and decides there as it would live, but posts nothing, and each answer it
//! would have posted waits for the owner to grade (see [`super::practice`]); live, it posts;
//! paused, it reads nothing there. A place listed from now on starts in practice; one listed
//! before statuses came has none in `standin.json`, and is live, so it keeps answering.

use std::collections::HashSet;

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::channels::{self, Channel, same_id};
use super::chats::ChatKind;
use super::confidence::Thresholds;
use super::reactions::Reactions;
use super::setup::Setup;
use super::writing::{Tone, ToneSet, checked_style};
use super::{StandIn, Topic};

/// The most mention names the owner may add.
pub const MAX_MENTION_NAMES: usize = 20;
/// The longest mention name, in characters.
pub const MAX_MENTION_NAME_CHARS: usize = 64;
/// The fewest characters a mention name has: a single letter would match too much.
pub const MIN_MENTION_NAME_CHARS: usize = 2;
/// The most chats, teams or channels one list may hold.
pub const MAX_LISTED: usize = 200;
/// The longest Teams chat ID accepted, in characters.
const MAX_CHAT_ID_CHARS: usize = 256;
/// The longest brief the owner may write for a place, in characters (not bytes).
pub const MAX_BRIEF_CHARS: usize = 1000;
/// How `standin.json` says a place answers from all of the stand-in's topics.
const ALL_TOPICS: &str = "all";

/// How the stand-in listens in a group chat, meeting chat, team or channel.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    /// It doesn't listen there.
    Off,
    /// It answers the messages that @mention the owner.
    #[default]
    Mentioned,
    /// It answers any question to the group.
    AnyQuestion,
}

impl Mode {
    /// The mode in words.
    pub fn describe(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Mentioned => "when you're mentioned",
            Self::AnyQuestion => "any question to the group",
        }
    }
}

/// When the stand-in answers where it listens.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum When {
    /// While the owner is away (see [`super::away`]).
    #[default]
    Away,
    /// Always, whether the owner is away or not.
    Always,
}

impl When {
    /// When, in words.
    pub fn describe(self) -> &'static str {
        match self {
            Self::Away => "while you're away",
            Self::Always => "always",
        }
    }
}

/// What the stand-in does in the chats the owner hasn't listed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum UnlistedChats {
    /// It answers 1:1 chats, and group and meeting chats when the owner is @mentioned.
    #[default]
    OneOnOneAndMentions,
    /// It answers 1:1 chats only.
    OneOnOne,
    /// It answers only in the chats the owner listed.
    Off,
}

impl UnlistedChats {
    /// The setting in words.
    pub fn describe(self) -> &'static str {
        match self {
            Self::OneOnOneAndMentions => {
                "1:1 chats answered, group and meeting chats when you're mentioned"
            }
            Self::OneOnOne => "1:1 chats answered, group and meeting chats off",
            Self::Off => "off: only the chats you listed",
        }
    }
}

/// The kind of a chat the owner lists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum ChatType {
    /// A group chat.
    #[default]
    Group,
    /// A meeting's chat.
    Meeting,
}

impl ChatType {
    /// The kind in words.
    pub fn describe(self) -> &'static str {
        match self {
            Self::Group => "group chat",
            Self::Meeting => "meeting chat",
        }
    }
}

/// How the stand-in listens in one place: its mode, and when it answers there.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Listen {
    pub mode: Mode,
    pub when: When,
}

impl Listen {
    /// It doesn't listen.
    pub const OFF: Self = Self {
        mode: Mode::Off,
        when: When::Away,
    };

    /// How it listens, in words: "off", or the mode and when, like "when you're mentioned,
    /// while you're away".
    pub fn describe(self) -> String {
        match self.mode {
            Mode::Off => Mode::Off.describe().to_owned(),
            mode => format!("{}, {}", mode.describe(), self.when.describe()),
        }
    }

    /// Whether it listens now, with the owner away if `away`: never when off; when set to
    /// `away`, only while they are.
    pub fn now(self, away: bool) -> bool {
        self.mode != Mode::Off && (away || self.when == When::Always)
    }

    /// Whether it answers there always, even while the owner isn't away.
    pub fn always(self) -> bool {
        self.mode != Mode::Off && self.when == When::Always
    }
}

/// Whether the stand-in practices, is live or is paused in a place the owner listed. In
/// `standin.json`, a place's `status`; left out, as in a place listed before statuses came,
/// live. A place the owner lists from now on starts in practice (see
/// [`StandIn::set_listened_chats`] and [`StandIn::add_channel`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum PlaceStatus {
    /// It reads and decides there as it would live, but posts nothing: each answer it would
    /// have posted waits in the owner's queue as "Would have answered", for them to grade.
    Practice,
    /// It posts its replies there, while Teams replies are on.
    #[default]
    Live,
    /// It reads nothing there, and posts nothing, until the owner sets it to practice or live.
    Paused,
}

impl PlaceStatus {
    /// The status in words.
    pub fn describe(self) -> &'static str {
        match self {
            Self::Practice => "practice: posts nothing there; its answers wait for you to grade",
            Self::Live => "live",
            Self::Paused => "paused: reads nothing there",
        }
    }
}

/// How the stand-in listens in a place whose status is `status` and whose own setting is
/// `listen`: not at all while it is paused.
pub(super) fn listening_now(listen: Listen, status: Option<PlaceStatus>) -> Listen {
    if status == Some(PlaceStatus::Paused) {
        Listen::OFF
    } else {
        listen
    }
}

/// The status of a place newly listed with `given`, or listed already with `old` (none when it
/// is new): the one given, else the one it had (none, as before statuses came, stays live),
/// else practice.
pub(super) fn status_kept(
    given: Option<PlaceStatus>,
    old: Option<Option<PlaceStatus>>,
) -> Option<PlaceStatus> {
    match (given, old) {
        (Some(status), _) => Some(status),
        (None, Some(old)) => old,
        (None, None) => Some(PlaceStatus::Practice),
    }
}

/// Whether `value` is its type's default, which `standin.json` leaves out.
pub(super) fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// The topics the stand-in answers from in a place the owner listed: all of its topics, or
/// those the owner picked. In `standin.json`, a place's `topics` is `"all"` or a list of topic
/// names; left out, it is all of them, or for a channel, its team's (see
/// [`StandIn::place_in_channel`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum PlaceTopics {
    /// Every topic the stand-in has, as before these settings.
    #[default]
    All,
    /// Only the topics named. A topic removed from the stand-in leaves the pick (see
    /// [`StandIn::leave_places`]): a pick with none left only takes messages, and never turns
    /// into all topics.
    Picked(Vec<String>),
}

impl PlaceTopics {
    /// The topics in words: "all topics", "onboarding, payments-release" or "no topic".
    pub fn describe(&self) -> String {
        match self {
            Self::All => "all topics".to_owned(),
            Self::Picked(names) if names.is_empty() => "no topic".to_owned(),
            Self::Picked(names) => names.join(", "),
        }
    }
}

impl Serialize for PlaceTopics {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        match self {
            Self::All => serializer.serialize_str(ALL_TOPICS),
            Self::Picked(names) => names.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for PlaceTopics {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Given {
            Word(String),
            Names(Vec<String>),
        }
        match Given::deserialize(deserializer)? {
            Given::Word(word) if word.trim().eq_ignore_ascii_case(ALL_TOPICS) => Ok(Self::All),
            Given::Word(word) => Err(serde::de::Error::custom(format!(
                "a place's topics are \"{ALL_TOPICS}\" or a list of topic names, not {word:?}"
            ))),
            Given::Names(names) => Ok(Self::Picked(names)),
        }
    }
}

/// What the stand-in does with a question off the subject of the place it was asked in: one
/// that none of the topics it answers from there covers (see [`PlaceTopics`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum OffSubject {
    /// It stays quiet: the question is logged, but isn't queued and gets no reply. A question
    /// that mentions the owner is never dropped silently: it is taken as a message.
    StayQuiet,
    /// It takes a message, as for any question no topic covers.
    TakeMessage,
}

impl OffSubject {
    /// What it does where it listens in `mode`, unless the owner says otherwise: where it
    /// answers any question to the group, it stays quiet; where it answers when the owner is
    /// mentioned, it takes a message, as before these settings.
    pub fn default_for(mode: Mode) -> Self {
        match mode {
            Mode::AnyQuestion => Self::StayQuiet,
            Mode::Off | Mode::Mentioned => Self::TakeMessage,
        }
    }

    /// What it does, in words.
    pub fn describe(self) -> &'static str {
        match self {
            Self::StayQuiet => "stay quiet",
            Self::TakeMessage => "take a message",
        }
    }
}

/// How the stand-in answers where a question was asked (see [`StandIn::place_in_chat`] and
/// [`StandIn::place_in_channel`]). In a place the owner listed, it answers only from the
/// place's topics, does what the place says with a question none of them covers, and gives
/// the model the owner's brief for the place, under the fixed rules. Anywhere else (a 1:1
/// chat, a chat not listed, a peer's or an agent's question, `proofkin standin ask`), it
/// answers as before these settings: from every topic, taking a message for a question none
/// covers, without a brief.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Place {
    /// The place in words, like `the group chat "Design review"`, as the reasons name it; none
    /// anywhere the owner didn't list. Never given to the model: a chat's name is what its
    /// members made it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The topics it answers from there: all of them, or the place's pick of those the
    /// stand-in still has.
    pub topics: PlaceTopics,
    /// What it does with a question none of them covers.
    pub off_subject: OffSubject,
    /// The owner's brief for the place, about who asks there and what; empty without one.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub brief: String,
    /// Whether the question there mentions the owner: a Teams @mention of them, or one of the
    /// names that mention them. Off the place's subject, such a question is never dropped
    /// silently: it is taken as a message.
    pub mentioned: bool,
    /// The thresholds the owner set for the place (see [`super::confidence::Applied`]): where
    /// the topic sets them too, the higher of each applies.
    #[serde(skip_serializing_if = "Thresholds::is_unset")]
    pub thresholds: Thresholds,
    /// The tone the owner set for the replies there, with their style note (a channel without
    /// its own: its team's): it wins over the topic's (see [`super::writing::AppliedTone`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tone: Option<ToneSet>,
    /// What the stand-in does there with the reaction it picks for a question that mentions
    /// the owner (a channel without its own setting: its team's); off anywhere not listed.
    #[serde(skip_serializing_if = "is_default")]
    pub reactions: Reactions,
    /// Whether it practices there, is live or is paused (see [`PlaceStatus`]); live anywhere
    /// the owner didn't list.
    #[serde(skip_serializing_if = "is_default")]
    pub status: PlaceStatus,
    /// The place the owner listed, by its IDs; none anywhere they didn't list.
    #[serde(skip)]
    pub listed: Option<Listed>,
}

impl Default for Place {
    /// Anywhere the owner didn't list: every topic, taking a message off them, no brief, no
    /// tone of its own, no reactions, and live.
    fn default() -> Self {
        Self {
            name: None,
            topics: PlaceTopics::All,
            off_subject: OffSubject::TakeMessage,
            brief: String::new(),
            mentioned: false,
            thresholds: Thresholds::default(),
            tone: None,
            reactions: Reactions::Off,
            status: PlaceStatus::Live,
            listed: None,
        }
    }
}

impl Place {
    /// What the stand-in does with the question there when none of the place's topics covers
    /// it: what the place says, but it takes a message for a question that mentions the owner,
    /// and anywhere the owner didn't list, as before these settings.
    pub fn off_subject_now(&self) -> OffSubject {
        if self.mentioned || self.name.is_none() {
            OffSubject::TakeMessage
        } else {
            self.off_subject
        }
    }

    /// The place as Try it shows it: its name, the topics it answers from, what it does off
    /// them and whether it has a brief, like `the group chat "Design review": answers from
    /// onboarding; off-subject questions: stay quiet; with a brief`.
    pub fn describe(&self) -> String {
        let name = self.name.as_deref().unwrap_or("anywhere you didn't list");
        let mut text = format!(
            "{name}: answers from {}; off-subject questions: {}",
            self.topics.describe(),
            self.off_subject.describe()
        );
        if !self.brief.is_empty() {
            text.push_str("; with a brief");
        }
        if !self.thresholds.is_unset() {
            text.push_str(&format!("; {}", self.thresholds.describe()));
        }
        if let Some(tone) = &self.tone {
            text.push_str(&format!("; tone {}", tone.describe()));
        }
        if self.reactions != Reactions::Off {
            text.push_str(&format!("; reactions: {}", self.reactions.describe()));
        }
        text
    }
}

/// A place the owner listed, by its IDs, as Try it names one (see [`StandIn::listed_place`])
/// and a practice answer keeps where it was asked (see [`super::practice`]): in JSON,
/// `{"chat": id}`, `{"team": id}` or `{"channel": {"team": id, "channel": id}}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Listed {
    /// A group or meeting chat of `chats`, by its ID.
    Chat(String),
    /// A team of `teams`, by its ID: its channels but those listed on their own.
    Team(String),
    /// A channel of `channels`, by its team's ID and its own.
    Channel { team: String, channel: String },
}

/// A place the owner listed, each by its name (whatever its case) or its ID, as `proofkin
/// standin place set` names one (see [`StandIn::set_place_writes`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Named {
    /// A group or meeting chat of `chats`.
    Chat(String),
    /// A team of `teams`.
    Team(String),
    /// A channel of `channels`, by its team and itself.
    Channel { team: String, channel: String },
}

/// How `proofkin standin place set` changes the way the stand-in writes its replies in a
/// place, reacts there, and whether it practices, is live or is paused there (see
/// [`StandIn::set_place_writes`]): each setting given changes, `Some(None)` going back to
/// none of its own; the style note empty for none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WritesChange {
    pub tone: Option<Option<Tone>>,
    pub style: Option<String>,
    pub reactions: Option<Option<Reactions>>,
    pub status: Option<PlaceStatus>,
}

impl WritesChange {
    /// Whether it changes nothing.
    pub fn is_empty(&self) -> bool {
        self.tone.is_none()
            && self.style.is_none()
            && self.reactions.is_none()
            && self.status.is_none()
    }

    /// Changes `tone`, `style`, `reactions` and `status`, a place's, as it says.
    fn apply(
        &self,
        tone: &mut Option<Tone>,
        style: &mut String,
        reactions: &mut Option<Reactions>,
        status: &mut Option<PlaceStatus>,
    ) {
        if let Some(changed) = self.tone {
            *tone = changed;
        }
        if let Some(changed) = &self.style {
            style.clone_from(changed);
        }
        if let Some(changed) = self.reactions {
            *reactions = changed;
        }
        if let Some(changed) = self.status {
            *status = Some(changed);
        }
    }
}

/// The one place of `places` that `given` names, by its name or its ID, as `names` says, of
/// the kind `what` ("chat" or "team"). Refused when the owner listed none of that name, or
/// more than one, listing their IDs.
fn named_one<T>(
    places: &[T],
    given: &str,
    what: &str,
    names: impl Fn(&T, &str) -> bool,
    id: impl Fn(&T) -> String,
) -> Result<usize> {
    let found: Vec<usize> = places
        .iter()
        .enumerate()
        .filter(|(_, place)| names(place, given))
        .map(|(index, _)| index)
        .collect();
    match found.as_slice() {
        [index] => Ok(*index),
        [] => bail!(
            "you haven't listed a {what} {given:?} where the stand-in listens (see proofkin \
             standin place list)"
        ),
        many => {
            let ids: Vec<String> = many.iter().map(|&index| id(&places[index])).collect();
            bail!(
                "{} of the {what}s you listed are named {given:?}: give the ID of the one you \
                 mean ({})",
                many.len(),
                ids.join(", ")
            )
        }
    }
}

/// `text`, a place's brief, trimmed, with its line breaks as `\n`, once it has at most
/// [`MAX_BRIEF_CHARS`] characters (counted as characters, not bytes) and no control
/// characters but line breaks and tabs.
pub fn checked_brief(text: &str) -> Result<String> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let text = text.trim();
    ensure!(
        !text
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t'),
        "a brief is text, without control characters"
    );
    let chars = text.chars().count();
    ensure!(
        chars <= MAX_BRIEF_CHARS,
        "a brief has at most {MAX_BRIEF_CHARS} characters, not {chars}"
    );
    Ok(text.to_owned())
}

/// What `show` says of a place's topics, what it does with a question off them and its brief,
/// besides how it listens there (`mode`), unless they are the defaults; and the topics removed
/// from the stand-in that left its pick (`removed`).
pub(super) fn answers_shown(
    topics: Option<&PlaceTopics>,
    off_subject: Option<OffSubject>,
    mode: Mode,
    brief: &str,
    removed: &[String],
) -> Vec<String> {
    let mut shown = Vec::new();
    if let Some(topics) = topics {
        let mut text = match topics {
            PlaceTopics::Picked(names) if names.is_empty() => {
                "answers from no topic, so it only takes messages".to_owned()
            }
            topics => format!("answers from {}", topics.describe()),
        };
        if !removed.is_empty() {
            let (they, were) = if removed.len() == 1 {
                ("it", "was")
            } else {
                ("they", "were")
            };
            text.push_str(&format!(
                " ({} left it when {they} {were} removed from the stand-in)",
                and_list(removed)
            ));
        }
        shown.push(text);
    }
    if let Some(off_subject) = off_subject.filter(|&off| off != OffSubject::default_for(mode)) {
        shown.push(format!("off-subject questions: {}", off_subject.describe()));
    }
    if !brief.trim().is_empty() {
        shown.push("with a brief".to_owned());
    }
    shown
}

/// `names` in words: "a", "a and b", "a, b and c".
fn and_list(names: &[String]) -> String {
    match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => names.join(""),
    }
}

/// What `show` says of how the stand-in writes its replies in a place and reacts there:
/// its tone and style note, and its reactions, unless they are the defaults.
pub(super) fn writes_shown(
    tone: Option<Tone>,
    style: &str,
    reactions: Option<Reactions>,
) -> Vec<String> {
    let mut shown = Vec::new();
    if let Some(set) = ToneSet::of(tone, Some(style)) {
        shown.push(format!("tone {}", set.describe()));
    }
    if let Some(reactions) = reactions.filter(|&reactions| reactions != Reactions::Off) {
        shown.push(format!("reactions: {}", reactions.describe()));
    }
    shown
}

/// The topics a place's pick `topics` no longer names of those that left it when they were
/// removed from the stand-in (`removed`): none once it answers from all topics again (or for
/// a channel, its team's).
pub(super) fn still_removed(removed: &[String], topics: Option<&PlaceTopics>) -> Vec<String> {
    let Some(PlaceTopics::Picked(names)) = topics else {
        return Vec::new();
    };
    removed
        .iter()
        .filter(|old| !names.iter().any(|name| name.eq_ignore_ascii_case(old)))
        .cloned()
        .collect()
}

/// A group or meeting chat the owner listed, as in `standin.json`: its ID, its name as Teams
/// showed it, its kind, and how the stand-in listens there.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListenedChat {
    /// The chat's ID, like 19:...@thread.v2.
    pub id: String,
    /// The chat's name: its topic, or its members.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default)]
    pub kind: ChatType,
    #[serde(default, skip_serializing_if = "is_default")]
    pub mode: Mode,
    #[serde(default, skip_serializing_if = "is_default")]
    pub when: When,
    /// The topics it answers from there; left out, all of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topics: Option<PlaceTopics>,
    /// What it does there with a question none of them covers; left out, the default for its
    /// mode (see [`OffSubject::default_for`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub off_subject: Option<OffSubject>,
    /// The owner's brief for the chat (see [`checked_brief`]); empty without one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub brief: String,
    /// The topics its pick named that left it when they were removed from the stand-in.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_topics: Vec<String>,
    /// The score from which an answer there is posted (see
    /// [`super::confidence::Applied`]); none: the topic's, or the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_at: Option<u8>,
    /// The score from which an answer there waits as a draft for the owner; none: the
    /// topic's, or the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_at: Option<u8>,
    /// The tone the stand-in writes its replies there in (see [`Tone`]); none: the topic's,
    /// or professional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<Tone>,
    /// The owner's style note for the replies there (see [`checked_style`]); empty without
    /// one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub style: String,
    /// What the stand-in does there with the reaction it picks for a question that mentions
    /// the owner (see [`Reactions`]); none: off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reactions: Option<Reactions>,
    /// Whether it practices, is live or is paused there (see [`PlaceStatus`]); none, as in a
    /// chat listed before statuses came: live.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<PlaceStatus>,
    /// The progress of setting up answering there, once the owner opened it (see
    /// [`super::setup`]); the tabs keep it when they save the chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup: Option<Setup>,
    /// Fields this version doesn't know, kept as they are.
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

impl ListenedChat {
    /// How the stand-in listens in the chat.
    pub fn listen(&self) -> Listen {
        Listen {
            mode: self.mode,
            when: self.when,
        }
    }

    /// How the stand-in listens in the chat now: not at all while it is paused there.
    pub fn listening(&self) -> Listen {
        listening_now(self.listen(), self.status)
    }

    /// Whether it practices, is live or is paused in the chat.
    pub fn status(&self) -> PlaceStatus {
        self.status.unwrap_or_default()
    }

    /// The chat with its ID trimmed, its name kept on one line and its brief, thresholds and
    /// style note checked (see [`checked_brief`], [`checked_thresholds`] and
    /// [`checked_style`]), once its ID can be a Teams chat's; else the field that is wrong
    /// (`id`, `brief`, `post_at`, `draft_at` or `style`) and why. Its topics, if all of them,
    /// are left out, as by default.
    pub fn checked(mut self) -> Result<Self, (&'static str, anyhow::Error)> {
        self.id = self.id.trim().to_owned();
        chat_id(&self.id).map_err(|e| ("id", e))?;
        self.name = channels::clean(&self.name);
        self.brief = checked_brief(&self.brief).map_err(|e| ("brief", e))?;
        checked_thresholds(self.post_at, self.draft_at)?;
        self.style = checked_style(&self.style).map_err(|e| ("style", e))?;
        if self.topics == Some(PlaceTopics::All) {
            self.topics = None;
        }
        Ok(self)
    }

    /// The chat as `show` gives it: "Design review (group chat): any question to the group,
    /// always", then what it answers from there, its tone and its reactions, unless they are
    /// the defaults (see [`answers_shown`] and [`writes_shown`]).
    pub fn describe(&self) -> String {
        let name = if self.name.is_empty() {
            &self.id
        } else {
            &self.name
        };
        let mut shown = vec![self.listen().describe()];
        shown.extend(answers_shown(
            self.topics.as_ref(),
            self.off_subject,
            self.mode,
            &self.brief,
            &self.removed_topics,
        ));
        shown.extend(writes_shown(self.tone, &self.style, self.reactions));
        format!("{} ({}): {}", name, self.kind.describe(), shown.join("; "))
    }

    /// The chat in words, as the reasons name it: `the group chat "Design review"`.
    fn named(&self) -> String {
        let name = if self.name.is_empty() {
            &self.id
        } else {
            &self.name
        };
        format!("the {} \"{name}\"", self.kind.describe())
    }
}

/// A team the owner listed, as in `standin.json`: its ID, its name as Teams showed it, and how
/// the stand-in listens in its channels, but those listed on their own.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListenedTeam {
    /// The team's ID.
    pub id: String,
    /// The team's name.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "is_default")]
    pub mode: Mode,
    #[serde(default, skip_serializing_if = "is_default")]
    pub when: When,
    /// The topics it answers from in the team's channels, and in those listed on their own
    /// without topics of their own; left out, all of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topics: Option<PlaceTopics>,
    /// What it does in the team's channels with a question none of them covers; left out,
    /// the default for its mode (see [`OffSubject::default_for`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub off_subject: Option<OffSubject>,
    /// The owner's brief for the team's channels, and for those listed on their own without a
    /// brief of their own (see [`checked_brief`]); empty without one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub brief: String,
    /// The topics its pick named that left it when they were removed from the stand-in.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_topics: Vec<String>,
    /// The score from which an answer in the team's channels is posted, and in those listed
    /// on their own without one of their own; none: the topic's, or the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_at: Option<u8>,
    /// The score from which an answer there waits as a draft for the owner, as for
    /// `post_at`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_at: Option<u8>,
    /// The tone the stand-in writes its replies in, in the team's channels and in those
    /// listed on their own without a tone of their own (see [`Tone`]); none: the topic's, or
    /// professional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<Tone>,
    /// The owner's style note for the replies there, as for `tone`; empty without one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub style: String,
    /// What the stand-in does there with the reaction it picks for a question that mentions
    /// the owner, as for `tone` (see [`Reactions`]); none: off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reactions: Option<Reactions>,
    /// Whether it practices, is live or is paused in the team's channels but those listed on
    /// their own (see [`PlaceStatus`]); none, as in a team listed before statuses came: live.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<PlaceStatus>,
    /// The progress of setting up answering in the team's channels, once the owner opened it
    /// (see [`super::setup`]); the tabs keep it when they save the team.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup: Option<Setup>,
    /// Fields this version doesn't know, kept as they are.
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

impl ListenedTeam {
    /// How the stand-in listens in the team's channels.
    pub fn listen(&self) -> Listen {
        Listen {
            mode: self.mode,
            when: self.when,
        }
    }

    /// How the stand-in listens in the team's channels now: not at all while it is paused
    /// there.
    pub fn listening(&self) -> Listen {
        listening_now(self.listen(), self.status)
    }

    /// Whether it practices, is live or is paused in the team's channels.
    pub fn status(&self) -> PlaceStatus {
        self.status.unwrap_or_default()
    }

    /// The team with its ID trimmed, its name kept on one line and its brief, thresholds and
    /// style note checked (see [`checked_brief`], [`checked_thresholds`] and
    /// [`checked_style`]), once its ID can be a team's; else the field that is wrong (`id`,
    /// `brief`, `post_at`, `draft_at` or `style`) and why. Its topics, if all of them, are
    /// left out, as by default.
    pub fn checked(mut self) -> Result<Self, (&'static str, anyhow::Error)> {
        self.id = self.id.trim().to_owned();
        if !channels::team_id_ok(&self.id) {
            return Err(("id", not_a_team_id(&self.id)));
        }
        self.name = channels::clean(&self.name);
        self.brief = checked_brief(&self.brief).map_err(|e| ("brief", e))?;
        checked_thresholds(self.post_at, self.draft_at)?;
        self.style = checked_style(&self.style).map_err(|e| ("style", e))?;
        if self.topics == Some(PlaceTopics::All) {
            self.topics = None;
        }
        Ok(self)
    }

    /// The team as `show` gives it: "Payments: when you're mentioned, while you're away", then
    /// what it answers from there, its tone and its reactions, unless they are the defaults
    /// (see [`answers_shown`] and [`writes_shown`]).
    pub fn describe(&self) -> String {
        let name = if self.name.is_empty() {
            &self.id
        } else {
            &self.name
        };
        let mut shown = vec![self.listen().describe()];
        shown.extend(answers_shown(
            self.topics.as_ref(),
            self.off_subject,
            self.mode,
            &self.brief,
            &self.removed_topics,
        ));
        shown.extend(writes_shown(self.tone, &self.style, self.reactions));
        format!("{name}: {}", shown.join("; "))
    }

    /// The team in words, as the reasons name it: `the team "Payments"`.
    fn named(&self) -> String {
        let name = if self.name.is_empty() {
            &self.id
        } else {
            &self.name
        };
        format!("the team \"{name}\"")
    }
}

/// A channel the owner lists through the web UI, with its names kept on one line and its brief
/// and thresholds checked (see [`checked_brief`] and [`checked_thresholds`]), once it has both
/// IDs, each one a Teams ID, or (as one written by hand) neither, but both names; else the
/// field that is wrong and why. Its topics stay as given: all of them differs from none of its
/// own, which takes its team's.
pub fn checked_channel(mut channel: Channel) -> Result<Channel, (&'static str, anyhow::Error)> {
    checked_thresholds(channel.post_at, channel.draft_at)?;
    channel.team = channels::clean(&channel.team);
    channel.channel = channels::clean(&channel.channel);
    channel.team_id = trimmed(channel.team_id);
    channel.channel_id = trimmed(channel.channel_id);
    channel.brief = checked_brief(&channel.brief).map_err(|e| ("brief", e))?;
    channel.style = checked_style(&channel.style).map_err(|e| ("style", e))?;
    if let Some(id) = &channel.team_id
        && !channels::team_id_ok(id)
    {
        return Err(("team_id", not_a_team_id(id)));
    }
    if let Some(id) = &channel.channel_id
        && !channels::channel_id_ok(id)
    {
        let id = cut_id(id);
        let error = anyhow!("{id:?} isn't a channel's ID (like 19:...@thread.tacv2)");
        return Err(("channel_id", error));
    }
    match (&channel.team_id, &channel.channel_id) {
        (Some(_), None) => refuse("channel_id", "give the channel's ID with the team's"),
        (None, Some(_)) => refuse("team_id", "give the team's ID with the channel's"),
        (None, None) if channel.team.is_empty() => refuse("team", "give the team's ID or name"),
        (None, None) if channel.channel.is_empty() => {
            refuse("channel", "give the channel's ID or name")
        }
        _ => Ok(channel),
    }
}

/// Refuses a channel because of its field `field`, saying `why`.
fn refuse(field: &'static str, why: &str) -> Result<Channel, (&'static str, anyhow::Error)> {
    Err((field, anyhow!("{why}")))
}

/// How the stand-in writes its replies in a listed place and reacts there: the place's tone
/// with its style note, if it sets one, and its reactions.
struct Writes {
    tone: Option<ToneSet>,
    reactions: Reactions,
}

/// Fails, naming the field (`post_at` or `draft_at`), unless a place's thresholds are scores
/// up to 100 with draft-at not above post-at (see [`Thresholds::check`]).
pub fn checked_thresholds(
    post_at: Option<u8>,
    draft_at: Option<u8>,
) -> Result<(), (&'static str, anyhow::Error)> {
    Thresholds::checked(post_at, draft_at).map_err(|e| {
        let field = match post_at {
            Some(post_at) if post_at > 100 => "post_at",
            _ => "draft_at",
        };
        (field, e)
    })?;
    Ok(())
}

/// `id` trimmed, unless that leaves nothing.
fn trimmed(id: Option<String>) -> Option<String> {
    let id = id?.trim().to_owned();
    (!id.is_empty()).then_some(id)
}

/// Why `id` isn't a team's ID.
pub(super) fn not_a_team_id(id: &str) -> anyhow::Error {
    let like = "like 8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f";
    anyhow!("{:?} isn't a team's ID ({like})", cut_id(id))
}

/// Fails unless `id` can be a Teams chat's ID, like 19:...@thread.v2.
fn chat_id(id: &str) -> Result<()> {
    ensure!(
        chat_id_ok(id),
        "{:?} isn't a Teams chat's ID (like 19:...@thread.v2)",
        cut_id(id)
    );
    Ok(())
}

/// Whether `id` can be a Teams chat's ID, like 19:...@thread.v2.
pub(super) fn chat_id_ok(id: &str) -> bool {
    let allowed = |c: char| c.is_ascii_alphanumeric() || ":@._-=".contains(c);
    !id.is_empty()
        && id.chars().count() <= MAX_CHAT_ID_CHARS
        && !id.starts_with('.')
        && id.chars().all(allowed)
}

/// The start of `id`, as an error shows it.
pub(super) fn cut_id(id: &str) -> String {
    id.chars().take(60).collect()
}

/// Fails when `list` (of `what`s) holds more than [`MAX_LISTED`].
fn not_too_many<T>(list: &[T], what: &str) -> Result<()> {
    ensure!(
        list.len() <= MAX_LISTED,
        "list at most {MAX_LISTED} {what}, not {}",
        list.len()
    );
    Ok(())
}

impl StandIn {
    /// How the stand-in listens in the chat `chat` of kind `kind`: as the owner listed it,
    /// for a group or meeting chat (not at all while it is paused there), else as
    /// [`StandIn::unlisted_chats`] says: in a 1:1 chat, any message is a question to the owner;
    /// in a group or meeting chat, one that @mentions them. A watched channel isn't a chat:
    /// see [`StandIn::listening_in_channel`].
    pub fn listening_in_chat(&self, chat: &str, kind: ChatKind) -> Listen {
        let one_on_one = kind == ChatKind::OneOnOne;
        if !one_on_one && let Some(listed) = self.chats.iter().find(|c| same_id(&c.id, chat)) {
            return listed.listening();
        }
        let mode = match (self.unlisted_chats, one_on_one) {
            (UnlistedChats::Off, _) | (UnlistedChats::OneOnOne, false) => Mode::Off,
            (_, true) => Mode::AnyQuestion,
            (UnlistedChats::OneOnOneAndMentions, false) => Mode::Mentioned,
        };
        Listen {
            mode,
            when: When::Away,
        }
    }

    /// How the stand-in listens in the channel `channel` of the team `team` (their IDs): as
    /// the owner listed the channel, else as they listed its team, else not at all; not at all
    /// either where the place that decides is paused.
    pub fn listening_in_channel(&self, team: &str, channel: &str) -> Listen {
        if let Some(listed) = self.listed_channel(team, channel) {
            return listed.listening();
        }
        match self.teams.iter().find(|t| same_id(&t.id, team)) {
            Some(listed) => listed.listening(),
            None => Listen::OFF,
        }
    }

    /// The channel `channel` of the team `team` (their IDs), as the owner listed it, if they
    /// did.
    fn listed_channel(&self, team: &str, channel: &str) -> Option<&Channel> {
        self.channels.iter().find(|c| {
            c.team_id.as_deref().is_some_and(|id| same_id(id, team))
                && c.channel_id
                    .as_deref()
                    .is_some_and(|id| same_id(id, channel))
        })
    }

    /// How the stand-in answers in the chat `chat` of kind `kind` (see [`Place`]): as the
    /// owner listed it, for a group or meeting chat; else as before these settings, from
    /// every topic, taking a message for a question none covers.
    pub fn place_in_chat(&self, chat: &str, kind: ChatKind) -> Place {
        let listed = self.chats.iter().find(|c| same_id(&c.id, chat));
        match listed.filter(|_| kind != ChatKind::OneOnOne) {
            Some(listed) => self.place_of_chat(listed),
            None => Place::default(),
        }
    }

    /// How the stand-in answers in the channel `channel` of the team `team` (their IDs; see
    /// [`Place`]): as the owner listed the channel, with its team's topics and brief where it
    /// has none of its own; else as they listed its team; else as before these settings.
    pub fn place_in_channel(&self, team: &str, channel: &str) -> Place {
        let listed_team = self.teams.iter().find(|t| same_id(&t.id, team));
        match (self.listed_channel(team, channel), listed_team) {
            (Some(listed), team) => self.place_of_channel(listed, team),
            (None, Some(team)) => self.place_of_team(team),
            (None, None) => Place::default(),
        }
    }

    /// The place the owner listed that `listed` names (see [`Place`]), to try a question as if
    /// asked there (see [`StandIn::ask_in`]). Refused, saying so, when they haven't listed it.
    pub fn listed_place(&self, listed: &Listed) -> Result<Place> {
        let not_listed = |what: String| anyhow!("you haven't listed {what} where it listens");
        match listed {
            Listed::Chat(id) => {
                let chat = self.chats.iter().find(|c| same_id(&c.id, id));
                let chat = chat.ok_or_else(|| not_listed(format!("the chat {}", cut_id(id))))?;
                Ok(self.place_of_chat(chat))
            }
            Listed::Team(id) => {
                let team = self.teams.iter().find(|t| same_id(&t.id, id));
                let team = team.ok_or_else(|| not_listed(format!("the team {}", cut_id(id))))?;
                Ok(self.place_of_team(team))
            }
            Listed::Channel { team, channel } => {
                if self.listed_channel(team, channel).is_none() {
                    let what = format!(
                        "the channel {} of the team {}",
                        cut_id(channel),
                        cut_id(team)
                    );
                    return Err(not_listed(what));
                }
                Ok(self.place_in_channel(team, channel))
            }
        }
    }

    /// Sets the status of the place the owner listed that `listed` names to `status` (see
    /// [`PlaceStatus`]), keeping the rest of its settings. Refused, changing nothing, when they
    /// haven't listed it.
    pub fn set_place_status(&mut self, listed: &Listed, status: PlaceStatus) -> Result<()> {
        let kept = match listed {
            Listed::Chat(id) => self
                .chats
                .iter_mut()
                .find(|c| same_id(&c.id, id))
                .map(|chat| &mut chat.status),
            Listed::Team(id) => self
                .teams
                .iter_mut()
                .find(|t| same_id(&t.id, id))
                .map(|team| &mut team.status),
            Listed::Channel { team, channel } => self
                .channels
                .iter_mut()
                .find(|c| {
                    c.team_id.as_deref().is_some_and(|id| same_id(id, team))
                        && c.channel_id
                            .as_deref()
                            .is_some_and(|id| same_id(id, channel))
                })
                .map(|channel| &mut channel.status),
        };
        let kept = kept.ok_or_else(|| anyhow!("you haven't listed that place where it listens"))?;
        *kept = Some(status);
        Ok(())
    }

    /// The stand-in's topics it answers from in `place`, in the order they were added: all of
    /// them, or those of the place's pick.
    pub fn topics_in(&self, place: &Place) -> Vec<&Topic> {
        match &place.topics {
            PlaceTopics::All => self.topics.iter().collect(),
            PlaceTopics::Picked(names) => self
                .topics
                .iter()
                .filter(|topic| names.iter().any(|name| same_topic(name, &topic.name)))
                .collect(),
        }
    }

    /// The listed chat `chat`, as the stand-in answers there.
    fn place_of_chat(&self, chat: &ListenedChat) -> Place {
        let topics = chat.topics.as_ref();
        let thresholds = Thresholds {
            post_at: chat.post_at,
            draft_at: chat.draft_at,
        };
        let writes = Writes {
            tone: ToneSet::of(chat.tone, Some(&chat.style)),
            reactions: chat.reactions.unwrap_or_default(),
        };
        let place = self.place(
            chat.named(),
            chat.mode,
            topics,
            chat.off_subject,
            &chat.brief,
            thresholds,
            writes,
        );
        Place {
            status: chat.status(),
            listed: Some(Listed::Chat(chat.id.clone())),
            ..place
        }
    }

    /// The channels of the listed team `team` but those listed on their own, as the stand-in
    /// answers there.
    fn place_of_team(&self, team: &ListenedTeam) -> Place {
        let topics = team.topics.as_ref();
        let thresholds = Thresholds {
            post_at: team.post_at,
            draft_at: team.draft_at,
        };
        let writes = Writes {
            tone: ToneSet::of(team.tone, Some(&team.style)),
            reactions: team.reactions.unwrap_or_default(),
        };
        let place = self.place(
            team.named(),
            team.mode,
            topics,
            team.off_subject,
            &team.brief,
            thresholds,
            writes,
        );
        Place {
            status: team.status(),
            listed: Some(Listed::Team(team.id.clone())),
            ..place
        }
    }

    /// The listed channel `channel`, of the listed team `team` if its team is listed, as the
    /// stand-in answers there: with its own topics, brief, thresholds, tone and reactions, or
    /// else its team's, and its own status.
    fn place_of_channel(&self, channel: &Channel, team: Option<&ListenedTeam>) -> Place {
        let topics = channel
            .topics
            .as_ref()
            .or_else(|| team.and_then(|team| team.topics.as_ref()));
        let brief = match team {
            Some(team) if channel.brief.trim().is_empty() => &team.brief,
            _ => &channel.brief,
        };
        let thresholds = Thresholds {
            post_at: channel.post_at.or(team.and_then(|team| team.post_at)),
            draft_at: channel.draft_at.or(team.and_then(|team| team.draft_at)),
        };
        let tone = ToneSet::of(channel.tone, Some(&channel.style))
            .or_else(|| team.and_then(|team| ToneSet::of(team.tone, Some(&team.style))));
        let reactions = channel
            .reactions
            .or(team.and_then(|team| team.reactions))
            .unwrap_or_default();
        let writes = Writes { tone, reactions };
        let name = format!("the channel \"{}\"", channel.name());
        let (mode, off) = (channel.mode, channel.off_subject);
        let place = self.place(name, mode, topics, off, brief, thresholds, writes);
        let listed = channel.team_id.clone().zip(channel.channel_id.clone());
        Place {
            status: channel.status(),
            listed: listed.map(|(team, channel)| Listed::Channel { team, channel }),
            ..place
        }
    }

    /// The place called `name`, listening in `mode`, answering from `topics` (none: all of
    /// them), with `off_subject` (none: the default for `mode`), the owner's `brief`, the
    /// owner's `thresholds` for it, and how it writes its replies and reacts there (`writes`).
    /// Its pick keeps only the topics the stand-in has, so one removed by hand counts as left.
    #[allow(clippy::too_many_arguments)]
    fn place(
        &self,
        name: String,
        mode: Mode,
        topics: Option<&PlaceTopics>,
        off_subject: Option<OffSubject>,
        brief: &str,
        thresholds: Thresholds,
        writes: Writes,
    ) -> Place {
        let topics = match topics {
            None | Some(PlaceTopics::All) => PlaceTopics::All,
            Some(PlaceTopics::Picked(names)) => PlaceTopics::Picked(
                self.topics
                    .iter()
                    .filter(|topic| names.iter().any(|name| same_topic(name, &topic.name)))
                    .map(|topic| topic.name.clone())
                    .collect(),
            ),
        };
        Place {
            name: Some(name),
            topics,
            off_subject: off_subject.unwrap_or(OffSubject::default_for(mode)),
            brief: brief.trim().to_owned(),
            mentioned: false,
            thresholds,
            tone: writes.tone,
            reactions: writes.reactions,
            ..Place::default()
        }
    }

    /// `topics`, a place's, with each topic its pick names as the stand-in names it, once:
    /// refused when the stand-in has no topic of that name. An empty pick stays empty: the
    /// place then only takes messages.
    pub fn check_place_topics(&self, topics: Option<PlaceTopics>) -> Result<Option<PlaceTopics>> {
        let Some(PlaceTopics::Picked(names)) = topics else {
            return Ok(topics);
        };
        let mut kept: Vec<String> = Vec::new();
        for name in names
            .iter()
            .map(|name| name.trim())
            .filter(|name| !name.is_empty())
        {
            let topic = self
                .topics
                .iter()
                .find(|topic| same_topic(name, &topic.name));
            let topic = topic.with_context(|| {
                format!("the stand-in has no topic '{name}' (see proofkin standin topic list)")
            })?;
            if !kept.contains(&topic.name) {
                kept.push(topic.name.clone());
            }
        }
        Ok(Some(PlaceTopics::Picked(kept)))
    }

    /// Takes the topic `name`, removed from the stand-in, out of each listed chat's, team's
    /// and channel's pick that names it, noting there that it left: such a place answers only
    /// from the topics left, and one left with none only takes messages, never turning into
    /// all topics. A place that answers from all topics, or a channel from its team's, is
    /// left as it is.
    pub(super) fn leave_places(&mut self, name: &str) {
        let chats = self
            .chats
            .iter_mut()
            .map(|chat| (&mut chat.topics, &mut chat.removed_topics));
        let teams = self
            .teams
            .iter_mut()
            .map(|team| (&mut team.topics, &mut team.removed_topics));
        let channels = self
            .channels
            .iter_mut()
            .map(|channel| (&mut channel.topics, &mut channel.removed_topics));
        for (topics, removed) in chats.chain(teams).chain(channels) {
            let Some(PlaceTopics::Picked(names)) = topics else {
                continue;
            };
            let before = names.len();
            names.retain(|picked| !same_topic(picked, name));
            if names.len() < before && !removed.iter().any(|old| same_topic(old, name)) {
                removed.push(name.to_owned());
            }
        }
    }

    /// Whether the stand-in answers somewhere always, even while the owner isn't away: a
    /// listed chat, team or looked-up channel set to `always`, not off and not paused.
    /// Unlisted chats answer only while the owner is away.
    pub fn listens_always(&self) -> bool {
        self.chats.iter().any(|chat| chat.listening().always())
            || self.teams.iter().any(|team| team.listening().always())
            || self
                .channels
                .iter()
                .any(|channel| channel.resolved() && channel.listening().always())
    }

    /// Changes how the stand-in writes its replies in the place `named` and reacts there, and
    /// whether it practices, is live or is paused there, as `change` says, keeping the rest of
    /// its settings. Refused, changing nothing, for a place the owner hasn't listed, a name
    /// two of the places they listed have, and a style note of more than one line or longer
    /// than [`super::MAX_STYLE_CHARS`] characters. Setting reactions to react automatically
    /// clears Work IQ's refusal of a reaction, so the stand-in tries again. Returns the place
    /// as `show` gives it, with its status.
    pub fn set_place_writes(&mut self, named: &Named, change: &WritesChange) -> Result<String> {
        let mut change = change.clone();
        if let Some(style) = &change.style {
            change.style = Some(checked_style(style)?);
        }
        let shown = match named {
            Named::Chat(given) => {
                let names = |chat: &ListenedChat, given: &str| {
                    same_id(&chat.id, given) || channels::same_name(&chat.name, given)
                };
                let id = |chat: &ListenedChat| chat.id.clone();
                let index = named_one(&self.chats, given.trim(), "chat", names, id)?;
                let chat = &mut self.chats[index];
                let status = &mut chat.status;
                change.apply(&mut chat.tone, &mut chat.style, &mut chat.reactions, status);
                format!("{}; {}", chat.describe(), chat.status().describe())
            }
            Named::Team(given) => {
                let names = |team: &ListenedTeam, given: &str| {
                    same_id(&team.id, given) || channels::same_name(&team.name, given)
                };
                let id = |team: &ListenedTeam| team.id.clone();
                let index = named_one(&self.teams, given.trim(), "team", names, id)?;
                let team = &mut self.teams[index];
                let status = &mut team.status;
                change.apply(&mut team.tone, &mut team.style, &mut team.reactions, status);
                format!("{}; {}", team.describe(), team.status().describe())
            }
            Named::Channel { team, channel } => {
                let (team, channel) = (team.trim(), channel.trim());
                let channel = self
                    .channels
                    .iter_mut()
                    .find(|listed| listed.is(team, channel))
                    .with_context(|| {
                        format!(
                            "the stand-in watches no channel \"{channel}\" of the team \
                             \"{team}\" (see proofkin standin place list)"
                        )
                    })?;
                change.apply(
                    &mut channel.tone,
                    &mut channel.style,
                    &mut channel.reactions,
                    &mut channel.status,
                );
                let mut shown = channel.listen_shown();
                shown.push(channel.status().describe().to_owned());
                format!("{}: {}", channel.name(), shown.join("; "))
            }
        };
        if change.reactions == Some(Some(Reactions::React)) {
            self.reactions_refused = None;
        }
        Ok(shown)
    }

    /// What `proofkin standin place list` prints for `profile`: each chat, team and channel
    /// the owner listed, with how the stand-in listens there, what it answers from, how it
    /// writes its replies and reacts there, unless as by default, and its status; then what
    /// reactions do.
    pub fn describe_places(&self, profile: &str) -> String {
        let count = self.chats.len() + self.teams.len() + self.channels.len();
        if count == 0 {
            return format!(
                "profile '{profile}': you have listed no chat, team or channel where the \
                 stand-in listens; list them in the web UI (Stand-in, Where it listens), or \
                 watch a channel: proofkin standin channel add <team> <channel> --profile \
                 {profile}\n"
            );
        }
        let mut text = format!("profile '{profile}': you have listed {count} places\n");
        for chat in &self.chats {
            let status = chat.status().describe();
            text.push_str(&format!("  chat     {}; {status}\n", chat.describe()));
        }
        for team in &self.teams {
            let status = team.status().describe();
            text.push_str(&format!("  team     {}; {status}\n", team.describe()));
        }
        for channel in &self.channels {
            let status = channel.status().describe();
            text.push_str(&format!(
                "  channel  {}; {status}\n",
                channel.describe(profile)
            ));
        }
        text.push_str(&format!(
            "reactions: {}\n",
            self.describe_reactions(profile)
        ));
        text
    }

    /// Sets the names besides the owner's display name that count as mentioning them: each
    /// trimmed, on one line, of [`MIN_MENTION_NAME_CHARS`] to [`MAX_MENTION_NAME_CHARS`]
    /// characters, kept once whatever its case, at most [`MAX_MENTION_NAMES`]; empty ones are
    /// left out. When one is refused, nothing changes.
    pub fn set_mention_names(&mut self, names: &[String]) -> Result<()> {
        let mut kept: Vec<String> = Vec::new();
        for name in names.iter().map(|name| name.trim()) {
            if name.is_empty() {
                continue;
            }
            let chars = name.chars().count();
            ensure!(
                !name.chars().any(char::is_control),
                "a mention name is one line, not {name:?}"
            );
            ensure!(
                (MIN_MENTION_NAME_CHARS..=MAX_MENTION_NAME_CHARS).contains(&chars),
                "a mention name has {MIN_MENTION_NAME_CHARS} to {MAX_MENTION_NAME_CHARS} \
                 characters, not {name:?}"
            );
            let lower = name.to_lowercase();
            if !kept.iter().any(|old| old.to_lowercase() == lower) {
                kept.push(name.to_owned());
            }
        }
        ensure!(
            kept.len() <= MAX_MENTION_NAMES,
            "add at most {MAX_MENTION_NAMES} mention names, not {}",
            kept.len()
        );
        self.mention_names = kept;
        Ok(())
    }

    /// Sets the group and meeting chats the owner lists, each checked (see
    /// [`ListenedChat::checked`]), with its topics among the stand-in's (see
    /// [`StandIn::check_place_topics`]), keeping the fields this version doesn't know of those
    /// listed already, their progress in setting up answering there (see [`super::setup`]),
    /// and which of the topics removed from the stand-in left them, while their
    /// pick doesn't name those again. A chat given without a status keeps the one it had (none,
    /// as before statuses came, is live); a chat listed anew starts in practice (see
    /// [`PlaceStatus`]). Refuses a chat listed twice; when one is refused, nothing changes.
    pub fn set_listened_chats(&mut self, chats: Vec<ListenedChat>) -> Result<()> {
        not_too_many(&chats, "chats")?;
        let mut seen = HashSet::new();
        let mut kept = Vec::new();
        for chat in chats {
            let mut chat = chat.checked().map_err(|(_, e)| e)?;
            ensure!(
                seen.insert(chat.id.to_ascii_lowercase()),
                "the chat {} is listed twice",
                chat.id
            );
            chat.topics = self
                .check_place_topics(chat.topics.take())
                .with_context(|| format!("the chat {}", chat.id))?;
            let old = self.chats.iter().find(|old| same_id(&old.id, &chat.id));
            chat.removed_topics = Vec::new();
            chat.status = status_kept(chat.status, old.map(|old| old.status));
            if let Some(old) = old {
                chat.setup = chat.setup.or_else(|| old.setup.clone());
                chat.other = merged(&old.other, chat.other);
                chat.removed_topics = still_removed(&old.removed_topics, chat.topics.as_ref());
            }
            kept.push(chat);
        }
        self.chats = kept;
        Ok(())
    }

    /// Sets the teams the owner lists, each checked (see [`ListenedTeam::checked`]), with its
    /// topics among the stand-in's, keeping the fields this version doesn't know of those
    /// listed already, their progress in setting up answering, which of the topics removed
    /// from the stand-in left them, and their
    /// status unless given, a team listed anew starting in practice, as
    /// [`StandIn::set_listened_chats`] does. Refuses a team listed twice; when one is refused,
    /// nothing changes.
    pub fn set_listened_teams(&mut self, teams: Vec<ListenedTeam>) -> Result<()> {
        not_too_many(&teams, "teams")?;
        let mut seen = HashSet::new();
        let mut kept = Vec::new();
        for team in teams {
            let mut team = team.checked().map_err(|(_, e)| e)?;
            ensure!(
                seen.insert(team.id.to_ascii_lowercase()),
                "the team {} is listed twice",
                team.id
            );
            team.topics = self
                .check_place_topics(team.topics.take())
                .with_context(|| format!("the team {}", team.id))?;
            let old = self.teams.iter().find(|old| same_id(&old.id, &team.id));
            team.removed_topics = Vec::new();
            team.status = status_kept(team.status, old.map(|old| old.status));
            if let Some(old) = old {
                team.setup = team.setup.or_else(|| old.setup.clone());
                team.other = merged(&old.other, team.other);
                team.removed_topics = still_removed(&old.removed_topics, team.topics.as_ref());
            }
            kept.push(team);
        }
        self.teams = kept;
        Ok(())
    }

    /// Sets the watched channels, as the web UI lists them, each checked (see
    /// [`checked_channel`]), with its topics among the stand-in's, keeping the fields this
    /// version doesn't know of those watched already, their progress in setting up answering,
    /// which of the topics removed from the
    /// stand-in left them, and their status unless given, a channel listed anew starting in
    /// practice, as [`StandIn::set_listened_chats`] does. Refuses a channel listed twice; when
    /// one is refused, nothing changes.
    pub fn set_listened_channels(&mut self, list: Vec<Channel>) -> Result<()> {
        not_too_many(&list, "channels")?;
        let mut kept: Vec<Channel> = Vec::new();
        for channel in list {
            let mut channel = checked_channel(channel).map_err(|(_, e)| e)?;
            if kept.iter().any(|old| old.same(&channel)) {
                bail!("the channel {} is listed twice", channel.name());
            }
            channel.topics = self
                .check_place_topics(channel.topics.take())
                .with_context(|| format!("the channel {}", channel.name()))?;
            let old = self.channels.iter().find(|old| old.same(&channel));
            channel.removed_topics = Vec::new();
            channel.status = status_kept(channel.status, old.map(|old| old.status));
            if let Some(old) = old {
                channel.setup = channel.setup.or_else(|| old.setup.clone());
                channel.other = merged(&old.other, channel.other);
                let topics = channel.topics.as_ref();
                channel.removed_topics = still_removed(&old.removed_topics, topics);
            }
            kept.push(channel);
        }
        self.channels = kept;
        Ok(())
    }

    /// The listed chats as `show` gives them: the unlisted chats' setting, then each listed.
    pub fn describe_chats(&self) -> String {
        let unlisted = self.unlisted_chats.describe();
        if self.chats.is_empty() {
            return format!("{unlisted}; none listed");
        }
        let listed: Vec<String> = self.chats.iter().map(ListenedChat::describe).collect();
        format!("{unlisted}; listed: {}", listed.join("; "))
    }

    /// The listed teams as `show` gives them.
    pub fn describe_teams(&self) -> String {
        if self.teams.is_empty() {
            return "none".to_owned();
        }
        let listed: Vec<String> = self.teams.iter().map(ListenedTeam::describe).collect();
        listed.join("; ")
    }

    /// The mention names as `show` gives them: "your display name", and those added.
    pub fn describe_mention_names(&self) -> String {
        if self.mention_names.is_empty() {
            return "your display name".to_owned();
        }
        format!("your display name, and {}", self.mention_names.join(", "))
    }
}

/// The fields this version doesn't know of an entry: those it had (`old`), and those given
/// (`new`) over them.
fn merged(old: &Map<String, Value>, mut new: Map<String, Value>) -> Map<String, Value> {
    let mut other = old.clone();
    other.append(&mut new);
    other
}

/// Whether two topic names are the same: trimmed, whatever their case, as the stand-in finds
/// its topics.
pub(super) fn same_topic(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::tests::{alice, asked, assert_judged, profile_with_topics, strings, topic};
    use super::*;

    const TEAM: &str = "8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f";
    const OTHER_TEAM: &str = "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9";
    const RELEASES: &str = "19:releases0a1b2c@thread.tacv2";
    const GENERAL: &str = "19:general3d4e5f@thread.tacv2";
    const DESIGN: &str = "19:design@thread.v2";

    fn listen(mode: Mode, when: When) -> Listen {
        Listen { mode, when }
    }

    /// A profile with none of the listening settings, and a channel added before them (with
    /// no mode), listens as the stand-in did before them: 1:1 chats answered, group and
    /// meeting chats on mentions, the watched channel on mentions, all while away, and no
    /// other channel; saving it writes none of the new settings.
    #[test]
    fn a_profile_without_the_listening_settings_listens_as_before() {
        let file = json!({
            "enabled": true,
            "channels": [{
                "team": "Payments", "team_id": TEAM,
                "channel": "Releases", "channel_id": RELEASES
            }]
        });
        let standin: StandIn = serde_json::from_value(file.clone()).unwrap();
        let mentioned = listen(Mode::Mentioned, When::Away);
        assert_eq!(
            standin.listening_in_chat("19:adele_alice@unq.gbl.spaces", ChatKind::OneOnOne),
            listen(Mode::AnyQuestion, When::Away)
        );
        assert_eq!(
            standin.listening_in_chat(DESIGN, ChatKind::Group),
            mentioned
        );
        assert_eq!(
            standin.listening_in_chat("19:meeting_x@thread.v2", ChatKind::Meeting),
            mentioned
        );
        assert_eq!(standin.listening_in_channel(TEAM, RELEASES), mentioned);
        assert_eq!(standin.listening_in_channel(TEAM, GENERAL), Listen::OFF);
        let saved = serde_json::to_value(&standin).unwrap();
        for key in ["chats", "teams", "unlisted_chats", "mention_names"] {
            assert_eq!(saved.get(key), None, "{key}: {saved}");
        }
        assert_eq!(saved["channels"], file["channels"]);
        assert_eq!(
            standin.describe_chats(),
            "1:1 chats answered, group and meeting chats when you're mentioned; none listed"
        );
        assert_eq!(standin.describe_teams(), "none");
        assert_eq!(standin.describe_mention_names(), "your display name");
    }

    /// A listed chat listens as listed; the unlisted chats as their setting says (1:1 only, or
    /// off); a listed channel as listed, else as its team, and a channel of a team not listed
    /// not at all. Each is saved with its mode and when, but the defaults.
    #[test]
    fn listed_chats_teams_and_channels_listen_as_listed() {
        let mut standin = StandIn::default();
        let design = ListenedChat {
            id: DESIGN.to_owned(),
            name: "Design review".to_owned(),
            mode: Mode::AnyQuestion,
            when: When::Always,
            ..ListenedChat::default()
        };
        standin.set_listened_chats(vec![design]).unwrap();
        let team = ListenedTeam {
            id: TEAM.to_owned(),
            name: "Payments".to_owned(),
            mode: Mode::AnyQuestion,
            ..ListenedTeam::default()
        };
        standin.set_listened_teams(vec![team]).unwrap();
        let releases = Channel {
            team: "Payments".to_owned(),
            team_id: Some(TEAM.to_owned()),
            channel: "Releases".to_owned(),
            channel_id: Some(RELEASES.to_owned()),
            mode: Mode::Off,
            ..Channel::default()
        };
        standin.set_listened_channels(vec![releases]).unwrap();
        standin.unlisted_chats = UnlistedChats::OneOnOne;

        let always = listen(Mode::AnyQuestion, When::Always);
        assert_eq!(standin.listening_in_chat(DESIGN, ChatKind::Group), always);
        let other = "19:other@thread.v2";
        assert_eq!(
            standin.listening_in_chat(other, ChatKind::Group),
            Listen::OFF
        );
        let one_on_one = standin.listening_in_chat("19:a@unq.gbl.spaces", ChatKind::OneOnOne);
        assert_eq!(one_on_one, listen(Mode::AnyQuestion, When::Away));
        assert_eq!(standin.listening_in_channel(TEAM, RELEASES), Listen::OFF);
        assert_eq!(
            standin.listening_in_channel(TEAM, GENERAL),
            listen(Mode::AnyQuestion, When::Away)
        );
        assert_eq!(
            standin.listening_in_channel(OTHER_TEAM, GENERAL),
            Listen::OFF
        );
        standin.unlisted_chats = UnlistedChats::Off;
        let off = standin.listening_in_chat("19:a@unq.gbl.spaces", ChatKind::OneOnOne);
        assert_eq!(off, Listen::OFF);

        let saved = serde_json::to_value(&standin).unwrap();
        assert_eq!(saved["unlisted_chats"], "off");
        let chat = json!([{
            "id": DESIGN, "name": "Design review", "kind": "group",
            "mode": "any-question", "when": "always", "status": "practice"
        }]);
        assert_eq!(saved["chats"], chat);
        let teams = json!([{
            "id": TEAM, "name": "Payments", "mode": "any-question", "status": "practice"
        }]);
        assert_eq!(saved["teams"], teams);
        assert_eq!(saved["channels"][0]["mode"], "off");
        assert_eq!(saved["channels"][0].get("when"), None);
        assert_eq!(
            standin.describe_chats(),
            "off: only the chats you listed; listed: Design review (group chat): any question \
             to the group, always"
        );
        assert_eq!(
            standin.describe_teams(),
            "Payments: any question to the group, while you're away"
        );
    }

    /// Mention names are trimmed, one line, 2 to 64 characters, kept once whatever their
    /// case, at most 20; listed chats, teams and channels need IDs Teams could give and are
    /// listed once. A refused change changes nothing, and a change keeps the fields this
    /// version doesn't know of what was listed already.
    #[test]
    fn listening_settings_refuse_what_cannot_work_and_change_nothing_then() {
        let mut standin = StandIn::default();
        let names = [" Belton ", "", "BA", "belton"].map(str::to_owned);
        standin.set_mention_names(&names).unwrap();
        assert_eq!(standin.mention_names, ["Belton", "BA"]);
        assert_eq!(
            standin.describe_mention_names(),
            "your display name, and Belton, BA"
        );
        let too_many: Vec<String> = (0..21).map(|n| format!("name{n}")).collect();
        for wrong in [
            vec!["B".to_owned()],
            vec!["two\nlines".to_owned()],
            too_many,
        ] {
            assert!(standin.set_mention_names(&wrong).is_err(), "{wrong:?}");
        }
        assert_eq!(standin.mention_names, ["Belton", "BA"]);

        let chat = |id: &str| ListenedChat {
            id: id.to_owned(),
            ..ListenedChat::default()
        };
        let mut kept = chat(DESIGN);
        kept.other.insert("note".into(), json!("by hand"));
        standin.chats = vec![kept];
        for wrong in [
            vec![chat("not a chat id")],
            vec![chat(DESIGN), chat(&DESIGN.to_uppercase())],
        ] {
            assert!(standin.set_listened_chats(wrong).is_err());
        }
        assert_eq!(standin.chats[0].other["note"], json!("by hand"));
        let mut renamed = chat(DESIGN);
        renamed.name = "Design\u{200b}\nreview".to_owned();
        standin.set_listened_chats(vec![renamed]).unwrap();
        assert_eq!(standin.chats[0].name, "Design review");
        assert_eq!(standin.chats[0].other["note"], json!("by hand"));

        let team = |id: &str| ListenedTeam {
            id: id.to_owned(),
            ..ListenedTeam::default()
        };
        assert!(standin.set_listened_teams(vec![team("../me")]).is_err());
        assert!(
            standin
                .set_listened_teams(vec![team(TEAM), team(TEAM)])
                .is_err()
        );
        assert!(standin.teams.is_empty());

        let channel = |team_id: Option<&str>, channel_id: Option<&str>| Channel {
            team: "Payments".to_owned(),
            team_id: team_id.map(str::to_owned),
            channel: "Releases".to_owned(),
            channel_id: channel_id.map(str::to_owned),
            ..Channel::default()
        };
        let wrong = [
            (channel(Some(TEAM), None), "channel_id"),
            (channel(None, Some(RELEASES)), "team_id"),
            (channel(Some("not/a team"), Some(RELEASES)), "team_id"),
            (channel(Some(TEAM), Some("../x")), "channel_id"),
        ];
        for (given, field) in wrong {
            assert_eq!(checked_channel(given).unwrap_err().0, field);
        }
        let nameless = Channel {
            channel: "Releases".to_owned(),
            ..Channel::default()
        };
        assert_eq!(checked_channel(nameless).unwrap_err().0, "team");
        let twice = vec![
            channel(Some(TEAM), Some(RELEASES)),
            channel(Some(&TEAM.to_uppercase()), Some(RELEASES)),
        ];
        assert!(standin.set_listened_channels(twice).is_err());
        assert!(standin.channels.is_empty());
        let by_hand = channel(None, None);
        standin
            .set_listened_channels(vec![by_hand.clone()])
            .unwrap();
        let practicing = Channel {
            status: Some(PlaceStatus::Practice),
            ..by_hand
        };
        assert_eq!(standin.channels, [practicing]);
    }

    /// The stand-in's topics `names`, each answering from payments-release.
    fn topics_named(names: &[&str]) -> Vec<Topic> {
        names.iter().map(|name| topic(name)).collect()
    }

    /// A place's pick of the topics `names`.
    fn pick(names: &[&str]) -> Option<PlaceTopics> {
        Some(PlaceTopics::Picked(strings(names)))
    }

    /// The chat Design review, listening to any question to the group, answering from `topics`.
    fn design(topics: Option<PlaceTopics>) -> ListenedChat {
        ListenedChat {
            id: DESIGN.to_owned(),
            name: "Design review".to_owned(),
            mode: Mode::AnyQuestion,
            topics,
            ..ListenedChat::default()
        }
    }

    /// Saved settings without topics load and answer as before: every listed place answers
    /// from all topics, without a brief, and off them takes a message where it listens when
    /// you're mentioned, but stays quiet where it answers any question to the group; 1:1 and
    /// unlisted chats answer as anywhere else; saving writes none of the new settings. A pick
    /// keeps the stand-in's names, each once, and is refused, changing nothing, when it names
    /// a topic the stand-in doesn't have; all topics is left out for a chat, but kept for a
    /// channel, where it isn't its team's, and `channel add`, looking a channel up again, keeps
    /// its topics, what it does off them and its brief. A brief has at most 1,000 characters,
    /// counted as characters, not bytes, and no control characters; `show` gives what isn't
    /// the default.
    #[test]
    fn places_answer_from_all_topics_unless_picked_with_a_brief_of_1000_characters() {
        let file = json!({
            "chats": [{ "id": DESIGN, "name": "Design review", "mode": "any-question" }],
            "teams": [{ "id": TEAM, "name": "Payments" }],
            "channels": [{
                "team": "Payments", "team_id": TEAM,
                "channel": "Releases", "channel_id": RELEASES
            }]
        });
        let mut standin: StandIn = serde_json::from_value(file).unwrap();
        standin.topics = topics_named(&["payments-release", "onboarding"]);
        let place = standin.place_in_chat(DESIGN, ChatKind::Group);
        let before = Place {
            name: Some("the group chat \"Design review\"".to_owned()),
            topics: PlaceTopics::All,
            off_subject: OffSubject::StayQuiet,
            brief: String::new(),
            mentioned: false,
            thresholds: Default::default(),
            tone: None,
            reactions: Reactions::Off,
            status: PlaceStatus::Live,
            listed: Some(Listed::Chat(DESIGN.to_owned())),
        };
        assert_eq!(place, before);
        assert_eq!(standin.topics_in(&place).len(), 2);
        let releases = standin.place_in_channel(TEAM, RELEASES);
        let listened = (releases.topics, releases.off_subject);
        assert_eq!(listened, (PlaceTopics::All, OffSubject::TakeMessage));
        let general = standin.place_in_channel(TEAM, GENERAL);
        assert_eq!(general.name.as_deref(), Some("the team \"Payments\""));
        let one_on_one = standin.place_in_chat("19:a@unq.gbl.spaces", ChatKind::OneOnOne);
        assert_eq!(one_on_one, Place::default());
        let unlisted = standin.place_in_chat("19:other@thread.v2", ChatKind::Group);
        assert_eq!(unlisted, Place::default());
        let saved = serde_json::to_value(&standin).unwrap();
        for list in ["chats", "teams", "channels"] {
            for key in ["topics", "off_subject", "brief", "removed_topics"] {
                assert_eq!(saved[list][0].get(key), None, "{list}: {saved}");
            }
        }

        let chat = ListenedChat {
            off_subject: Some(OffSubject::TakeMessage),
            brief: " Designers ask here.\r\nAbout dates, mostly. ".to_owned(),
            ..design(pick(&[" Onboarding ", "onboarding", ""]))
        };
        standin.set_listened_chats(vec![chat.clone()]).unwrap();
        assert_eq!(standin.chats[0].topics, pick(&["onboarding"]));
        let brief = "Designers ask here.\nAbout dates, mostly.";
        assert_eq!(standin.chats[0].brief, brief);
        let place = standin.place_in_chat(DESIGN, ChatKind::Group);
        assert_eq!(place.topics, PlaceTopics::Picked(strings(&["onboarding"])));
        assert_eq!(
            (place.off_subject, place.brief.as_str()),
            (OffSubject::TakeMessage, brief)
        );
        let names: Vec<&str> = standin
            .topics_in(&place)
            .iter()
            .map(|t| t.name.as_str())
            .collect();
        assert_eq!(names, ["onboarding"]);
        let saved = serde_json::to_value(&standin).unwrap();
        assert_eq!(saved["chats"][0]["topics"], json!(["onboarding"]));
        assert_eq!(saved["chats"][0]["off_subject"], json!("take-message"));
        assert_eq!(
            standin.describe_chats(),
            "1:1 chats answered, group and meeting chats when you're mentioned; listed: Design \
             review (group chat): any question to the group, while you're away; answers from \
             onboarding; off-subject questions: take a message; with a brief"
        );

        let payroll = ListenedChat {
            topics: pick(&["payroll"]),
            ..chat.clone()
        };
        let error = standin.set_listened_chats(vec![payroll]).unwrap_err();
        let no_payroll = format!(
            "the chat {DESIGN}: the stand-in has no topic 'payroll' (see proofkin standin topic \
             list)"
        );
        assert_eq!(format!("{error:#}"), no_payroll);
        assert_eq!(standin.chats[0].topics, pick(&["onboarding"]));
        let all = ListenedChat {
            topics: Some(PlaceTopics::All),
            ..chat.clone()
        };
        standin.set_listened_chats(vec![all]).unwrap();
        assert_eq!(standin.chats[0].topics, None);
        let channel: Channel = serde_json::from_value(json!({
            "team": "Payments", "team_id": TEAM, "channel": "Releases", "channel_id": RELEASES,
            "topics": " ALL ", "off_subject": "stay-quiet", "brief": "Release managers ask here."
        }))
        .unwrap();
        assert_eq!(channel.topics, Some(PlaceTopics::All));
        standin.set_listened_channels(vec![channel]).unwrap();
        let saved = serde_json::to_value(&standin).unwrap();
        assert_eq!(saved["channels"][0]["topics"], json!("all"));
        assert_eq!(saved["channels"][0]["off_subject"], json!("stay-quiet"));
        let looked_up = Channel {
            team: "Payments".to_owned(),
            team_id: Some(TEAM.to_owned()),
            channel: "Releases".to_owned(),
            channel_id: Some(RELEASES.to_owned()),
            ..Channel::default()
        };
        assert!(
            standin.add_channel(looked_up),
            "channel add looks it up again"
        );
        let kept = &standin.channels[0];
        let settings = (&kept.topics, kept.off_subject, kept.brief.as_str());
        let all = Some(PlaceTopics::All);
        let quiet = Some(OffSubject::StayQuiet);
        assert_eq!(settings, (&all, quiet, "Release managers ask here."));
        let wrong = json!({ "id": TEAM, "topics": "some" });
        assert!(serde_json::from_value::<ListenedTeam>(wrong).is_err());

        let longest = "é".repeat(MAX_BRIEF_CHARS);
        assert_eq!(longest.len(), 2 * MAX_BRIEF_CHARS, "two bytes a character");
        let full = ListenedChat {
            brief: longest.clone(),
            ..chat.clone()
        };
        standin.set_listened_chats(vec![full]).unwrap();
        assert_eq!(standin.chats[0].brief, longest);
        let longer = ListenedChat {
            brief: format!("{longest}é"),
            ..chat.clone()
        };
        let (field, error) = longer.clone().checked().unwrap_err();
        let too_long = "a brief has at most 1000 characters, not 1001";
        assert_eq!((field, error.to_string().as_str()), ("brief", too_long));
        assert!(standin.set_listened_chats(vec![longer]).is_err());
        assert_eq!(standin.chats[0].brief, longest);
        let bell = ListenedChat {
            brief: "Ask\u{7} me".to_owned(),
            ..chat
        };
        assert_eq!(bell.checked().unwrap_err().0, "brief");
    }

    /// A topic removed from the stand-in leaves each place whose pick named it, which notes
    /// that it did, so `show` says so; a place left with no topic only takes messages, by rule
    /// 7, without the model. Its empty pick is saved and loaded as it is, never as all topics,
    /// even once a topic of that name is added again. A place answering from all topics, or a
    /// channel from its team's, stays as it was, the channel now answering from the team's
    /// topics left. Picking the topic again, or all topics, drops the note.
    #[test]
    fn a_removed_topic_leaves_the_places_and_one_left_with_none_only_takes_messages() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile_with_topics(dir.path());
        let mut standin = StandIn {
            enabled: true,
            away: crate::standin::Away::On,
            topics: topics_named(&["payments-release", "onboarding", "budget"]),
            ..StandIn::default()
        };
        standin
            .set_listened_chats(vec![design(pick(&["budget"]))])
            .unwrap();
        let team = ListenedTeam {
            id: TEAM.to_owned(),
            name: "Payments".to_owned(),
            topics: pick(&["onboarding", "budget"]),
            ..ListenedTeam::default()
        };
        standin.set_listened_teams(vec![team]).unwrap();
        let channel = |id: &str, name: &str, topics: Option<PlaceTopics>| Channel {
            team: "Payments".to_owned(),
            team_id: Some(TEAM.to_owned()),
            channel: name.to_owned(),
            channel_id: Some(id.to_owned()),
            topics,
            ..Channel::default()
        };
        let all = Some(PlaceTopics::All);
        let channels = vec![
            channel(RELEASES, "Releases", None),
            channel(GENERAL, "General", all.clone()),
        ];
        standin.set_listened_channels(channels).unwrap();

        let removed = standin.remove_topic(" BUDGET ").unwrap();
        assert_eq!(removed.name, "budget");
        assert_eq!(standin.chats[0].topics, pick(&[]));
        assert_eq!(standin.chats[0].removed_topics, ["budget"]);
        assert_eq!(standin.teams[0].topics, pick(&["onboarding"]));
        assert_eq!(standin.teams[0].removed_topics, ["budget"]);
        let channels: Vec<_> = standin.channels.iter().map(|c| c.topics.clone()).collect();
        assert_eq!(channels, [None, all]);
        assert!(standin.channels.iter().all(|c| c.removed_topics.is_empty()));
        let left = "(budget left it when it was removed from the stand-in)";
        assert_eq!(
            standin.describe_chats(),
            format!(
                "1:1 chats answered, group and meeting chats when you're mentioned; listed: \
                 Design review (group chat): any question to the group, while you're away; \
                 answers from no topic, so it only takes messages {left}"
            )
        );
        assert_eq!(
            standin.describe_teams(),
            format!(
                "Payments: when you're mentioned, while you're away; answers from onboarding \
                 {left}"
            )
        );
        let shown = standin.describe(&profile);
        assert_eq!(shown.matches(left).count(), 2, "{shown}");

        let path = dir.path().join(crate::standin::FILE);
        standin.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let saved: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(saved["chats"][0]["topics"], json!([]));
        assert_eq!(saved["chats"][0]["removed_topics"], json!(["budget"]));
        let mut standin = StandIn::load(&path).unwrap();
        let place = standin.place_in_chat(DESIGN, ChatKind::Group);
        assert_eq!(place.topics, PlaceTopics::Picked(Vec::new()));
        let question = asked("When does the payments release ship?");
        let (owner, kb) = (alice(), profile.knowledge());
        let judged = standin.judge_in(&owner, &question, &[], &kb, &place);
        let only_messages = "the group chat \"Design review\" answers from none of your topics, \
                             so it only takes messages there";
        let take_message = crate::standin::Decision::TakeMessage;
        assert_judged(&judged, take_message, 7, only_messages);
        let releases = standin.place_in_channel(TEAM, RELEASES);
        let judged = standin.judge_in(&owner, &question, &[], &kb, &releases);
        let candidate = "no rule stopped it: the model routes it to a topic that answers in the \
                         channel \"Payments / Releases\" (onboarding), or it doesn't answer";
        let answer_candidate = crate::standin::Decision::AnswerCandidate;
        assert_judged(&judged, answer_candidate, 8, candidate);

        standin.topics.push(topic("budget"));
        let place = standin.place_in_chat(DESIGN, ChatKind::Group);
        assert_eq!(place.topics, PlaceTopics::Picked(Vec::new()));
        let judged = standin.judge_in(&owner, &question, &[], &kb, &place);
        assert_judged(&judged, take_message, 7, only_messages);

        let picked = design(pick(&["Budget"]));
        standin.set_listened_chats(vec![picked]).unwrap();
        assert_eq!(standin.chats[0].topics, pick(&["budget"]));
        assert!(standin.chats[0].removed_topics.is_empty());
        let team = ListenedTeam {
            topics: None,
            ..standin.teams[0].clone()
        };
        standin.set_listened_teams(vec![team]).unwrap();
        assert!(standin.teams[0].removed_topics.is_empty());
        assert!(!standin.describe_teams().contains(left));
    }
}
