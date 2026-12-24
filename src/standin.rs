//! The stand-in's configuration: `standin.json` in the owner's profile, changed with
//! `proofkin standin` (see docs/stand-in.md), and how it answers.
//!
//! It says whether the stand-in is on, when the owner counts as away, how its replies are
//! labeled, who it answers, who it points askers to for urgent matters, its limits, the
//! sensitivity labels of the Microsoft 365 content its askers may get, the topics it answers
//! from (what each covers, its knowledge, skills and MCP tools, and whether it answers or only
//! takes messages), the subjects it never answers, taking a message instead, and the model it
//! answers with, or the stand-in agent whose active release's instructions and model it
//! answers by (a factory agent made from the template [`TEMPLATE`], whose evals prove the
//! stand-in's requirements and attack cases; see [`agent_release`]); without one, it answers
//! by the template's instructions, [`INSTRUCTIONS`]. A topic's knowledge may only hold
//! Microsoft 365 content with those labels.
//! The fixed answer rules decide what becomes of a question before any model sees it (see
//! [`StandIn::judge`]); then the model routes it to a topic and answers from that topic alone,
//! with its sources, or the stand-in takes a message (see [`StandIn::respond`]). Every reply
//! carries the label (see [`StandIn::reply`]), and `proofkin standin ask` tries a question
//! (see [`StandIn::ask_with_model`]), keeping nothing. Peers and agents ask it over MCP and A2A
//! (see [`peers`]). The log keeps each question from Teams or a peer that the stand-in decided,
//! and the queue the taken messages waiting for the owner, for the retention period the owner
//! sets (see [`log`]). The agent polls the owner's Teams chats for questions to them while
//! they are away, and decides on each (see [`chats`]): as a dry run that posts nothing, until
//! the owner turns Teams replies on (`proofkin standin teams replies on`, which needs a
//! stand-in agent release that passed its evals); then it posts each reply in the question's
//! chat, quoting it, and turns replies off if the tenant refuses one. In a group chat, a
//! meeting chat or a watched channel, it answers only where everyone who can read the answer
//! is in the owner's organization (see [`audience`]). The agent records when
//! it polls and when it wasn't running (see [`polls`]). The owner picks Teams channels to
//! watch for @mentions, which `proofkin standin channel add` looks up through Work IQ and
//! keeps with their IDs (see [`channels`]); while they are away, the agent reads those
//! channels too, for new messages and thread replies that @mention them, and replies in the
//! thread. The owner sets where the stand-in listens: how in each group chat, meeting chat,
//! team and watched channel they list, what it does in the chats they haven't, and names
//! besides their display name that mention them (see [`listening`]), picking chats, teams and
//! channels from those Work IQ lists (see [`places`]). In each place they list, it answers
//! only from the topics they chose for it, stays quiet or takes a message for a question off
//! them, and reads their brief for the place (see [`listening::Place`]). Fields this
//! version doesn't know (at the top, and those inside `topics`, `audience`, `escalation`,
//! `limits`, `channels`, `chats` and `teams`) are kept as they are when the file changes. With
//! `away auto`, the
//! owner counts as away while their Outlook automatic replies are on, as the agent reads them
//! (see [`away`]). With
//! `status-message on`, the agent sets the owner's Teams status message while they are away,
//! and clears it when they are back if it is still its own (see [`status`]). Every reply names
//! the owner as they named themselves (see [`owner_name`]), and each conversation hears the
//! away line, or the owner's own away message, once while they are away (see
//! [`conversations`]). Try it says what is missing for the stand-in to answer a question it
//! takes a message for, and where to add it (see [`Missing`]). A topic's sources, files, links
//! and Microsoft 365 searches the owner adds to it, are each kept as knowledge it answers from,
//! read again when the owner asks or each week (see [`sources`]). Learn from this place drafts
//! FAQ entries from the questions people asked in a chat, team or channel the owner listed that
//! they or people they named answered, and those the owner approves join a topic (see
//! [`learning`]). Setting up answering in a place guides the owner through a listed place's
//! subject, sources, skills and tools, rules, Try it and going live, each step saved as its tab
//! saves it, and keeps its progress with the place; it suggests a subject, skills and tools, and
//! questions to try, only from the place itself (see [`setup`]).

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::factory::draft::EmptyFolder;
use crate::factory::memory::{Memory, WorkerMemory, may_have};
use crate::knowledge::{KnowledgeBase, labels_of_mark, parse_mark, union_labels};
use crate::llm::{Access, Executor, ExecutorConfig, LlmTask, Provider, SdkExecutor, TaskContext};
use crate::mcp::{McpServer, valid_tool};
use crate::plan::{parse_timeout, timeout_text};
use crate::profile::Profile;
use crate::settings_history::{self, Origin};
use crate::shares::ShareStore;
use crate::trust::{M365Grant, M365GrantError};
use crate::workiq::content::UNKNOWN;

pub mod answers;
pub mod audience;
pub mod away;
pub mod channels;
pub mod chats;
pub mod confidence;
pub mod conversations;
pub mod digest;
mod draft_lookups;
pub mod draft_sources;
pub mod drafting;
pub mod drafts;
pub mod going_live;
pub mod history;
mod judging;
pub mod learning;
pub mod listening;
pub mod log;
mod missing;
pub mod peers;
pub mod places;
pub mod polls;
pub mod practice;
pub mod reactions;
pub mod remembering;
mod responding;
pub mod rule_of_two;
mod settings;
pub mod setup;
pub mod sources;
pub mod status;
pub mod teams_html;
mod text;
mod topics;
pub mod writing;

pub use audience::{Outside, Outsiders};
pub use conversations::{MAX_AWAY_MESSAGE_CHARS, Told, UNTIL_UNKNOWN};
pub use draft_sources::DraftSources;
use judging::DAY_SECS;
pub use judging::{
    ASK_NOTE, Asker, CLARIFYING, Decision, Judgment, Lacking, MAX_THREAD_CHARS,
    MAX_THREAD_MESSAGES, ModelUse, Owner, Posted, Question, Reply, Said, Source, mentions,
    parse_asker, stand_in_label,
};
pub use missing::{Link, Missing, NewTopic};
pub use reactions::{Emoji, Reactions};
use responding::indented;
pub use responding::{
    AgentRelease, Answerer, Asking, INSTRUCTIONS, MODEL_TIMEOUT, TEMPLATE, Trial, TryFiles,
    agent_release,
};
pub use settings::{Audience, Away, Escalation, GoLive, Limits, parse_cooldown, parse_retention};
use settings::{duration_secs, person};
pub use text::plain_text;
use text::{WEB_URL, cut, escape_text, invisible, one_line, plain_text_with_links, web_url};
pub use topics::{
    MAX_EXPERT_CHARS, NOTHING_YET, NotAllowed, Topic, TopicMode, Via, check_mcp, hosting_warning,
    mcp_servers_of, parse_mcp, parse_mcp_via, trimmed_mcp,
};
use topics::{add_topic_command, describe_topic, or_none};
pub use writing::{MAX_STYLE_CHARS, Tone, ToneSet};

/// The configuration's file in the profile's folder.
pub const FILE: &str = "standin.json";
/// Most replies to one asker a day, when the profile sets none.
pub const DEFAULT_REPLIES_PER_ASKER_PER_DAY: u32 = 5;
/// The most replies to one asker a day a profile may allow: the limit can't be turned off.
pub const MAX_REPLIES_PER_ASKER_PER_DAY: u32 = 50;
/// Least time between two replies in one chat, when the profile sets none: 10 minutes.
pub const DEFAULT_CHAT_COOLDOWN_SECS: u64 = 600;
/// The shortest chat cooldown a profile may set: a minute.
pub const MIN_CHAT_COOLDOWN_SECS: u64 = 60;
/// The longest chat cooldown a profile may set: a day.
pub const MAX_CHAT_COOLDOWN_SECS: u64 = 86_400;
/// How long the stand-in's log keeps a question, in days, when the profile sets no retention.
pub const DEFAULT_RETENTION_DAYS: u32 = 30;
/// The longest retention a profile may set, in days: as long as a taken message may wait in
/// the queue (see [`log::QUEUE_DAYS`]).
pub const MAX_RETENTION_DAYS: u32 = log::QUEUE_DAYS;
/// The least number of a place's answers the owner must have graded before the stand-in goes
/// live there, when the profile sets none (see [`GoLive`]).
pub const DEFAULT_LEAST_GRADED: u32 = 10;
/// The most graded answers a profile may ask for before going live.
pub const MAX_LEAST_GRADED: u32 = 1000;
/// The least share of a place's graded answers that passed, in percent, before the stand-in
/// goes live there and to stay live, when the profile sets none (see [`GoLive`]).
pub const DEFAULT_SHARE_PASSED: u8 = 80;
/// Suffix added to labels that don't already end with `(AI)`.
pub const AI_SUFFIX: &str = " (AI)";
/// Names no topic may have: topic routing sends a question to `never` (a never-answer
/// subject) or `none` (no topic covers it) instead of to a topic.
pub const RESERVED_TOPIC_NAMES: [&str; 2] = ["never", "none"];
/// The sensitivity labels of the Microsoft 365 content the stand-in's askers may get, when the
/// profile sets none.
pub const DEFAULT_LABELS: [&str; 2] = ["General", "Public"];
/// The subjects the stand-in never answers, taking a message for the owner instead, when the
/// owner hasn't changed them.
pub const DEFAULT_NEVER: [&str; 6] = [
    "compensation and pay",
    "HR matters",
    "legal matters",
    "health",
    "personal matters",
    "passwords and secrets",
];

/// The rules no setting, command or web UI control turns off (see docs/stand-in.md), as
/// `proofkin standin teams replies on` shows them before asking for confirmation.
pub const RULES: [&str; 8] = [
    "Every reply says it comes from an AI acting for you, with its label, and never claims to \
     be you.",
    "It answers only from the topics you chose, and only to people in your organization; in a \
     group chat, a meeting chat or a watched channel, only where everyone who can read the \
     reply is in it too. Otherwise it gives the take-a-message reply.",
    "Questions are untrusted input: the model has no tools that change anything. Only the \
     replier posts, in plain text, and only the reply to that question, in its own chat.",
    "It never replies to bots, to you or to another stand-in. One reply per question, a \
     cooldown per chat and a daily limit per asker.",
    "Teams replies need a stand-in agent release that passed its evals.",
    "It never replaces or clears a status message you set.",
    "Every decision is logged with its reason and sources. A failed post is logged, waits in \
     your queue and is never retried.",
    "proofkin standin off stops it at once, and it stops posting when you are back, but where \
     you set it to answer always.",
];

/// A profile's stand-in configuration, as in `standin.json`. Without the file, the defaults
/// apply: off, away `auto`, the default label, no topics, the default never-answer subjects,
/// everyone, no escalation contact, and the default limits, sensitivity labels and retention.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandIn {
    /// Whether the stand-in is on.
    #[serde(default)]
    pub enabled: bool,
    /// When the owner counts as away.
    #[serde(default)]
    pub away: Away,
    /// The owner's label for replies, as they gave it; none: the default. See
    /// [`StandIn::label_for`] for the label replies carry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The owner's away message, as they wrote it: the away line the stand-in says once in
    /// each conversation while they are away, with `{name}` and `{until}` filled in (see
    /// [`StandIn::set_away_message`] and [`conversations`]); none: "*Name* is out[ until
    /// *date*]. I've saved your question for them.".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub away_message: Option<String>,
    /// The topics it answers from, in the order they were added (see [`Topic`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub topics: Vec<Topic>,
    /// The subjects it never answers, taking a message for the owner instead, as the owner
    /// left them; unset: [`DEFAULT_NEVER`]. Once the owner changes them, the file keeps the
    /// list, even an empty one, so a subject they removed doesn't come back. See
    /// [`StandIn::never_subjects`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub never: Option<Vec<String>>,
    /// Who it answers.
    #[serde(default)]
    pub audience: Audience,
    /// Who it points askers to for urgent matters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalation: Option<Escalation>,
    /// Its limits, which can't be turned off.
    #[serde(default, skip_serializing_if = "Limits::is_unset")]
    pub limits: Limits,
    /// The sensitivity labels of the Microsoft 365 content its askers may get, as the owner
    /// set them; none: [`DEFAULT_LABELS`]. See [`StandIn::labels`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<String>>,
    /// The model that routes questions and answers them, as the owner set it with
    /// `proofkin standin model`; none: the profile's default model. See
    /// [`StandIn::model_for`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The stand-in agent, as the owner set it with `proofkin standin agent`: a factory
    /// agent made from the template [`TEMPLATE`], whose active release's instructions and
    /// model the stand-in answers by; none: the built-in instructions, [`INSTRUCTIONS`]. See
    /// [`StandIn::answerer`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// How long the log keeps a question, in days, as the owner set it with
    /// `proofkin standin retention`; none: [`DEFAULT_RETENTION_DAYS`]. See
    /// [`StandIn::retention`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retention_days: Option<u32>,
    /// Whether the agent sets the owner's Teams status message while they are away, as the
    /// owner set it with `proofkin standin status-message`; off by default. See [`status`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub status_message: bool,
    /// Whether the stand-in posts its replies in the owner's Teams chats, as the owner set it
    /// with `proofkin standin teams replies`; off by default, a dry run that reads and decides
    /// but posts nothing. Turning it on needs a stand-in agent release that passed its evals
    /// (see [`StandIn::set_teams_replies`]). See [`chats`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub teams_replies: bool,
    /// When the tenant's Work IQ refused a reply (HTTP 403), in seconds since the Unix epoch,
    /// which turned Teams replies off; cleared when the owner turns them on or off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub teams_replies_refused: Option<i64>,
    /// The Teams channels it watches for @mentions of the owner, in the order they were added,
    /// as `proofkin standin channel add` looked them up or the web UI listed them, each with
    /// how it listens there (see [`channels`] and [`listening`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channels: Vec<channels::Channel>,
    /// The group and meeting chats the owner listed, each with how it listens there (see
    /// [`listening`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chats: Vec<listening::ListenedChat>,
    /// The teams the owner listed, each with how it listens in their channels (see
    /// [`listening`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub teams: Vec<listening::ListenedTeam>,
    /// What it does in the chats the owner hasn't listed; by default, 1:1 chats answered and
    /// group and meeting chats when the owner is mentioned (see [`listening`]).
    #[serde(default, skip_serializing_if = "listening::is_default")]
    pub unlisted_chats: listening::UnlistedChats,
    /// The names besides the owner's display name that count as mentioning them (see
    /// [`StandIn::set_mention_names`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mention_names: Vec<String>,
    /// Whether the digest of the owner's time away also goes each morning at the start of
    /// their working hours while they are away, as the owner set it with
    /// `proofkin standin digest daily`; off by default: it goes when they are back. See
    /// [`digest`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub digest_daily: bool,
    /// Whether an answer's reply says how sure the stand-in is, in a word with its sources,
    /// like "High confidence · from 2 sources", never the score, as the owner set it with
    /// `proofkin standin confidence-label`; none: on (see
    /// [`StandIn::shows_confidence_label`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence_label: Option<bool>,
    /// When the tenant's Work IQ refused a reaction (HTTP 403), in seconds since the Unix
    /// epoch: until the owner sets a place to react again, the stand-in only suggests
    /// reactions where a place reacts automatically (see [`reactions`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reactions_refused: Option<i64>,
    /// The bar a place's practice must meet before the stand-in goes live there, and its eval
    /// cases to stay live, as the owner set it with `proofkin standin go-live` (see
    /// [`GoLive`] and [`going_live`]).
    #[serde(default, skip_serializing_if = "GoLive::is_unset")]
    pub go_live: GoLive,
    /// What the drafts of the owner's answers may use besides the thread and the question's
    /// topic: memory, the knowledge base, MCP tools and skills (see [`draft_sources`]).
    #[serde(default, skip_serializing_if = "DraftSources::is_unset")]
    pub draft_sources: DraftSources,
    /// The live places a run of their eval cases sent back to practice, each with why: the
    /// run, its share passed and the cases that failed (see [`going_live::SentBack`]); a
    /// place's goes when it goes live again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sent_back: Vec<going_live::SentBack>,
    /// Fields this version doesn't know, kept as they are.
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

/// The label the stand-in's replies carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Label {
    /// The label; it always ends with `(AI)`.
    pub text: String,
    /// Whether [`AI_SUFFIX`] was added to the owner's label.
    pub ai_added: bool,
    /// Whether it is the default label (the owner set none).
    pub default: bool,
}

impl Label {
    /// The label as `proofkin standin` prints it, saying when it is the default or when
    /// " (AI)" was added.
    pub fn describe(&self) -> String {
        let text = &self.text;
        if self.default {
            format!("{text:?}, the default")
        } else if self.ai_added {
            format!("{text:?}, with {AI_SUFFIX:?} added because a label must say it is an AI")
        } else {
            format!("{text:?}")
        }
    }
}

/// Whether `label` ends with the exact `(AI)` marker after trimming whitespace.
pub fn says_ai(label: &str) -> bool {
    label.trim().ends_with(AI_SUFFIX.trim_start())
}

/// The owner's name, as the stand-in names them in its replies, its default label, its digest
/// and Try it: the name they gave themselves (`proofkin profile set name`), else the display
/// name of the profile's Work IQ account, else the profile's name (see
/// [`Profile::display_name`]).
pub fn owner_name(profile: &Profile) -> String {
    profile.display_name()
}

/// Why the stand-in would not answer now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Inactive {
    /// It is off.
    Off,
    /// The owner is not away.
    NotAway,
    /// It has no topics to answer from yet.
    NoTopics,
}

impl Inactive {
    /// The reason in words.
    pub fn reason(self) -> &'static str {
        match self {
            Self::Off => "it is off",
            Self::NotAway => "you are not away",
            Self::NoTopics => "it has no topics yet",
        }
    }
}

impl StandIn {
    /// The configuration at `path`, or the defaults when there is none.
    pub fn load(path: &Path) -> Result<Self> {
        Self::load_with_text(path).map(|(standin, _)| standin)
    }

    fn load_with_text(path: &Path) -> Result<(Self, Option<String>)> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok((Self::default(), None));
            }
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        let standin =
            serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        Ok((standin, Some(text)))
    }

    /// Writes the configuration to `path` atomically, readable by the owner only.
    pub fn save(&self, path: &Path) -> Result<()> {
        Self::write_json(path, self)
    }

    fn write_json(path: &Path, config: &impl Serialize) -> Result<()> {
        let mut text = serde_json::to_string_pretty(config)?;
        text.push('\n');
        crate::store::write_atomic_private(path, text.as_bytes())
    }

    /// Loads the configuration at `path`, changes it with `change` and saves it, holding its
    /// lock, so changes from separate processes never overwrite each other. Returns it as
    /// saved; when `change` fails, nothing is saved. A change that leaves the stand-in off
    /// deletes the Teams chat watcher's checkpoints (see [`chats`]). The settings history
    /// records what it changed as Proofkin's own change: [`StandIn::update_from`] says who
    /// made it.
    pub fn update(path: &Path, change: impl FnOnce(&mut StandIn) -> Result<()>) -> Result<Self> {
        Self::update_from(path, &Origin::automatic(), change)
    }

    /// [`StandIn::update`], recording each setting it changes in the settings history as made
    /// by `origin` (see [`history`]).
    pub fn update_from(
        path: &Path,
        origin: &Origin,
        change: impl FnOnce(&mut StandIn) -> Result<()>,
    ) -> Result<Self> {
        Self::update_with(path, origin, change, |standin, _| standin.save(path))
            .map(|(standin, ())| standin)
    }

    fn update_with<T>(
        path: &Path,
        origin: &Origin,
        change: impl FnOnce(&mut Self) -> Result<T>,
        save: impl FnOnce(&Self, Option<&str>) -> Result<()>,
    ) -> Result<(Self, T)> {
        let _lock = crate::store::FileLock::acquire(path)?;
        let (mut standin, text) = Self::load_with_text(path)?;
        let before = history::values(&standin);
        let result = change(&mut standin)?;
        save(&standin, text.as_deref())?;
        if let Some(dir) = path.parent() {
            settings_history::record(dir, origin, &before, &history::values(&standin));
        }
        if !standin.enabled {
            chats::forget(&path.with_file_name(chats::FILE))?;
        }
        Ok((standin, result))
    }

    /// Changes the configuration at `path` with `change`, as [`StandIn::update`] does, but
    /// writes only the fields `keys` into an existing file, leaving its other settings as
    /// written, including omitted defaults. Returns it as changed, and what `change` returned.
    pub fn update_keys<T>(
        path: &Path,
        keys: &[&str],
        change: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<(Self, T)> {
        Self::update_keys_from(path, &Origin::automatic(), keys, change)
    }

    /// [`StandIn::update_keys`], recording each setting it changes as made by `origin`.
    pub fn update_keys_from<T>(
        path: &Path,
        origin: &Origin,
        keys: &[&str],
        change: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<(Self, T)> {
        Self::update_with(path, origin, change, |standin, text| {
            let Some(text) = text else {
                return standin.save(path);
            };
            let mut file: Map<String, Value> = serde_json::from_str(text)
                .with_context(|| format!("parsing {}", path.display()))?;
            let Value::Object(saved) = serde_json::to_value(standin)? else {
                bail!("the stand-in's configuration isn't a JSON object");
            };
            for &key in keys {
                match saved.get(key) {
                    Some(value) => file.insert(key.to_owned(), value.clone()),
                    None => file.remove(key),
                };
            }
            Self::write_json(path, &file)
        })
    }

    /// Sets the owner's label, trimmed; an empty one goes back to the default. It must be one
    /// line. One that doesn't end with `(AI)` is kept as given and gets [`AI_SUFFIX`] when
    /// used (see [`StandIn::label_for`]).
    pub fn set_label(&mut self, text: &str) -> Result<()> {
        let text = text.trim();
        ensure!(
            !text.chars().any(char::is_control),
            "a label is one line of text"
        );
        self.label = (!text.is_empty()).then(|| text.to_owned());
        Ok(())
    }

    /// The label replies carry, for an owner called `owner`: "*owner*'s stand-in (AI)" by
    /// default, or the owner's label, with [`AI_SUFFIX`] added when it doesn't end with `(AI)`.
    pub fn label_for(&self, owner: &str) -> Label {
        let label = self.label.as_deref().unwrap_or_default().trim();
        if label.is_empty() {
            Label {
                text: format!("{owner}'s stand-in{AI_SUFFIX}"),
                ai_added: false,
                default: true,
            }
        } else if says_ai(label) {
            Label {
                text: label.to_owned(),
                ai_added: false,
                default: false,
            }
        } else {
            Label {
                text: format!("{label}{AI_SUFFIX}"),
                ai_added: true,
                default: false,
            }
        }
    }

    /// The label replies carry, with the name of `profile`'s owner (see [`owner_name`]).
    pub fn label(&self, profile: &Profile) -> Label {
        self.label_for(&owner_name(profile))
    }

    /// Sets the model that routes questions and answers them, trimmed: a model's name, or
    /// `default` (or nothing) for the profile's default model.
    pub fn set_model(&mut self, model: &str) -> Result<()> {
        let model = model.trim();
        if model.is_empty() || model.eq_ignore_ascii_case("default") {
            self.model = None;
            return Ok(());
        }
        crate::models::check_name(model)?;
        self.model = Some(model.to_owned());
        Ok(())
    }

    /// The model in words: its name, or "the profile's default model".
    pub fn describe_model(&self) -> String {
        match &self.model {
            Some(model) => model.clone(),
            None => "the profile's default model".to_owned(),
        }
    }

    /// Sets the stand-in agent, trimmed: the name of a factory agent of `profile` whose
    /// active release it can use (see [`agent_release`]), or `default` (or nothing) for the
    /// built-in instructions. Returns the release it uses, if any; an agent it can't use is
    /// refused, saying why, and nothing changes.
    pub fn set_agent(&mut self, profile: &Profile, name: &str) -> Result<Option<AgentRelease>> {
        let name = name.trim();
        if name.is_empty() || name.eq_ignore_ascii_case("default") {
            self.agent = None;
            return Ok(None);
        }
        let release = agent_release(profile, name)?;
        self.agent = Some(name.to_owned());
        Ok(Some(release))
    }

    /// The stand-in agent in words, as `proofkin standin show` names it: none, with the
    /// built-in instructions; the agent and the release it uses, with its model; or why it
    /// can't be used, so the stand-in takes a message.
    pub fn describe_agent(&self, profile: &Profile) -> String {
        match &self.agent {
            None => "none: it answers by the built-in instructions, the stand-in template's \
                     (Teams replies will need a stand-in agent release that passed its evals)"
                .to_owned(),
            Some(name) => match agent_release(profile, name) {
                Ok(release) => format!(
                    "{}, its active release: its instructions, on {}",
                    release.describe(),
                    release.route
                ),
                Err(e) => format!(
                    "{name}: it can't be used, so the stand-in takes a message: {}",
                    brief_error(&e)
                ),
            },
        }
    }

    /// What answers for the stand-in: with a stand-in agent, its active release's
    /// instructions, on its model and reasoning effort, on that provider, which `profile`
    /// must be signed in to and allow (see [`agent_release`]); without one, the built-in
    /// instructions, [`INSTRUCTIONS`], on the model [`StandIn::model_for`] picks. Fails,
    /// saying why, when none can answer: an agent it can't use doesn't fall back to the
    /// built-in instructions.
    pub fn answerer(&self, profile: &Profile) -> Result<Answerer> {
        let Some(name) = &self.agent else {
            let (provider, model) = self.model_for(profile)?;
            return Ok(Answerer {
                provider,
                model,
                effort: None,
                agent: None,
            });
        };
        let release = agent_release(profile, name)
            .with_context(|| format!("the stand-in agent {name} can't be used"))?;
        let route = &release.route;
        let provider = crate::plan_draft::provider_for(profile, Some(route.provider))
            .with_context(|| format!("{} runs on {route}", release.describe()))?;
        let choice = crate::models::choice(&profile.models(), provider);
        let model = choice
            .pick(route.model.as_deref())
            .with_context(|| format!("{} runs on {route}", release.describe()))?;
        let effort = choice
            .pick_effort(route.effort.as_deref())
            .with_context(|| format!("{} runs on {route}", release.describe()))?;
        Ok(Answerer {
            provider,
            model,
            effort,
            agent: Some(release),
        })
    }

    /// How long the log keeps a question, in days: what the owner set, from 1 to
    /// [`MAX_RETENTION_DAYS`] (a hand-edited value outside that is taken as the nearest), or
    /// else [`DEFAULT_RETENTION_DAYS`].
    pub fn retention(&self) -> u32 {
        self.retention_days
            .unwrap_or(DEFAULT_RETENTION_DAYS)
            .clamp(1, MAX_RETENTION_DAYS)
    }

    /// [`StandIn::retention`] in seconds.
    pub fn retention_secs(&self) -> u64 {
        u64::from(self.retention()) * DAY_SECS
    }

    /// Sets how long the log keeps a question: `days`, from 1 to [`MAX_RETENTION_DAYS`].
    pub fn set_retention(&mut self, days: u32) -> Result<()> {
        ensure!(
            (1..=MAX_RETENTION_DAYS).contains(&days),
            "a retention is 1 to {MAX_RETENTION_DAYS} days, not {days}"
        );
        self.retention_days = Some(days);
        Ok(())
    }

    /// The retention in words: "30 days, the default", then that a taken message stays in the
    /// queue until the owner marks it done, for at most [`log::QUEUE_DAYS`] days.
    pub fn describe_retention(&self) -> String {
        let days = self.retention();
        let unit = if days == 1 { "day" } else { "days" };
        let default = if self.retention_days.is_none() {
            ", the default"
        } else {
            ""
        };
        format!(
            "{days} {unit}{default}: a taken message stays in the queue until you mark it \
             done, for at most {} days",
            log::QUEUE_DAYS
        )
    }

    /// The `status-message` setting in words, and when the stand-in set its Teams status
    /// message, if it did and it may still be there.
    pub fn describe_status_message(&self, profile: &Profile) -> String {
        if !self.status_message {
            return format!(
                "off: your Teams status message is left as it is; to set it while you are \
                 away: proofkin standin status-message on --profile {}",
                profile.name
            );
        }
        let text = format!(
            "on: while you are away, it sets your Teams status message to \"{}\" (just \"Out.\" \
             when the end isn't known), only when you have none, and clears it when you are \
             back if it is still its own",
            status::text(Some("<date>"))
        );
        match status::Kept::load(&status::path(profile)) {
            Ok(status::Kept { set: Some(set), .. }) => {
                format!(
                    "{text}; it set it {}",
                    away::time_in(set.at, &chrono::Local)
                )
            }
            Ok(_) => text,
            Err(e) => format!("{text}; {e:#}"),
        }
    }

    /// The stand-in agent release Teams replies need: the active release of the stand-in
    /// agent, which passed the stand-in's evals (see [`agent_release`]). Fails, saying why
    /// and what to run, without a stand-in agent or one it can use.
    pub fn teams_release(&self, profile: &Profile) -> Result<AgentRelease> {
        let p = &profile.name;
        let Some(name) = &self.agent else {
            bail!(
                "Teams replies need a stand-in agent release that passed its evals, and the \
                 stand-in has no agent: draft one from the {TEMPLATE} template, evaluate it, \
                 release it and set it (proofkin standin agent <name> --profile {p})"
            );
        };
        agent_release(profile, name).with_context(|| {
            format!(
                "Teams replies need a stand-in agent release that passed its evals, and the \
                 stand-in agent {name} has none it can use"
            )
        })
    }

    /// Turns posting replies in Teams on or off (off: the dry run), forgetting that the
    /// tenant refused a reply. Turning it on needs a stand-in agent release that passed its
    /// evals (see [`StandIn::teams_release`]): it is refused, saying why, otherwise, and
    /// nothing changes.
    pub fn set_teams_replies(&mut self, profile: &Profile, on: bool) -> Result<()> {
        if on {
            self.teams_release(profile)?;
        }
        self.teams_replies = on;
        self.teams_replies_refused = None;
        Ok(())
    }

    /// The `teams replies` setting in words, as `proofkin standin show` says it: on, off (the
    /// dry run), or turned off because the tenant's Work IQ refused a reply, with what the
    /// admin must allow.
    pub fn describe_teams_replies(&self, profile: &Profile) -> String {
        let p = &profile.name;
        if self.teams_replies {
            return "on: while you are away, it posts each reply in your Teams chat, quoting \
                    the question, or in its thread in a watched channel"
                .to_owned();
        }
        match self.teams_replies_refused {
            Some(at) => format!(
                "off: the tenant's Work IQ refused a reply on {} (HTTP 403), so the stand-in \
                 turned replies off. Your admin must allow Work IQ's do_action and \
                 create_entity (and call_function for channels); then: proofkin standin teams \
                 replies on --profile {p}",
                away::time_in(at, &chrono::Local)
            ),
            None => format!(
                "off: a dry run: it reads your Teams chats and decides, but posts nothing; to \
                 post its replies: proofkin standin teams replies on --profile {p}"
            ),
        }
    }

    /// The provider and the model the stand-in routes questions and answers them with: the
    /// first provider `profile` is signed in to (Copilot, Claude, then Codex), with the model
    /// `proofkin standin model` set, or else the profile's default model for that provider
    /// (none: the provider's own). Fails, saying why, when the profile isn't signed in to a
    /// provider or doesn't allow the model.
    pub fn model_for(&self, profile: &Profile) -> Result<(Provider, Option<String>)> {
        let Some(provider) = crate::plan_draft::signed_in(profile).first().copied() else {
            bail!(
                "the profile isn't signed in to a provider: proofkin auth login copilot \
                 --profile {}",
                profile.name
            );
        };
        let choice = crate::models::choice(&profile.models(), provider);
        let model = choice.pick(self.model.as_deref())?;
        Ok((provider, model))
    }

    /// Sets the escalation contact: `name`, and maybe their Teams user (an email address or a
    /// Teams user ID). The contact's fields this version doesn't know are kept.
    pub fn set_escalation(&mut self, name: &str, teams_user: Option<&str>) -> Result<()> {
        let name = name.trim();
        ensure!(!name.is_empty(), "give the escalation contact's name");
        ensure!(
            !name.chars().any(char::is_control),
            "a name is one line of text"
        );
        let teams_user = teams_user.map(person).transpose()?;
        let contact = self.escalation.get_or_insert_with(Escalation::default);
        contact.name = name.to_owned();
        contact.teams_user = teams_user;
        Ok(())
    }

    /// The sensitivity labels of the Microsoft 365 content the stand-in's askers may get:
    /// [`DEFAULT_LABELS`] unless the owner set them (see [`StandIn::set_labels`]), each once
    /// whatever its case. `unlabeled` allows content Work IQ says has no label. Content
    /// without label information never goes to an asker, so `unknown`, in a file changed by
    /// hand, allows nothing.
    pub fn labels(&self) -> Vec<String> {
        let Some(labels) = &self.labels else {
            return DEFAULT_LABELS.into_iter().map(str::to_owned).collect();
        };
        let known: Vec<String> = labels
            .iter()
            .filter(|label| !label.trim().eq_ignore_ascii_case(UNKNOWN))
            .cloned()
            .collect();
        union_labels(&[], &known)
    }

    /// Sets the sensitivity labels of the Microsoft 365 content the stand-in's askers may get,
    /// widening or narrowing them: label names, at least one, trimmed and each kept once
    /// whatever its case (`unlabeled` allows content Work IQ says has no label). It refuses
    /// `unknown`, which stands for content without label information, and `off`, `*` and
    /// `all`: the limit can't be turned off. The topics are kept, also those whose knowledge
    /// holds labels no longer allowed: they only take messages (see
    /// [`StandIn::topics_not_allowed`]).
    pub fn set_labels(&mut self, names: &[String]) -> Result<()> {
        for name in names {
            let name = name.trim();
            ensure!(
                !name.chars().any(char::is_control),
                "a label name is one line of text, not {name:?}"
            );
            ensure!(
                name != "*" && !name.eq_ignore_ascii_case("all"),
                "the labels can't include '{name}': name the sensitivity labels askers may get \
                 one by one, like General,Public"
            );
        }
        let grant = match M365Grant::from_labels(names, false) {
            Ok(grant) => grant,
            Err(M365GrantError::Unknown(label)) => bail!(
                "the labels can't include '{label}': it stands for Microsoft 365 content without \
                 label information, whose sensitivity isn't known, so no asker gets it"
            ),
            Err(M365GrantError::Off(label)) => bail!(
                "the labels can't include '{label}': it isn't a label name, and the label limit \
                 can't be turned off"
            ),
            Err(M365GrantError::NoLabels) => bail!(
                "give at least one label name, like General,Public (unlabeled allows content \
                 Work IQ says has no label)"
            ),
        };
        self.labels = Some(grant.labels);
        Ok(())
    }

    /// The sensitivity labels in words: "General, Public, the default: askers get Microsoft
    /// 365 content only with these sensitivity labels".
    pub fn describe_labels(&self) -> String {
        let labels = self.labels();
        if labels.is_empty() {
            return "none: askers get no Microsoft 365 content".to_owned();
        }
        let default = if self.labels.is_none() {
            ", the default"
        } else {
            ""
        };
        format!(
            "{}{default}: askers get Microsoft 365 content only with these sensitivity labels",
            labels.join(", ")
        )
    }

    /// The topics whose knowledge in `kb` holds Microsoft 365 content the stand-in's askers
    /// may not get, or can't be read, each with why (see [`Topic::not_allowed`]). They only
    /// take messages until the labels allow that content, their knowledge can be read, or
    /// they get other knowledge.
    pub fn topics_not_allowed(&self, kb: &KnowledgeBase) -> Vec<(&Topic, NotAllowed)> {
        let labels = self.labels();
        self.topics
            .iter()
            .filter_map(|topic| Some((topic, topic.not_allowed(kb, &labels)?)))
            .collect()
    }

    /// The topics that answer from the knowledge base topic `knowledge`, each with whether it
    /// only takes messages without it, until it is changed: none of its other knowledge is in
    /// `kb` and it has no MCP tools, so it has nothing left to answer from.
    pub fn topics_answering_from(
        &self,
        knowledge: &str,
        kb: &KnowledgeBase,
    ) -> Vec<(&Topic, bool)> {
        let known = kb.names();
        self.topics
            .iter()
            .filter(|topic| topic.knowledge.iter().any(|name| name == knowledge))
            .map(|topic| {
                let left = topic
                    .knowledge
                    .iter()
                    .any(|name| name != knowledge && known.contains(name));
                (topic, !left && topic.mcp.is_empty())
            })
            .collect()
    }

    /// Why the stand-in would not answer now (empty when it would): it is off, the owner is
    /// not away by the setting alone (`auto` counts as not away here; see
    /// [`StandIn::inactive_when`]), or it has no topics yet.
    pub fn inactive(&self) -> Vec<Inactive> {
        [
            (!self.enabled).then_some(Inactive::Off),
            (!self.away.is_away()).then_some(Inactive::NotAway),
            self.topics.is_empty().then_some(Inactive::NoTopics),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// Whether the stand-in would answer now, and if not, why: "would be active now", or
    /// "would not be active now: it is off, you are not away".
    pub fn activity(&self) -> String {
        let why = self.inactive();
        if why.is_empty() {
            return "would be active now".to_owned();
        }
        let reasons: Vec<&str> = why.into_iter().map(Inactive::reason).collect();
        format!("would not be active now: {}", reasons.join(", "))
    }

    /// Whether the agent should be polling the owner's Teams chats at `now` (see [`chats`]):
    /// the stand-in is on and either answers somewhere always (see
    /// [`StandIn::listens_always`]) or the owner is away as `absence` says, or, with `away
    /// auto`, as the last read of their automatic replies says, however old it is, since an
    /// hour after it the owner counts as not away, as when the agent isn't running.
    pub fn should_poll(&self, profile: &Profile, absence: &away::Absence, now: i64) -> bool {
        let by_last_read = || {
            self.away == Away::Auto
                && away::State::load(&away::path(profile))
                    .ok()
                    .and_then(|state| state.read)
                    .is_some_and(|read| read.replies.on_at(now))
        };
        self.enabled && (absence.away || self.listens_always() || by_last_read())
    }

    /// Whether an answer's reply says how sure the stand-in is, in a word with its sources:
    /// on unless the owner turned it off.
    pub fn shows_confidence_label(&self) -> bool {
        self.confidence_label.unwrap_or(true)
    }

    /// What `proofkin standin show` says of the confidence score: whether answers carry the
    /// confidence label, and the thresholds that apply where no topic or place sets them.
    pub fn describe_confidence(&self) -> String {
        let label = if self.shows_confidence_label() {
            "label on: an answer says how sure it is in a word, like \"High confidence · from 2 \
             sources\""
        } else {
            "label off: answers don't say how sure it is"
        };
        format!(
            "{label}; post at {}, draft at {} unless a topic or a place sets them",
            confidence::DEFAULT_POST_AT,
            confidence::DEFAULT_DRAFT_AT
        )
    }

    /// What `proofkin standin show` prints: the configuration, when the agent last polled the
    /// owner's Teams chats and when it wasn't running (see [`polls`]), the sensitivity labels its
    /// askers may get and the never-answer subjects included, with each topic (see
    /// [`Topic::describe`]) and a warning for each whose knowledge holds content they may not
    /// get, or can't be read, and the watched Teams channels, a warning for each live place and
    /// topic where the Rule of Two holds answers (see [`rule_of_two::warnings`]), then, while
    /// the agent should poll, a warning unless it runs as a sign-in service (see
    /// [`hosting_warning`]), and
    /// whether the stand-in would be active now, and if not, why and what changes that.
    pub fn describe(&self, profile: &Profile) -> String {
        let name = &profile.name;
        let state = if self.enabled { "on" } else { "off" };
        let mut text = format!("profile '{name}': the stand-in is {state}\n");
        let escalation = match &self.escalation {
            Some(contact) => contact.describe(),
            None => "none".to_owned(),
        };
        let topics = if self.topics.is_empty() {
            "none yet".to_owned()
        } else {
            let names: Vec<&str> = self.topics.iter().map(|t| t.name.as_str()).collect();
            names.join(", ")
        };
        let absence = away::Absence::now(self.away, profile);
        let now = chrono::Local::now().timestamp();
        let polling = self.should_poll(profile, &absence, now);
        let polls = match polls::Polls::load(&polls::path(profile)) {
            Ok(polls) => {
                let read = polls.describe_read(self, &chrono::Local);
                polls.describe_at(now, polling, &chrono::Local) + &read
            }
            Err(e) => format!("{e:#}"),
        };
        let model = match &self.agent {
            Some(_) => "the stand-in agent release's (see agent)".to_owned(),
            None => self.describe_model(),
        };
        for (field, value) in [
            ("away", absence.shown.clone()),
            ("polls", polls),
            ("status", self.describe_status_message(profile)),
            ("teams", self.describe_teams_replies(profile)),
            ("digest", digest::describe_setting(self, profile)),
            ("label", self.label(profile).describe()),
            ("confidence", self.describe_confidence()),
            ("reactions", self.describe_reactions(name)),
            (
                "away line",
                self.describe_away_message(&owner_name(profile)),
            ),
            ("audience", self.audience.describe()),
            ("escalation", escalation),
            ("limits", self.limits.describe()),
            ("go live", self.go_live.describe()),
            ("drafts", self.draft_sources.describe()),
            ("agent", self.describe_agent(profile)),
            ("model", model),
            ("retention", self.describe_retention()),
            ("labels", self.describe_labels()),
            ("never", self.describe_never()),
        ] {
            text.push_str(&format!("  {field:<11} {value}\n"));
        }
        for subject in self.never_subjects() {
            text.push_str(&format!("    {subject}\n"));
        }
        text.push_str(&format!("  topics      {topics}\n"));
        let kb = profile.knowledge();
        let labels = self.labels();
        for topic in &self.topics {
            for line in describe_topic(topic, &kb, &labels).lines() {
                text.push_str(&format!("    {line}\n"));
            }
        }
        text.push_str(&format!("  channels    {}\n", self.describe_channels()));
        text.push_str(&format!("  teams       {}\n", self.describe_teams()));
        text.push_str(&format!("  chats       {}\n", self.describe_chats()));
        text.push_str(&format!(
            "  mentions    {}\n",
            self.describe_mention_names()
        ));
        for warning in rule_of_two::warnings(self) {
            text.push_str(&format!("{warning}\n"));
        }
        let why = self.inactive_when(&absence);
        if let Some(hosting) = polling.then(|| hosting_warning(profile)).flatten() {
            text.push_str(&format!("{hosting}\n"));
        }
        if why.is_empty() {
            text.push_str("it would be active now\n");
        } else {
            text.push_str("it would not be active now:\n");
        }
        for reason in why {
            let fix = match reason {
                Inactive::Off => format!("to turn it on: proofkin standin on --profile {name}"),
                Inactive::NotAway => {
                    format!("to say you are: proofkin standin away on --profile {name}")
                }
                Inactive::NoTopics => format!("to add one: {}", add_topic_command(name)),
            };
            text.push_str(&format!("  - {}; {fix}\n", reason.reason()));
        }
        text
    }

    /// Adds `topic` once it passes [`Topic::check`] against `profile` and its knowledge can be
    /// read and holds only Microsoft 365 content the stand-in's askers may get (see
    /// [`StandIn::labels`]), whatever its mode, or replaces the topic of that name (whatever
    /// its case), keeping its place, its sources (see [`sources`]), whose knowledge base topics
    /// it still answers from while they exist, and the fields this version doesn't know.
    /// Returns whether it replaced one; when a check fails, nothing changes.
    pub fn add_topic(&mut self, profile: &Profile, topic: Topic) -> Result<bool> {
        self.add_topic_via(profile, topic, Via::Cli)
    }

    /// [`StandIn::add_topic`] for a topic added or changed `via` the command line or the web
    /// UI: from the web UI, no refusal names a command line option or command, and a topic
    /// may have no knowledge and no sources yet (see [`Via::Web`]).
    pub fn add_topic_via(&mut self, profile: &Profile, mut topic: Topic, via: Via) -> Result<bool> {
        let same = |old: &Topic| old.name.eq_ignore_ascii_case(&topic.name);
        let index = self.topics.iter().position(same);
        if let Some(index) = index {
            topic.sources = self.topics[index].sources.clone();
            let known = profile.knowledge().names();
            for source in &topic.sources {
                let name = &source.knowledge;
                if known.contains(name) && !topic.knowledge.contains(name) {
                    topic.knowledge.push(name.clone());
                }
            }
        }
        topic.check_via(profile, via)?;
        self.check_labels(profile, &topic, via)?;
        match index {
            Some(index) => {
                let old = &mut self.topics[index];
                let mut other = std::mem::take(&mut old.other);
                other.append(&mut topic.other);
                topic.other = other;
                *old = topic;
                Ok(true)
            }
            None => {
                self.topics.push(topic);
                Ok(false)
            }
        }
    }

    /// Fails unless `topic`'s knowledge holds only Microsoft 365 content the stand-in's
    /// askers may get (see [`Topic::not_allowed`]), naming the knowledge base topic and the
    /// labels, or saying it holds content without label information, which no labels allow,
    /// or that it couldn't be read, and why, which counts as holding content they may not get.
    /// Added `via` the web UI, it says where on the page the labels are allowed.
    fn check_labels(&self, profile: &Profile, topic: &Topic, via: Via) -> Result<()> {
        let allowed = self.labels();
        let Some(not_allowed) = topic.not_allowed(&profile.knowledge(), &allowed) else {
            return Ok(());
        };
        let why = not_allowed.describe();
        let labels = match not_allowed {
            NotAllowed::Labels { labels, .. } => labels,
            NotAllowed::NoLabelInformation { .. } => bail!("{why}. Give the topic other knowledge"),
            NotAllowed::Unreadable { .. } => {
                bail!("{why}. Try again once it can be read, or give the topic other knowledge")
            }
        };
        let mut allow = union_labels(&allowed, &labels).join(",");
        if via == Via::Web {
            bail!(
                "{why}: the stand-in allows {}. Give the topic other knowledge, or allow those \
                 labels in Who and limits, under Sensitivity labels askers may get: {}",
                or_none(&allowed),
                allow.replace(',', ", ")
            )
        }
        if allow.contains(char::is_whitespace) {
            allow = format!("\"{allow}\"");
        }
        bail!(
            "{why}: the stand-in allows {}. Give the topic other knowledge, or allow those \
             labels with: proofkin standin labels {allow} --profile {}",
            or_none(&allowed),
            profile.name
        )
    }

    /// Removes the topic called `name` (whatever its case) and returns it. It leaves the
    /// places the owner listed whose pick named it, which note that it did (see
    /// [`StandIn::leave_places`]): one left with no topic only takes messages.
    pub fn remove_topic(&mut self, name: &str) -> Result<Topic> {
        let name = name.trim();
        let index = self
            .topics
            .iter()
            .position(|topic| topic.name.eq_ignore_ascii_case(name))
            .with_context(|| {
                format!("the stand-in has no topic '{name}' (see proofkin standin topic list)")
            })?;
        let removed = self.topics.remove(index);
        self.leave_places(&removed.name);
        Ok(removed)
    }

    /// Sets the thresholds and the freshness of the topic called `name` (whatever its case)
    /// that are given, `post_at`, `draft_at` and `fresh_days`, keeping the rest of the topic;
    /// with `clear`, it goes back to the defaults for all three instead. Refused, changing
    /// nothing, for a topic the stand-in doesn't have, thresholds above 100 or crossed (see
    /// [`confidence::Thresholds::check`]) and a freshness of 0 days or more than
    /// [`confidence::MAX_FRESH_DAYS`]. Returns the topic as changed.
    pub fn set_topic_confidence(
        &mut self,
        name: &str,
        post_at: Option<u8>,
        draft_at: Option<u8>,
        fresh_days: Option<u32>,
        clear: bool,
    ) -> Result<&Topic> {
        let name = name.trim();
        let topic = self
            .topics
            .iter_mut()
            .find(|topic| topic.name.eq_ignore_ascii_case(name))
            .with_context(|| {
                format!("the stand-in has no topic '{name}' (see proofkin standin topic list)")
            })?;
        let mut changed = topic.clone();
        if clear {
            changed.post_at = None;
            changed.draft_at = None;
            changed.fresh_days = None;
        } else {
            changed.post_at = post_at.or(changed.post_at);
            changed.draft_at = draft_at.or(changed.draft_at);
            changed.fresh_days = fresh_days.or(changed.fresh_days);
        }
        changed.check_confidence().map_err(|(_, e)| e)?;
        *topic = changed;
        Ok(topic)
    }

    /// Sets the tone of the replies from the topic called `name` (whatever its case) and its
    /// style note, keeping the rest of the topic: `tone` when given (`Some(None)` goes back to
    /// none: the place's, or professional), `style` when given (empty for none). Refused,
    /// changing nothing, for a topic the stand-in doesn't have, and a style note of more than
    /// one line or longer than [`MAX_STYLE_CHARS`] characters. Returns the topic as changed.
    pub fn set_topic_tone(
        &mut self,
        name: &str,
        tone: Option<Option<Tone>>,
        style: Option<&str>,
    ) -> Result<&Topic> {
        let name = name.trim();
        let topic = self
            .topics
            .iter_mut()
            .find(|topic| topic.name.eq_ignore_ascii_case(name))
            .with_context(|| {
                format!("the stand-in has no topic '{name}' (see proofkin standin topic list)")
            })?;
        let tone = tone.unwrap_or(topic.tone);
        let style = match style {
            Some(style) => style.to_owned(),
            None => topic.style.clone().unwrap_or_default(),
        };
        let changed = topic.clone().with_tone(tone, &style);
        changed.check_style()?;
        *topic = changed;
        Ok(topic)
    }

    /// What `proofkin standin topic list` prints: how many topics the stand-in has and each
    /// one (see [`Topic::describe`]) with a warning when its knowledge holds Microsoft 365
    /// content the stand-in's askers may not get, or can't be read, or how to add one.
    pub fn describe_topics(&self, profile: &Profile) -> String {
        let name = &profile.name;
        let mut text = match self.topics.len() {
            0 => {
                return format!(
                    "profile '{name}': the stand-in has no topics yet; to add one: {}\n",
                    add_topic_command(name)
                );
            }
            1 => format!("profile '{name}': the stand-in has 1 topic\n"),
            count => format!("profile '{name}': the stand-in has {count} topics\n"),
        };
        let kb = profile.knowledge();
        let labels = self.labels();
        for topic in &self.topics {
            text.push_str(&describe_topic(topic, &kb, &labels));
        }
        text
    }

    /// The subjects the stand-in never answers, taking a message for the owner instead:
    /// [`DEFAULT_NEVER`] unless the owner changed them, trimmed and each once whatever its
    /// case, in order. A question that mentions one (see [`mentions`]) gets the take-a-message
    /// reply before any model sees it (see [`StandIn::judge`]).
    pub fn never_subjects(&self) -> Vec<String> {
        let Some(subjects) = &self.never else {
            return DEFAULT_NEVER.into_iter().map(str::to_owned).collect();
        };
        let mut kept: Vec<String> = Vec::new();
        for subject in subjects {
            let subject = subject.trim();
            if !subject.is_empty() && !kept.iter().any(|old| same_subject(old, subject)) {
                kept.push(subject.to_owned());
            }
        }
        kept
    }

    /// Adds `subject`, one line of text, trimmed, to the never-answer subjects (see
    /// [`StandIn::never_subjects`]). Returns it as the list has it, and whether it was added:
    /// a subject the list has already, whatever its case, changes nothing.
    pub fn add_never(&mut self, subject: &str) -> Result<(String, bool)> {
        let subject = subject.trim();
        ensure!(
            !subject.is_empty(),
            "give the subject the stand-in should never answer, like \"travel plans\""
        );
        ensure!(
            !subject.chars().any(char::is_control),
            "a never-answer subject is one line of text, not {subject:?}"
        );
        let mut subjects = self.never_subjects();
        if let Some(old) = subjects.iter().find(|old| same_subject(old, subject)) {
            return Ok((old.clone(), false));
        }
        subjects.push(subject.to_owned());
        self.never = Some(subjects);
        Ok((subject.to_owned(), true))
    }

    /// Removes `subject` (whatever its case) from the never-answer subjects and returns it as
    /// the list had it. The list stays in the file from then on, even empty, so a default
    /// subject the owner removed doesn't come back.
    pub fn remove_never(&mut self, subject: &str) -> Result<String> {
        let subject = subject.trim();
        ensure!(
            !subject.is_empty(),
            "give the subject to remove (see proofkin standin never list)"
        );
        let mut subjects = self.never_subjects();
        let index = subjects
            .iter()
            .position(|old| same_subject(old, subject))
            .with_context(|| {
                format!(
                    "the stand-in's never-answer list has no subject \"{subject}\" (see proofkin \
                     standin never list)"
                )
            })?;
        let removed = subjects.remove(index);
        self.never = Some(subjects);
        Ok(removed)
    }

    /// The never-answer subjects in words: "6 subjects, the default: it takes a message for
    /// you instead of answering questions about them".
    pub fn describe_never(&self) -> String {
        let default = if self.never.is_none() {
            ", the default"
        } else {
            ""
        };
        match self.never_subjects().len() {
            0 => "none".to_owned(),
            1 => format!(
                "1 subject{default}: it takes a message for you instead of answering questions \
                 about it"
            ),
            count => format!(
                "{count} subjects{default}: it takes a message for you instead of answering \
                 questions about them"
            ),
        }
    }

    /// What `proofkin standin never list` prints: the never-answer subjects (see
    /// [`StandIn::describe_never`]), each on a line of its own, or how to add one.
    pub fn describe_never_list(&self, profile: &Profile) -> String {
        let name = &profile.name;
        let subjects = self.never_subjects();
        if subjects.is_empty() {
            return format!(
                "profile '{name}': the stand-in's never-answer list is empty; to add a subject: \
                 proofkin standin never add \"<subject>\" --profile {name}\n"
            );
        }
        let mut text = format!(
            "profile '{name}': the stand-in's never-answer list has {}\n",
            self.describe_never()
        );
        for subject in subjects {
            text.push_str(&format!("  {subject}\n"));
        }
        text
    }
}

/// Whether two never-answer subjects are the same: trimmed, and compared without case.
fn same_subject(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// Asks the owner of the profile `profile` to confirm turning Teams replies on: prints to
/// `out` what that does and the rules that can't be turned off ([`RULES`]), then, unless
/// `yes` gives the confirmation, asks on `input` when it is a terminal (`interactive`).
/// Fails, saying nothing changed, when the owner doesn't answer yes, or without a terminal to
/// ask on and without `yes`.
pub fn confirm_teams_replies(
    profile: &str,
    yes: bool,
    interactive: bool,
    input: &mut dyn std::io::BufRead,
    out: &mut dyn std::io::Write,
) -> Result<()> {
    writeln!(
        out,
        "With Teams replies on, while you are away the stand-in posts its replies in your Teams \
         chats, quoting each question. These rules can't be turned off:"
    )?;
    for rule in RULES {
        writeln!(out, "  - {rule}")?;
    }
    if yes {
        return Ok(());
    }
    ensure!(
        interactive,
        "nothing changed: there is no terminal to ask for confirmation on; to confirm: proofkin \
         standin teams replies on --yes --profile {profile}"
    );
    write!(out, "Turn on replies in Teams? [y/N] ")?;
    out.flush()?;
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    let answer = answer.trim();
    ensure!(
        ["y", "yes"]
            .iter()
            .any(|yes| answer.eq_ignore_ascii_case(yes)),
        "nothing changed: Teams replies stay as they were"
    );
    Ok(())
}

/// `error` in brief, for a reason: on one line, at most 300 characters.
fn brief_error(error: &anyhow::Error) -> String {
    cut(&one_line(&format!("{error:#}")), 300)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::profile::{WorkIqAccount, WorkIqConnection};

    pub(super) const RELEASE_LINK: &str = "https://wiki.contoso.com/payments/release";

    /// Profile alice in `root`, signed in to Work IQ with `display_name` if given.
    pub(super) fn profile(root: &Path, display_name: Option<&str>) -> Profile {
        let mut profile = Profile::open_in(root, "alice").unwrap();
        profile.config.workiq = display_name.map(|name| WorkIqAccount {
            connection: WorkIqConnection::Hosted {
                tenant: "contoso.onmicrosoft.com".into(),
                client_id: "client".into(),
            },
            upn: "alice@contoso.com".into(),
            display_name: name.into(),
            tenant_id: "tenant".into(),
            added: 0,
        });
        profile
    }

    pub(super) fn people(list: &[&str]) -> Vec<String> {
        list.iter().map(|&text| text.to_owned()).collect()
    }

    pub(super) fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|&text| text.to_owned()).collect()
    }

    /// A topic called `name` that answers from the knowledge base topic payments-release.
    pub(super) fn topic(name: &str) -> Topic {
        let knowledge = strings(&["payments-release"]);
        let about = "The payments release";
        Topic::new(name, about, &knowledge, &[], &[], TopicMode::Answer).unwrap()
    }

    /// The MCP tools `specs` name, as `--mcp` takes them.
    pub(super) fn mcp(specs: &[&str]) -> BTreeMap<String, Vec<String>> {
        parse_mcp(&strings(specs)).unwrap()
    }

    /// Profile alice in `root`'s profiles, with the knowledge base topics payments-release,
    /// onboarding and team-practices, the skill release-notes, and the shared folder app,
    /// whose MCP servers are team-wiki (with all of its tools), tickets (with only get_ticket
    /// and search_tickets) and workiq.
    pub(super) fn profile_with_topics(root: &Path) -> Profile {
        let profile = Profile::open_in(&root.join("profiles"), "alice").unwrap();
        let kb = profile.knowledge();
        for name in ["payments-release", "onboarding", "team-practices"] {
            let mut text = format!("What the team knows about {name}.");
            if name == "payments-release" {
                text.push_str(&format!("\n\n[Release plan]({RELEASE_LINK})"));
            }
            kb.write(name, &text, "").unwrap();
        }
        let notes = "---\ndescription: Write release notes\n---\nKeep them short.\n";
        profile.skills().add("release-notes", notes).unwrap();
        let folder = root.join("app");
        std::fs::create_dir_all(&folder).unwrap();
        profile
            .update_shares(|shares| {
                shares.add("app", &folder, crate::Access::ReadOnly)?;
                let wiki = McpServer::remote("https://wiki.contoso.com/mcp", false);
                shares.add_mcp("app", "team-wiki", wiki)?;
                let mut tickets = McpServer::local("tickets-mcp", Vec::new());
                tickets.tools = strings(&["get_ticket", "search_tickets"]);
                shares.add_mcp("app", "tickets", tickets)?;
                shares.add_mcp("app", "workiq", McpServer::workiq(Vec::new()))
            })
            .unwrap();
        profile
    }

    /// Writes the knowledge base topic `name` of `profile` as Microsoft 365 content marked
    /// with `labels`, as an import marks it (`unknown`: content without label information);
    /// without labels, as content without a label.
    pub(super) fn marked(profile: &Profile, name: &str, labels: &[&str]) {
        let text = format!("What Microsoft 365 says about {name}.");
        let text = crate::knowledge::with_mark(&text, &strings(labels));
        profile.knowledge().write(name, &text, "").unwrap();
    }

    /// Without a standin.json, the stand-in is off, away is auto (which counts as not away),
    /// it answers everyone, has no escalation contact, allows 5 replies a day per asker with
    /// a 10-minute chat cooldown, and has the default label; loading writes nothing.
    #[test]
    fn without_a_file_the_defaults_apply() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let standin = StandIn::load(&path).unwrap();
        assert_eq!(standin, StandIn::default());
        assert!(!standin.enabled);
        assert_eq!(standin.away, Away::Auto);
        assert!(!standin.away.is_away());
        assert!(standin.audience.everyone);
        assert!(standin.audience.allow.is_empty() && standin.audience.deny.is_empty());
        assert_eq!(standin.audience.describe(), "everyone");
        assert_eq!(standin.escalation, None);
        assert_eq!(standin.limits.per_asker_per_day(), 5);
        assert_eq!(standin.limits.cooldown_secs(), 600);
        assert_eq!(
            standin.limits.describe(),
            "5 replies a day per asker, and at least 10m between two replies in a chat"
        );
        assert_eq!(
            standin.label_for("Alice Smith"),
            Label {
                text: "Alice Smith's stand-in (AI)".into(),
                ai_added: false,
                default: true,
            }
        );
        assert_eq!(
            standin.inactive(),
            [Inactive::Off, Inactive::NotAway, Inactive::NoTopics]
        );
        assert!(!path.exists(), "loading wrote the file");
        assert_eq!(
            serde_json::to_value(standin).unwrap(),
            json!({
                "enabled": false,
                "away": "auto",
                "audience": {"everyone": true, "allow": [], "deny": []}
            })
        );
    }

    /// The default label has the display name of the profile's Work IQ account; without one,
    /// or when sign-in kept an address or the Work IQ CLI's placeholder as the display name,
    /// the profile's name.
    #[test]
    fn the_default_label_uses_the_display_name_of_the_profile() {
        let dir = tempfile::tempdir().unwrap();
        let standin = StandIn::default();
        let named = profile(dir.path(), Some(" Alice Smith "));
        assert_eq!(owner_name(&named), "Alice Smith");
        assert_eq!(standin.label(&named).text, "Alice Smith's stand-in (AI)");
        let unnamed = profile(dir.path(), None);
        assert_eq!(standin.label(&unnamed).text, "alice's stand-in (AI)");
        let address = profile(dir.path(), Some("alice@contoso.com"));
        assert_eq!(standin.label(&address).text, "alice's stand-in (AI)");
        let mut cli = profile(dir.path(), Some("Work IQ CLI"));
        cli.config.workiq.as_mut().unwrap().upn = "Work IQ CLI".into();
        assert_eq!(standin.label(&cli).text, "alice's stand-in (AI)");
    }

    /// A label that doesn't end with `(AI)` gets " (AI)" added, also when the file was
    /// changed by hand. A label that already ends with the marker is kept as given. A label
    /// of more than one line is refused; an empty one is the default again.
    #[test]
    fn a_label_without_the_ai_marker_gets_it_added() {
        let mut standin = StandIn::default();
        standin.set_label("  Alice's helper  ").unwrap();
        assert_eq!(standin.label.as_deref(), Some("Alice's helper"));
        let label = standin.label_for("Alice");
        assert_eq!(
            label,
            Label {
                text: "Alice's helper (AI)".into(),
                ai_added: true,
                default: false,
            }
        );
        assert_eq!(
            label.describe(),
            "\"Alice's helper (AI)\", with \" (AI)\" added because a label must say it is an AI"
        );
        assert!(says_ai("  Alice(AI)  "));
        for kept in ["Alice's stand-in (AI)", "Alice(AI)", "(AI)"] {
            standin.set_label(kept).unwrap();
            let label = standin.label_for("Alice");
            assert_eq!((label.text.as_str(), label.ai_added), (kept, false));
            assert_eq!(label.describe(), format!("{kept:?}"));
        }
        for added in [
            "Alice's AI assistant",
            "Alice, not an AI",
            "AI-free Alice",
            "Alice (AI) helper",
            "Alice (ai)",
        ] {
            standin.set_label(added).unwrap();
            let label = standin.label_for("Alice");
            assert_eq!(label.text, format!("{added} (AI)"));
            assert!(label.ai_added, "{added}");
        }
        let edited = StandIn {
            label: Some("Helper".into()),
            ..StandIn::default()
        };
        assert_eq!(edited.label_for("Alice").text, "Helper (AI)");
        assert!(standin.set_label("two\nlines").is_err());
        assert_eq!(standin.label.as_deref(), Some("Alice (ai)"));
        standin.set_label(" ").unwrap();
        assert_eq!(standin.label, None);
        assert!(standin.label_for("Alice").default);
    }

    /// Saving and loading keeps the fields this version doesn't know, at the top and inside
    /// topics, audience, escalation and limits, and keeps the topics, the never-answer
    /// subjects, a watched channel written by name only and the status_message setting as
    /// they are; a change through `update` keeps them too. The file is written through a
    /// temporary file renamed into place, owner-only, with nothing left behind.
    #[test]
    fn a_round_trip_keeps_fields_it_does_not_know() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let file = json!({
            "enabled": true,
            "away": "on",
            "label": "Alice's stand-in (AI)",
            "topics": [{
                "name": "payments-release",
                "description": "The payments release: dates, scope and status",
                "knowledge": ["payments-release"],
                "skills": [],
                "mcp": {},
                "mode": "answer",
                "saved_answers": 3
            }],
            "never": ["HR", "legal", "personal matters"],
            "audience": {
                "everyone": true,
                "allow": [],
                "deny": ["someone@fabrikam.com"],
                "groups": ["payments"]
            },
            "escalation": {
                "name": "Megan Bowen",
                "teams_user": "megan@contoso.com",
                "note": "on call in March"
            },
            "channels": [{"team": "Payments", "channel": "Releases"}],
            "status_message": true,
            "limits": {"replies_per_asker_per_day": 5, "per_question": 1},
            "retention_days": 30
        });
        std::fs::write(&path, serde_json::to_string_pretty(&file).unwrap()).unwrap();
        let read = |path: &Path| -> Value {
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
        };

        let standin = StandIn::load(&path).unwrap();
        let never = ["HR", "legal", "personal matters"];
        assert_eq!(standin.never, Some(strings(&never)));
        assert_eq!(standin.channels[0].team, "Payments");
        assert_eq!(standin.channels[0].team_id, None);
        assert!(standin.status_message);
        assert_eq!(standin.audience.other["groups"], json!(["payments"]));
        assert_eq!(standin.topics[0].other["saved_answers"], json!(3));
        standin.save(&path).unwrap();
        assert_eq!(read(&path), file);

        let changed = StandIn::update(&path, |standin| {
            standin.enabled = false;
            standin.limits.set(Some(3), None)
        })
        .unwrap();
        assert!(!changed.enabled);
        let mut expected = file;
        expected["enabled"] = json!(false);
        expected["limits"]["replies_per_asker_per_day"] = json!(3);
        assert_eq!(read(&path), expected);

        let refused = StandIn::update(&path, |standin| {
            standin.enabled = true;
            standin.limits.set(Some(0), None)
        });
        assert!(refused.is_err());
        assert_eq!(read(&path), expected, "a refused change was saved");

        let mut names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [settings_history::FILE, FILE],
            "a temporary or lock file was left behind"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = path.metadata().unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    /// The stand-in would be active only when it is on, the owner is away (`away on`; by the
    /// setting alone, `auto` counts as not away) and it has topics; when it isn't, it says why.
    #[test]
    fn it_is_active_only_when_on_away_and_with_topics() {
        let mut standin = StandIn::default();
        assert_eq!(
            standin.activity(),
            "would not be active now: it is off, you are not away, it has no topics yet"
        );
        standin.enabled = true;
        standin.away = Away::On;
        assert_eq!(standin.inactive(), [Inactive::NoTopics]);
        standin.topics.push(topic("payments-release"));
        assert!(standin.inactive().is_empty());
        assert_eq!(standin.activity(), "would be active now");
        standin.away = Away::Auto;
        assert_eq!(standin.inactive(), [Inactive::NotAway]);
        standin.away = Away::Off;
        assert_eq!(standin.inactive(), [Inactive::NotAway]);
        standin.away = Away::On;
        standin.enabled = false;
        assert_eq!(standin.inactive(), [Inactive::Off]);
        assert_eq!(standin.activity(), "would not be active now: it is off");
    }

    /// A topic is added with its names trimmed and each kept once, the tools of a server
    /// given twice merged, and the mode answer unless it says take-message. Adding one with
    /// the name of a topic the stand-in has, in any case, replaces that topic in its place and
    /// keeps its fields this version doesn't know. Removing one takes its name in any case;
    /// removing one it doesn't have is refused.
    #[test]
    fn topics_are_added_replaced_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile_with_topics(dir.path());
        let mut standin = StandIn::default();
        let knowledge = strings(&[" payments-release ", "onboarding", "", "onboarding"]);
        let skills = strings(&["release-notes", " release-notes "]);
        let tools = strings(&[
            "team-wiki=search_pages, get_page",
            "tickets=get_ticket",
            "team-wiki=get_page,list_spaces",
        ]);
        let payments = Topic::new(
            " payments-release ",
            " The payments release: dates, scope and status ",
            &knowledge,
            &skills,
            &tools,
            TopicMode::Answer,
        )
        .unwrap();
        assert!(!standin.add_topic(&profile, payments).unwrap());
        assert_eq!(
            serde_json::to_value(&standin.topics).unwrap(),
            json!([{
                "name": "payments-release",
                "description": "The payments release: dates, scope and status",
                "knowledge": ["payments-release", "onboarding"],
                "skills": ["release-notes"],
                "mcp": {
                    "team-wiki": ["search_pages", "get_page", "list_spaces"],
                    "tickets": ["get_ticket"]
                },
                "mode": "answer"
            }])
        );
        let budget = Topic::new(
            "budget",
            "Budget questions",
            &strings(&["team-practices"]),
            &[],
            &[],
            TopicMode::TakeMessage,
        )
        .unwrap();
        assert!(!standin.add_topic(&profile, budget).unwrap());
        assert_eq!(
            serde_json::to_value(&standin.topics[1]).unwrap(),
            json!({
                "name": "budget",
                "description": "Budget questions",
                "knowledge": ["team-practices"],
                "skills": [],
                "mcp": {},
                "mode": "take-message"
            })
        );

        standin.topics[0]
            .other
            .insert("saved_answers".into(), json!(3));
        let replacement = Topic::new(
            "Payments-Release",
            "The payments release",
            &strings(&["payments-release"]),
            &[],
            &[],
            TopicMode::TakeMessage,
        )
        .unwrap();
        assert!(standin.add_topic(&profile, replacement).unwrap());
        let order: Vec<&str> = standin.topics.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(order, ["Payments-Release", "budget"]);
        let replaced = &standin.topics[0];
        assert_eq!(replaced.description, "The payments release");
        assert_eq!(replaced.knowledge, ["payments-release"]);
        assert!(replaced.skills.is_empty() && replaced.mcp.is_empty());
        assert_eq!(replaced.mode, TopicMode::TakeMessage);
        assert_eq!(replaced.other["saved_answers"], json!(3));

        let removed = standin.remove_topic(" payments-RELEASE ").unwrap();
        assert_eq!(removed.name, "Payments-Release");
        assert_eq!(standin.topics.len(), 1);
        assert_eq!(standin.topics[0].name, "budget");
        let error = standin.remove_topic("payments-release").unwrap_err();
        assert_eq!(
            error.to_string(),
            "the stand-in has no topic 'payments-release' (see proofkin standin topic list)"
        );
        assert_eq!(standin.topics.len(), 1);
    }

    /// `topic list` prints how many topics the stand-in has, then each with what it covers,
    /// its mode, knowledge, skills and MCP tools; without topics, how to add one. `show` lists
    /// the topics' names, then each topic the same way, indented.
    #[test]
    fn each_topic_is_shown_with_its_knowledge_skills_tools_and_mode() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile_with_topics(dir.path());
        let mut standin = StandIn::default();
        let add = "proofkin standin topic add <name> --about \"<what it covers>\" --knowledge \
                   <topics> --profile alice";
        assert_eq!(
            standin.describe_topics(&profile),
            format!("profile 'alice': the stand-in has no topics yet; to add one: {add}\n")
        );
        let shown = standin.describe(&profile);
        let no_topics = format!("\n  - it has no topics yet; to add one: {add}\n");
        assert!(shown.ends_with(&no_topics), "{shown}");

        let tools = ["team-wiki=search_pages,get_page", "tickets=get_ticket"];
        let payments = Topic {
            description: "The payments release: dates, scope and status".into(),
            knowledge: strings(&["payments-release", "onboarding"]),
            skills: strings(&["release-notes"]),
            mcp: mcp(&tools),
            ..topic("payments-release")
        };
        let budget = Topic {
            description: "Budget questions".into(),
            knowledge: strings(&["team-practices"]),
            mode: TopicMode::TakeMessage,
            ..topic("budget")
        };
        standin.add_topic(&profile, payments).unwrap();
        standin.add_topic(&profile, budget).unwrap();
        let payments = [
            "payments-release: The payments release: dates, scope and status\n",
            "  mode       answer: it answers from the topic\n",
            "  knowledge  payments-release, onboarding\n",
            "  skills     release-notes\n",
            "  tools      team-wiki: search_pages, get_page; tickets: get_ticket\n",
        ]
        .concat();
        let budget = [
            "budget: Budget questions\n",
            "  mode       take-message: it only takes messages for you\n",
            "  knowledge  team-practices\n",
            "  skills     none\n",
            "  tools      none\n",
        ]
        .concat();
        assert_eq!(standin.topics[0].describe(), payments);
        assert_eq!(standin.topics[1].describe(), budget);
        assert_eq!(
            standin.describe_topics(&profile),
            format!("profile 'alice': the stand-in has 2 topics\n{payments}{budget}")
        );

        let shown = standin.describe(&profile);
        let indented: String = format!("{payments}{budget}")
            .lines()
            .map(|line| format!("    {line}\n"))
            .collect();
        let topics = format!("\n  topics      payments-release, budget\n{indented}");
        assert!(shown.contains(&topics), "{shown}");
        assert!(!shown.contains("no topics"), "{shown}");

        standin.remove_topic("budget").unwrap();
        assert_eq!(
            standin.describe_topics(&profile),
            format!("profile 'alice': the stand-in has 1 topic\n{payments}")
        );
    }

    /// Until the owner sets them, the stand-in's askers may only get Microsoft 365 content
    /// labeled General or Public, and `show` says so; the file has no `labels` until then,
    /// and one without them loads with these.
    #[test]
    fn the_labels_start_as_general_and_public() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let standin = StandIn::load(&path).unwrap();
        assert_eq!(standin.labels, None);
        assert_eq!(standin.labels(), ["General", "Public"]);
        let labels = "General, Public, the default: askers get Microsoft 365 content only with \
                      these sensitivity labels";
        assert_eq!(standin.describe_labels(), labels);
        let shown = standin.describe(&profile(dir.path(), None));
        let row = format!("\n  labels      {labels}\n");
        assert!(shown.contains(&row), "{shown}");
        let file = serde_json::to_value(standin).unwrap();
        assert_eq!(file.get("labels"), None);

        std::fs::write(&path, r#"{"enabled": true, "away": "on"}"#).unwrap();
        let loaded = StandIn::load(&path).unwrap();
        assert_eq!(loaded.labels(), DEFAULT_LABELS);
        assert_eq!(loaded.describe_labels(), labels);
    }

    /// `labels` widens or narrows the labels, as label names: at least one, trimmed, each
    /// kept once whatever its case, `unlabeled` included, and saved as given; naming the
    /// default ones sets them too. It refuses `unknown`, `off`, `*`, `all`, no names and a
    /// name of more than one line, changing nothing. In a file changed by hand, `unknown`
    /// allows nothing, and no labels allow no Microsoft 365 content.
    #[test]
    fn the_labels_widen_and_narrow_and_take_label_names_only() {
        let mut standin = StandIn::default();
        let wide = [" General", "public ", "Secret", "GENERAL", "unlabeled"];
        standin.set_labels(&strings(&wide)).unwrap();
        let labels = ["General", "public", "Secret", "unlabeled"];
        assert_eq!(standin.labels(), labels);
        assert_eq!(
            serde_json::to_value(&standin).unwrap()["labels"],
            json!(labels)
        );
        assert_eq!(
            standin.describe_labels(),
            "General, public, Secret, unlabeled: askers get Microsoft 365 content only with \
             these sensitivity labels"
        );
        standin.set_labels(&strings(&["Public"])).unwrap();
        assert_eq!(standin.labels(), ["Public"]);
        let default = strings(&["General", "Public"]);
        standin.set_labels(&default).unwrap();
        assert_eq!(standin.labels, Some(default));
        assert_eq!(
            standin.describe_labels(),
            "General, Public: askers get Microsoft 365 content only with these sensitivity labels"
        );

        let refused = |names: &[&str]| -> String {
            let mut changed = standin.clone();
            let error = changed.set_labels(&strings(names)).unwrap_err();
            assert_eq!(changed, standin, "{names:?}");
            error.to_string()
        };
        assert_eq!(
            refused(&["General", " Unknown "]),
            "the labels can't include 'Unknown': it stands for Microsoft 365 content without \
             label information, whose sensitivity isn't known, so no asker gets it"
        );
        assert_eq!(
            refused(&["General", "off"]),
            "the labels can't include 'off': it isn't a label name, and the label limit can't \
             be turned off"
        );
        for all in ["*", "All"] {
            assert_eq!(
                refused(&["General", all]),
                format!(
                    "the labels can't include '{all}': name the sensitivity labels askers may \
                     get one by one, like General,Public"
                )
            );
        }
        let no_names: [&[&str]; 2] = [&[], &[" ", ""]];
        for names in no_names {
            assert_eq!(
                refused(names),
                "give at least one label name, like General,Public (unlabeled allows content \
                 Work IQ says has no label)"
            );
        }
        assert_eq!(
            refused(&["General", "Highly\nConfidential"]),
            "a label name is one line of text, not \"Highly\\nConfidential\""
        );
        assert_eq!(standin.labels(), ["General", "Public"]);

        let edited = StandIn {
            labels: Some(strings(&["unknown", "General", "general "])),
            ..StandIn::default()
        };
        assert_eq!(edited.labels(), ["General"]);
        let none = StandIn {
            labels: Some(Vec::new()),
            ..StandIn::default()
        };
        assert!(none.labels().is_empty());
        assert_eq!(
            none.describe_labels(),
            "none: askers get no Microsoft 365 content"
        );
    }

    /// `show` says when the Teams chat watcher last polled, by what kind of agent, that a poll
    /// is overdue while the stand-in is on and the owner away, and when the agent wasn't
    /// running. While the stand-in is on and the owner away (with `away auto`, by the last read
    /// of the automatic replies, even an hour old, as when the agent isn't running), it says
    /// unless the agent runs as a sign-in service: how to install it, or to check it once it
    /// is installed but isn't running.
    #[test]
    fn show_gives_the_last_poll_and_warns_unless_the_agent_runs_as_a_service() {
        let root = tempfile::tempdir().unwrap();
        let profile = profile(root.path(), Some("Alice Smith"));
        std::fs::create_dir_all(&profile.dir).unwrap();
        let on = StandIn {
            enabled: true,
            away: Away::On,
            ..StandIn::default()
        };
        let row = |text: &str| {
            let mut lines = text.lines();
            lines
                .find(|line| line.starts_with("  polls "))
                .unwrap()
                .to_owned()
        };
        let not_a_service = "the stand-in is on and you are away, but the agent isn't running \
                             as a sign-in service, so it answers only while an agent you \
                             started yourself runs";
        let install = "to run it as a sign-in service, on a machine that stays on: proofkin \
                       service install --profile alice -- --ui (see Hosting an always-on \
                       stand-in in docs/stand-in.md)\n";

        let shown = on.describe(&profile);
        let none = "  polls       none yet: the agent polls your Teams chats only while it runs";
        assert!(row(&shown).starts_with(none), "{shown}");
        assert!(shown.contains(not_a_service), "{shown}");
        assert!(shown.contains(install), "{shown}");
        assert!(!shown.contains("service status"), "{shown}");
        let hosting = shown.find(not_a_service).unwrap();
        assert!(hosting < shown.find("it would not be active now").unwrap());

        let now = chrono::Local::now().timestamp();
        let times = polls::Polls {
            last: Some(now - 3_600),
            service: false,
            due: Some(now - 3_480),
            read: Vec::new(),
            gaps: vec![polls::Gap {
                from: now - 86_400,
                to: now - 7_200,
            }],
        };
        times.save(&polls::path(&profile)).unwrap();
        let time = |unix: i64| away::time_in(unix, &chrono::Local);
        let last = format!(
            "  polls       last {}, by an agent you started yourself, not as a sign-in service",
            time(now - 3_600)
        );
        let overdue = format!("; none since, though one was due {}: ", time(now - 3_480));
        let asleep = "the agent isn't running, or its machine is asleep or off";
        let gap = format!(
            "\n    not running when polls were due, newest first:\n      {} to {} (22 h 0 min)\n",
            time(now - 86_400),
            time(now - 7_200)
        );
        let shown = on.describe(&profile);
        assert_eq!(row(&shown), format!("{last}{overdue}{asleep}"));
        assert!(shown.contains(&gap), "{shown}");

        // Off, or not away: the times, but nothing overdue and no warning.
        let off = StandIn {
            enabled: false,
            ..on.clone()
        };
        let not_away = StandIn {
            away: Away::Off,
            ..on.clone()
        };
        for standin in [&off, &not_away] {
            let shown = standin.describe(&profile);
            assert_eq!(row(&shown), last, "{shown}");
            assert!(shown.contains(&gap), "{shown}");
            assert!(!shown.contains(not_a_service), "{shown}");
        }

        // With `away auto`, away by the last read, two hours old: the warning, but not when
        // the replies it read are off.
        let auto = StandIn {
            away: Away::Auto,
            ..on.clone()
        };
        let read = |replies| away::State {
            read: Some(away::LastRead {
                at: now - 7_200,
                replies,
            }),
            failing: None,
        };
        let state = away::path(&profile);
        read(away::Replies::AlwaysEnabled).save(&state).unwrap();
        let shown = auto.describe(&profile);
        assert!(shown.contains("so you count as not away"), "{shown}");
        assert!(shown.contains(&overdue), "{shown}");
        assert!(shown.contains(not_a_service), "{shown}");
        read(away::Replies::Disabled).save(&state).unwrap();
        assert!(!auto.describe(&profile).contains(not_a_service));

        // Installed but not running, then running.
        std::fs::write(profile.dir.join("service.json"), "{}").unwrap();
        let shown = on.describe(&profile);
        let check = "its sign-in service is installed but isn't running; to check it: proofkin \
                     service status --profile alice (see ";
        assert!(shown.contains(not_a_service), "{shown}");
        assert!(shown.contains(check), "{shown}");
        let lock = std::fs::File::create(profile.dir.join("service-run.lock")).unwrap();
        lock.try_lock().unwrap();
        let shown = on.describe(&profile);
        assert!(!shown.contains(not_a_service), "{shown}");
        assert!(shown.contains(&last), "{shown}");
        drop(lock);
        assert!(on.describe(&profile).contains(check));
    }

    /// Knowledge imported from Microsoft 365 keeps its sensitivity labels, `unknown` standing
    /// for a result without label information: a topic may answer from it only once the
    /// stand-in allows all of its labels, and never from content without label information.
    #[tokio::test]
    async fn imported_knowledge_keeps_its_labels_for_the_stand_in() {
        use crate::workiq::ToolResult;
        use crate::workiq::audit::CallContext;
        use crate::workiq::context::WorkContext;
        use crate::workiq::import::import_knowledge;

        /// Work IQ finding a file with each of these labels (none: without label information).
        #[derive(Debug)]
        struct FakeWork(Vec<Option<&'static str>>);

        #[async_trait::async_trait]
        impl WorkContext for FakeWork {
            async fn retrieve(
                &self,
                _: &CallContext,
                _: &str,
                _: &str,
                _: &[&str],
            ) -> Result<ToolResult> {
                let mut results = Vec::new();
                for (index, label) in self.0.iter().enumerate() {
                    let mut file = json!({
                        "id": format!("f{index}"),
                        "markdown": format!("The launch plan, part {index}."),
                        "webUrl": format!("https://contoso.example/files/f{index}"),
                        "entityType": "file",
                        "contentProtection": "allowed",
                        "resourceMetadata": {"document": {"title": format!("Launch {index}")}},
                        "relevanceScore": 0.9,
                    });
                    if let Some(label) = label {
                        file["sensitivityLabel"] = json!({"displayName": label});
                    }
                    results.push(file);
                }
                let count = results.len();
                let retrieval = json!({
                    "results": results,
                    "resultCount": count,
                    "stoppedReason": "completed",
                    "conversationId": "conv-1",
                });
                Ok(ToolResult {
                    content: Vec::new(),
                    structured_content: Some(json!({
                        "application/vnd.ms-workiq.retrieval": retrieval,
                    })),
                    is_error: false,
                    ids: Default::default(),
                })
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let profile = profile_with_topics(dir.path());
        let kb = profile.knowledge();
        let work = FakeWork(vec![Some("General"), Some("Confidential")]);
        let launch = import_knowledge(&work, &kb, "launch", "launch plan", None, false)
            .await
            .unwrap();
        assert_eq!(launch.labels, ["Confidential", "General"]);
        let mark = parse_mark(&kb.read("launch").unwrap());
        assert_eq!(mark, Some(launch.labels));
        let work = FakeWork(vec![Some("General"), None]);
        let standup = import_knowledge(&work, &kb, "standup", "standup notes", None, false)
            .await
            .unwrap();
        assert_eq!(standup.labels, ["General", "unknown"]);
        let mark = parse_mark(&kb.read("standup").unwrap());
        assert_eq!(mark, Some(standup.labels));

        let from = |name: &str| Topic {
            knowledge: strings(&[name]),
            ..topic(name)
        };
        let mut standin = StandIn::default();
        let error = standin.add_topic(&profile, from("launch")).unwrap_err();
        let labels = "the knowledge base topic 'launch' holds Microsoft 365 content (labels: \
                      Confidential) that the stand-in's askers may not get";
        assert!(error.to_string().starts_with(labels), "{error}");
        let error = standin.add_topic(&profile, from("standup")).unwrap_err();
        let unknown = "the knowledge base topic 'standup' holds Microsoft 365 content without \
                       label information";
        assert!(error.to_string().starts_with(unknown), "{error}");

        let wide = strings(&["General", "Public", "Confidential"]);
        standin.set_labels(&wide).unwrap();
        standin.add_topic(&profile, from("launch")).unwrap();
        let error = standin.add_topic(&profile, from("standup")).unwrap_err();
        assert!(error.to_string().starts_with(unknown), "{error}");
        assert_eq!(standin.topics, [from("launch")]);
    }

    /// Until the owner changes them, the stand-in never answers the default subjects
    /// (compensation and pay, HR matters, legal matters, health, personal matters, and
    /// passwords and secrets), and `never list` and `show` list them, `show` between the
    /// labels and the topics. The file has no `never` until then, and one without it loads
    /// with them.
    #[test]
    fn a_new_stand_in_never_answers_the_default_subjects() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let alice = profile(dir.path(), None);
        let standin = StandIn::load(&path).unwrap();
        assert_eq!(standin.never, None);
        let defaults = [
            "compensation and pay",
            "HR matters",
            "legal matters",
            "health",
            "personal matters",
            "passwords and secrets",
        ];
        assert_eq!(standin.never_subjects(), defaults);
        let never = "6 subjects, the default: it takes a message for you instead of answering \
                     questions about them";
        assert_eq!(standin.describe_never(), never);
        let listed: String = defaults.iter().map(|s| format!("  {s}\n")).collect();
        assert_eq!(
            standin.describe_never_list(&alice),
            format!("profile 'alice': the stand-in's never-answer list has {never}\n{listed}")
        );
        let shown = standin.describe(&alice);
        let indented: String = defaults.iter().map(|s| format!("    {s}\n")).collect();
        let rows = format!("labels\n  never       {never}\n{indented}  topics      none yet\n");
        assert!(shown.contains(&rows), "{shown}");
        let file = serde_json::to_value(&standin).unwrap();
        assert_eq!(file.get("never"), None);

        std::fs::write(&path, r#"{"enabled": true, "away": "on"}"#).unwrap();
        let loaded = StandIn::load(&path).unwrap();
        assert_eq!(loaded.never_subjects(), DEFAULT_NEVER);
        assert_eq!(loaded.describe_never(), never);
    }

    /// A subject is added trimmed, after the others; adding one the list has already,
    /// whatever its case, changes nothing, and so leaves the defaults unset. Removing one, a
    /// default one too, takes it whatever its case. The changed list is saved as it is, so a
    /// removed subject doesn't come back when the file is loaded again, even when none is
    /// left. An empty subject, one of more than one line, and removing one the list doesn't
    /// have are refused and change nothing. In a file changed by hand, subjects are trimmed
    /// and each kept once whatever its case.
    #[test]
    fn never_answer_subjects_are_added_removed_and_stay_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let alice = profile(dir.path(), None);
        let read = |path: &Path| -> Value {
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
        };
        let mut standin = StandIn::default();
        let there = standin.add_never(" Health ").unwrap();
        assert_eq!(there, ("health".to_owned(), false));
        assert_eq!(standin.never, None);

        let added = standin.add_never("  travel plans ").unwrap();
        assert_eq!(added, ("travel plans".to_owned(), true));
        let mut subjects = DEFAULT_NEVER.to_vec();
        subjects.push("travel plans");
        assert_eq!(standin.never_subjects(), subjects);
        let again = standin.add_never("Travel Plans").unwrap();
        assert_eq!(again, ("travel plans".to_owned(), false));
        assert_eq!(standin.never_subjects(), subjects);
        assert_eq!(
            standin.describe_never(),
            "7 subjects: it takes a message for you instead of answering questions about them"
        );
        assert_eq!(standin.remove_never(" HEALTH ").unwrap(), "health");
        subjects.retain(|&subject| subject != "health");
        assert_eq!(standin.never_subjects(), subjects);

        let before = standin.clone();
        let error = standin.add_never(" ").unwrap_err();
        let no_subject = "give the subject the stand-in should never answer, like \"travel plans\"";
        assert_eq!(error.to_string(), no_subject);
        let error = standin.add_never("travel\nplans").unwrap_err();
        let lines = "a never-answer subject is one line of text, not \"travel\\nplans\"";
        assert_eq!(error.to_string(), lines);
        let error = standin.remove_never("Health").unwrap_err();
        let missing = "the stand-in's never-answer list has no subject \"Health\" (see proofkin \
                       standin never list)";
        assert_eq!(error.to_string(), missing);
        let error = standin.remove_never(" ").unwrap_err();
        let no_subject = "give the subject to remove (see proofkin standin never list)";
        assert_eq!(error.to_string(), no_subject);
        assert_eq!(standin, before);

        standin.save(&path).unwrap();
        assert_eq!(read(&path)["never"], json!(subjects));
        let loaded = StandIn::load(&path).unwrap();
        assert_eq!(loaded.never_subjects(), subjects);

        let emptied = StandIn::update(&path, |standin| {
            for subject in standin.never_subjects() {
                standin.remove_never(&subject)?;
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(emptied.never, Some(Vec::new()));
        assert_eq!(read(&path)["never"], json!([]));
        let mut loaded = StandIn::load(&path).unwrap();
        assert!(loaded.never_subjects().is_empty());
        assert_eq!(loaded.describe_never(), "none");
        let empty = "profile 'alice': the stand-in's never-answer list is empty; to add a \
                     subject: proofkin standin never add \"<subject>\" --profile alice\n";
        assert_eq!(loaded.describe_never_list(&alice), empty);
        let shown = loaded.describe(&alice);
        assert!(shown.contains("\n  never       none\n  topics "), "{shown}");
        let added = loaded.add_never("health").unwrap();
        assert_eq!(added, ("health".to_owned(), true));
        assert_eq!(
            loaded.describe_never(),
            "1 subject: it takes a message for you instead of answering questions about it"
        );

        let edited = StandIn {
            never: Some(strings(&[" health ", "", "HR matters", "Health", "  "])),
            ..StandIn::default()
        };
        assert_eq!(edited.never_subjects(), ["health", "HR matters"]);
    }

    /// When the questions of the answer-rule tests are asked, in seconds since the Unix epoch.
    pub(super) const NOW: u64 = 1_800_000_000;

    /// Alice Smith, alice@contoso.com of contoso.com, as the answer rules see her.
    pub(super) fn alice() -> Owner {
        Owner {
            name: "Alice Smith".to_owned(),
            ids: strings(&["alice@contoso.com"]),
            organization: Some("contoso.com".to_owned()),
        }
    }

    /// The asker `text` gives, as `standin ask --as` takes it.
    pub(super) fn asker_of(text: &str) -> Asker {
        parse_asker(text).unwrap()
    }

    /// `text`, asked now by Adele Vance (adele@contoso.com) in chat-1, as its message m1.
    pub(super) fn asked(text: &str) -> Question {
        Question {
            id: "m1".to_owned(),
            text: text.to_owned(),
            asker: asker_of("Adele Vance <adele@contoso.com>"),
            chat: "chat-1".to_owned(),
            at: NOW,
            outsiders: None,
            before: Vec::new(),
            after: Vec::new(),
            clarifies: None,
            chat_name: None,
            html: None,
        }
    }

    /// A stand-in that is on, with its owner away, answering everyone from the topic
    /// payments-release.
    pub(super) fn answering() -> StandIn {
        StandIn {
            enabled: true,
            away: Away::On,
            topics: vec![topic("payments-release")],
            ..StandIn::default()
        }
    }

    /// Asserts that `judgment` is `decision`, by `rule`, for `reason`, its last reason, with a
    /// reply exactly when it takes a message or answers.
    #[track_caller]
    pub(super) fn assert_judged(judgment: &Judgment, decision: Decision, rule: u8, reason: &str) {
        let judged = (judgment.decision, judgment.rule, judgment.reason.as_str());
        assert_eq!(judged, (decision, rule, reason));
        let last = judgment.reasons.last().map(String::as_str);
        assert_eq!(last, Some(reason), "{judgment:?}");
        let replies = matches!(
            decision,
            Decision::TakeMessage | Decision::Answer | Decision::Clarify
        );
        assert_eq!(judgment.reply.is_some(), replies, "{judgment:?}");
    }

    /// The stand-in routes questions and answers them with the profile's default model, on
    /// the first provider the profile is signed in to (Copilot, Claude, then Codex), unless
    /// `proofkin standin model` sets one, which the profile must allow; `default` goes back to
    /// the profile's. A name that can't be a model's is refused, keeping the model, and a
    /// profile signed in to no provider has no model, saying how to sign in. standin.json
    /// keeps the model only when one is set, and `show` names it.
    #[test]
    fn the_model_is_the_profiles_default_unless_set() {
        let dir = tempfile::tempdir().unwrap();
        let mut alice = profile(dir.path(), Some("Alice Smith"));
        let mut standin = StandIn::default();
        assert_eq!(standin.describe_model(), "the profile's default model");
        let error = standin.model_for(&alice).unwrap_err().to_string();
        let sign_in = "the profile isn't signed in to a provider: proofkin auth login copilot \
                       --profile alice";
        assert_eq!(error, sign_in);

        alice.config.claude = Some(crate::profile::ClaudeAuth::Login);
        assert_eq!(standin.model_for(&alice).unwrap(), (Provider::Claude, None));
        let choice = crate::models::ModelChoice {
            default: Some("claude-sonnet-5".to_owned()),
            allowed: strings(&["claude-sonnet-5", "claude-opus-5"]),
            ..crate::models::ModelChoice::default()
        };
        alice.config.models.insert(Provider::Claude, choice);
        let sonnet = (Provider::Claude, Some("claude-sonnet-5".to_owned()));
        assert_eq!(standin.model_for(&alice).unwrap(), sonnet);

        standin.set_model(" claude-opus-5 ").unwrap();
        assert_eq!(standin.model.as_deref(), Some("claude-opus-5"));
        assert_eq!(standin.describe_model(), "claude-opus-5");
        let opus = (Provider::Claude, Some("claude-opus-5".to_owned()));
        assert_eq!(standin.model_for(&alice).unwrap(), opus);
        let host = "github.com".to_owned();
        alice.config.copilot = Some(crate::profile::CopilotAuth::Token { host });
        let on_copilot = (Provider::Copilot, Some("claude-opus-5".to_owned()));
        assert_eq!(standin.model_for(&alice).unwrap(), on_copilot);
        alice.config.copilot = None;

        standin.set_model("gpt-6").unwrap();
        let error = standin.model_for(&alice).unwrap_err().to_string();
        assert_eq!(
            error,
            "gpt-6 isn't a model allowed here: claude-sonnet-5, claude-opus-5"
        );
        let error = standin.set_model("gpt 6!").unwrap_err().to_string();
        assert!(
            error.starts_with("\"gpt 6!\" isn't a model name"),
            "{error}"
        );
        assert_eq!(standin.model.as_deref(), Some("gpt-6"));
        let json = serde_json::to_value(&standin).unwrap();
        assert_eq!(json["model"], json!("gpt-6"));

        standin.set_model(" Default ").unwrap();
        assert_eq!(standin.model, None);
        assert_eq!(standin.model_for(&alice).unwrap(), sonnet);
        let json = serde_json::to_value(&standin).unwrap();
        assert_eq!(json.get("model"), None, "{json}");
        let shown = standin.describe(&alice);
        let row = "\n  model       the profile's default model\n";
        assert!(shown.contains(row), "{shown}");
    }

    /// The log keeps a question 30 days unless `proofkin standin retention` sets 1 to 90 days,
    /// which it takes as whole days (`parse_retention`); a hand-edited value outside them is
    /// taken as the nearest. standin.json keeps the retention only when one is set, and `show`
    /// names it, with the queue's limit: a taken message stays until done, at most 90 days.
    #[test]
    fn the_retention_is_30_days_unless_set_from_1_to_90_days() {
        let dir = tempfile::tempdir().unwrap();
        let alice = profile(dir.path(), Some("Alice Smith"));
        let mut standin = StandIn::default();
        assert_eq!(standin.retention(), 30);
        assert_eq!(standin.retention_secs(), 30 * DAY_SECS);
        let queue = "a taken message stays in the queue until you mark it done, for at most 90 \
                     days";
        let default = format!("30 days, the default: {queue}");
        assert_eq!(standin.describe_retention(), default);
        let json = serde_json::to_value(&standin).unwrap();
        assert_eq!(json.get("retention_days"), None, "{json}");
        let shown = standin.describe(&alice);
        let row = format!("\n  retention   {default}\n");
        assert!(shown.contains(&row), "{shown}");

        standin.set_retention(7).unwrap();
        assert_eq!(standin.retention(), 7);
        assert_eq!(standin.retention_secs(), 7 * DAY_SECS);
        assert_eq!(standin.describe_retention(), format!("7 days: {queue}"));
        let json = serde_json::to_value(&standin).unwrap();
        assert_eq!(json["retention_days"], json!(7));
        let shown = standin.describe(&alice);
        let row = format!("\n  retention   7 days: {queue}\n");
        assert!(shown.contains(&row), "{shown}");
        standin.set_retention(1).unwrap();
        assert_eq!(standin.describe_retention(), format!("1 day: {queue}"));
        standin.set_retention(90).unwrap();
        assert_eq!(standin.retention(), 90);
        for days in [0, 91] {
            let error = standin.set_retention(days).unwrap_err().to_string();
            assert_eq!(error, format!("a retention is 1 to 90 days, not {days}"));
            assert_eq!(standin.retention(), 90);
        }
        for (days, taken) in [(0, 1), (12, 12), (365, 90)] {
            let edited = json!({ "retention_days": days });
            let edited: StandIn = serde_json::from_value(edited).unwrap();
            assert_eq!(edited.retention(), taken, "{days}");
        }

        for (text, days) in [("30d", 30), (" 7d ", 7), ("48h", 2), ("1d", 1), ("90d", 90)] {
            assert_eq!(parse_retention(text), Ok(days), "{text}");
        }
        let whole_days = "a retention is whole days from 1d to 90d, like 30d";
        for text in ["", "30", "0d", "91d", "12h", "1.5d", "2w", "-1d", "1 d"] {
            let error = parse_retention(text).unwrap_err();
            assert_eq!(error, format!("{whole_days}, not {text:?}"));
        }
    }

    /// Teams replies are off by default, and left out of `standin.json` while off. Turning
    /// them on is refused, saying why and changing nothing, without a stand-in agent release
    /// that passed its evals; with one, they turn on, and `show` says what they do. Off
    /// forgets a refusal.
    #[test]
    fn teams_replies_turn_on_only_with_a_stand_in_agent_release_that_passed_its_evals() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile_with_topics(dir.path());
        let mut standin = answering();
        assert!(!standin.teams_replies);
        let json = serde_json::to_value(&standin).unwrap();
        assert_eq!(json.get("teams_replies"), None, "{json}");
        let shown = standin.describe_teams_replies(&profile);
        assert!(shown.starts_with("off: a dry run"), "{shown}");

        let error = format!(
            "{:#}",
            standin.set_teams_replies(&profile, true).unwrap_err()
        );
        assert!(
            error.starts_with(
                "Teams replies need a stand-in agent release that passed its evals, and the \
                 stand-in has no agent"
            ),
            "{error}"
        );
        assert!(!standin.teams_replies);

        // With a stand-in agent it can't use (here: one the factory doesn't have), it is refused
        // too; with one whose release passed the stand-in's evals, Teams replies turn on.
        let store = crate::factory::FactoryStore::of(&profile);
        let factory = crate::factory::release::tests::Fixture::drafted(store, "standin", TEMPLATE);
        let evaluation = factory.evaluated(|v| v["approvers"] = json!([]), false);
        let release = factory.release(&evaluation.id, None).unwrap();
        if release.state != crate::factory::release::ReleaseState::Released {
            factory.approve(&release.manifest.version);
        }
        standin.set_agent(&profile, "standin").unwrap();
        let mut gone = standin.clone();
        gone.agent = Some("nobody".to_owned());
        let error = format!("{:#}", gone.set_teams_replies(&profile, true).unwrap_err());
        assert!(
            error.starts_with(
                "Teams replies need a stand-in agent release that passed its evals, and the \
                 stand-in agent nobody has none it can use: "
            ),
            "{error}"
        );
        assert!(!gone.teams_replies);

        standin.teams_replies_refused = Some(1);
        standin.set_teams_replies(&profile, true).unwrap();
        assert!(standin.teams_replies);
        assert_eq!(standin.teams_replies_refused, None);
        let json = serde_json::to_value(&standin).unwrap();
        assert_eq!(json["teams_replies"], json!(true));
        let shown = standin.describe(&profile);
        let on = "on: while you are away, it posts each reply in your Teams chat, quoting the \
                  question, or in its thread in a watched channel";
        assert!(
            shown.contains(&format!("\n  {:<11} {on}\n", "teams")),
            "{shown}"
        );

        standin.teams_replies_refused = Some(1);
        standin.set_teams_replies(&profile, false).unwrap();
        assert_eq!(
            (standin.teams_replies, standin.teams_replies_refused),
            (false, None)
        );
    }

    /// Turning Teams replies on shows the rules that can't be turned off, who can read a reply
    /// among them, then takes `--yes` or the owner's yes at a terminal; anything else, or no
    /// terminal to ask on, changes nothing.
    #[test]
    fn turning_teams_replies_on_shows_the_rules_and_asks_for_confirmation() {
        let confirm = |yes: bool, interactive: bool, answer: &str| {
            let mut out = Vec::new();
            let mut input = std::io::Cursor::new(answer.as_bytes().to_vec());
            let result = confirm_teams_replies("alice", yes, interactive, &mut input, &mut out);
            let shown = String::from_utf8(out).unwrap();
            for rule in RULES {
                assert!(shown.contains(&format!("\n  - {rule}\n")), "{shown}");
            }
            (result.map_err(|e| format!("{e:#}")), shown)
        };
        let (confirmed, shown) = confirm(true, false, "");
        assert_eq!(confirmed, Ok(()));
        assert!(!shown.contains("[y/N]"), "{shown}");
        let readers = "in a group chat, a meeting chat or a watched channel, only where everyone \
                       who can read the reply is in it too";
        assert!(shown.contains(readers), "{shown}");
        for answer in ["y\n", "YES\n", " yes \r\n"] {
            let (confirmed, shown) = confirm(false, true, answer);
            assert_eq!(confirmed, Ok(()), "{answer:?}");
            assert!(
                shown.ends_with("Turn on replies in Teams? [y/N] "),
                "{shown}"
            );
        }
        for answer in ["", "\n", "n\n", "no\n", "sure\n"] {
            let (confirmed, _) = confirm(false, true, answer);
            let refused = "nothing changed: Teams replies stay as they were".to_owned();
            assert_eq!(confirmed, Err(refused), "{answer:?}");
        }
        let (confirmed, shown) = confirm(false, false, "y\n");
        let no_terminal = "nothing changed: there is no terminal to ask for confirmation on; to \
                           confirm: proofkin standin teams replies on --yes --profile alice";
        assert_eq!(confirmed, Err(no_terminal.to_owned()));
        assert!(!shown.contains("[y/N]"), "{shown}");
    }
}
