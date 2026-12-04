//! The stand-in's configuration: `standin.json` in the owner's profile, changed with
//! `proofkin standin` (see docs/stand-in.md).
//!
//! It says whether the stand-in is on, when the owner counts as away, how its replies are
//! labeled, who it answers, who it points askers to for urgent matters, and its limits.
//! Nothing answers yet: the topics, the Teams side and the replies come with later items.
//! Fields this version doesn't know (the topics' details, `never`, `channels`,
//! `status_message`, and those inside `audience`, `escalation` and `limits`) are kept as they
//! are when the file changes.

use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::plan::{parse_timeout, timeout_text};
use crate::profile::Profile;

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
/// What a label that doesn't say it is an AI gets.
pub const AI_SUFFIX: &str = " (AI)";

/// A profile's stand-in configuration, as in `standin.json`. Without the file, the defaults
/// apply: off, away `auto`, the default label, everyone, no escalation contact and the
/// default limits.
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
    /// The topics it answers from, kept as they are until topics come; here only whether
    /// there are any matters.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub topics: Vec<Value>,
    /// Who it answers.
    #[serde(default)]
    pub audience: Audience,
    /// Who it points askers to for urgent matters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalation: Option<Escalation>,
    /// Its limits, which can't be turned off.
    #[serde(default, skip_serializing_if = "Limits::is_unset")]
    pub limits: Limits,
    /// Fields this version doesn't know, kept as they are.
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

/// When the owner counts as away, and so when the stand-in may answer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Away {
    /// Follow your Outlook automatic replies (not read yet: until then, you are not away).
    #[default]
    Auto,
    /// You are away.
    On,
    /// You are not away.
    Off,
}

impl Away {
    /// Whether the owner counts as away now. `auto` will follow the owner's Outlook automatic
    /// replies; until Proofkin reads them, it counts as not away.
    pub fn is_away(self) -> bool {
        self == Self::On
    }

    /// The setting in words.
    pub fn describe(self) -> &'static str {
        match self {
            Self::Auto => {
                "auto: it follows your Outlook automatic replies, which Proofkin doesn't read \
                 yet, so you count as not away"
            }
            Self::On => "on: you are away",
            Self::Off => "off: you are not away",
        }
    }
}

/// Who the stand-in answers. Someone on `deny` is never answered; anyone else is answered
/// when `everyone` is true or they are on `allow`. People are email addresses or Teams user
/// IDs, kept as given; matching them to askers comes with the Teams side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Audience {
    /// Whether it answers everyone (but those on `deny`).
    #[serde(default = "default_everyone")]
    pub everyone: bool,
    /// People it answers when it doesn't answer everyone.
    #[serde(default)]
    pub allow: Vec<String>,
    /// People it never answers.
    #[serde(default)]
    pub deny: Vec<String>,
    /// Fields this version doesn't know, kept as they are.
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

fn default_everyone() -> bool {
    true
}

impl Default for Audience {
    fn default() -> Self {
        Self {
            everyone: true,
            allow: Vec::new(),
            deny: Vec::new(),
            other: Map::new(),
        }
    }
}

impl Audience {
    /// Answers everyone.
    pub fn set_everyone(&mut self) {
        self.everyone = true;
        self.allow.clear();
        self.deny.clear();
    }

    /// Answers only `people` (email addresses or Teams user IDs).
    pub fn set_allow(&mut self, people: &[String]) -> Result<()> {
        self.allow = people_list(people)?;
        self.everyone = false;
        self.deny.clear();
        Ok(())
    }

    /// Answers everyone but `people` (email addresses or Teams user IDs).
    pub fn set_deny(&mut self, people: &[String]) -> Result<()> {
        self.deny = people_list(people)?;
        self.everyone = true;
        self.allow.clear();
        Ok(())
    }

    /// Who it answers, in words: "everyone", "everyone but a@contoso.com" or "only
    /// a@contoso.com, b@contoso.com".
    pub fn describe(&self) -> String {
        let allow = self.allow.join(", ");
        let deny = self.deny.join(", ");
        match (self.everyone, allow.is_empty(), deny.is_empty()) {
            (true, _, true) => "everyone".to_owned(),
            (true, _, false) => format!("everyone but {deny}"),
            (false, true, _) => "no one".to_owned(),
            (false, false, true) => format!("only {allow}"),
            (false, false, false) => format!("only {allow}, but never {deny}"),
        }
    }
}

/// `people` as a list of people: each one checked (see [`person`]), empty ones left out, each
/// one once, in the order given.
fn people_list(people: &[String]) -> Result<Vec<String>> {
    let mut list = Vec::new();
    for text in people.iter().filter(|text| !text.trim().is_empty()) {
        let entry = person(text)?;
        if !list.contains(&entry) {
            list.push(entry);
        }
    }
    ensure!(
        !list.is_empty(),
        "give at least one person: an email address or a Teams user ID"
    );
    Ok(list)
}

/// `text` as a person: an email address, or a Teams user ID (a user's object ID, or an ID
/// with a prefix, like 29:...), trimmed and otherwise kept as given.
fn person(text: &str) -> Result<String> {
    let text = text.trim();
    let one_word = !text.is_empty() && !text.chars().any(|c| c.is_whitespace() || c.is_control());
    let id = text.contains('@') || text.contains(':') || is_object_id(text);
    ensure!(
        one_word && id,
        "{text:?} isn't an email address or a Teams user ID (a user's object ID)"
    );
    Ok(text.to_owned())
}

/// Whether `text` is an object ID: a GUID, like 8f3c1b2a-4d5e-6f70-8192-a3b4c5d6e7f8.
fn is_object_id(text: &str) -> bool {
    text.len() == 36
        && text.char_indices().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// Who the stand-in points askers to for urgent matters.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Escalation {
    /// Their name, as askers see it.
    pub name: String,
    /// Their Teams user: an email address or a Teams user ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub teams_user: Option<String>,
    /// Fields this version doesn't know, kept as they are.
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

impl Escalation {
    /// The contact in words: "Megan Bowen", or "Megan Bowen (Teams user megan@contoso.com)".
    pub fn describe(&self) -> String {
        match &self.teams_user {
            Some(user) => format!("{} (Teams user {user})", self.name),
            None => self.name.clone(),
        }
    }
}

/// The stand-in's limits, which can't be turned off. A limit that is not set has its default;
/// one out of range (in a file changed by hand) counts as the nearest it may be.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    /// Most replies to one asker a day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replies_per_asker_per_day: Option<u32>,
    /// Least time between two replies in one chat, in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_cooldown_secs: Option<u64>,
    /// Fields this version doesn't know, kept as they are.
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

impl Limits {
    /// Most replies to one asker a day: 1 to [`MAX_REPLIES_PER_ASKER_PER_DAY`].
    pub fn per_asker_per_day(&self) -> u32 {
        self.replies_per_asker_per_day
            .unwrap_or(DEFAULT_REPLIES_PER_ASKER_PER_DAY)
            .clamp(1, MAX_REPLIES_PER_ASKER_PER_DAY)
    }

    /// Least time between two replies in one chat, in seconds: a minute to a day.
    pub fn cooldown_secs(&self) -> u64 {
        self.chat_cooldown_secs
            .unwrap_or(DEFAULT_CHAT_COOLDOWN_SECS)
            .clamp(MIN_CHAT_COOLDOWN_SECS, MAX_CHAT_COOLDOWN_SECS)
    }

    fn is_unset(&self) -> bool {
        self.replies_per_asker_per_day.is_none()
            && self.chat_cooldown_secs.is_none()
            && self.other.is_empty()
    }

    /// Sets the limits given and keeps the others. Neither can be turned off: replies per
    /// asker per day are 1 to [`MAX_REPLIES_PER_ASKER_PER_DAY`], and the chat cooldown is a
    /// minute to a day.
    pub fn set(
        &mut self,
        per_asker_per_day: Option<u32>,
        chat_cooldown_secs: Option<u64>,
    ) -> Result<()> {
        if let Some(n) = per_asker_per_day {
            ensure!(
                (1..=MAX_REPLIES_PER_ASKER_PER_DAY).contains(&n),
                "replies per asker per day are 1 to {MAX_REPLIES_PER_ASKER_PER_DAY}, not {n}: \
                 the limit can't be turned off (to stop the stand-in, turn it off)"
            );
        }
        if let Some(secs) = chat_cooldown_secs {
            ensure!(
                (MIN_CHAT_COOLDOWN_SECS..=MAX_CHAT_COOLDOWN_SECS).contains(&secs),
                "a chat cooldown is a minute to a day, not {secs} seconds: it can't be turned off"
            );
        }
        self.replies_per_asker_per_day = per_asker_per_day.or(self.replies_per_asker_per_day);
        self.chat_cooldown_secs = chat_cooldown_secs.or(self.chat_cooldown_secs);
        Ok(())
    }

    /// The limits in words: "5 replies a day per asker, and at least 10m between two replies
    /// in a chat".
    pub fn describe(&self) -> String {
        let n = self.per_asker_per_day();
        format!(
            "{n} {} a day per asker, and at least {} between two replies in a chat",
            if n == 1 { "reply" } else { "replies" },
            timeout_text(self.cooldown_secs())
        )
    }
}

/// The chat cooldown `text` gives, in seconds: a number and a unit (s, m, h or d), like 10m,
/// from a minute to a day.
pub fn parse_cooldown(text: &str) -> std::result::Result<u64, String> {
    parse_timeout(text.trim())
        .ok()
        .filter(|secs| (MIN_CHAT_COOLDOWN_SECS..=MAX_CHAT_COOLDOWN_SECS).contains(secs))
        .ok_or_else(|| {
            format!(
                "a chat cooldown is a number and a unit (s, m, h or d) from 1m to 1d, like \
                 10m, not {text:?}"
            )
        })
}

/// The label the stand-in's replies carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Label {
    /// The label; it always says it is an AI.
    pub text: String,
    /// Whether [`AI_SUFFIX`] was added to the owner's label, which didn't say it is an AI.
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

/// Whether `label` says it is an AI: it has the word "AI", in capitals and on its own, as in
/// "(AI)", "AI assistant" or "AI-assistant".
pub fn says_ai(label: &str) -> bool {
    label
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| word == "AI")
}

/// The owner's name for the default label: the display name of the profile's Work IQ
/// account, or else the profile's name. Sign-in keeps an address (or the Work IQ CLI's
/// placeholder) as the display name when it has no name, so that doesn't count.
pub fn owner_name(profile: &Profile) -> String {
    if let Some(account) = &profile.config.workiq {
        let name = account.display_name.trim();
        if !name.is_empty() && name != account.upn.trim() && !name.contains('@') {
            return name.to_owned();
        }
    }
    profile.name.clone()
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
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    /// Writes the configuration to `path` atomically, readable by the owner only.
    pub fn save(&self, path: &Path) -> Result<()> {
        let mut text = serde_json::to_string_pretty(self)?;
        text.push('\n');
        crate::store::write_atomic_private(path, text.as_bytes())
    }

    /// Loads the configuration at `path`, changes it with `change` and saves it, holding its
    /// lock, so changes from separate processes never overwrite each other. Returns it as
    /// saved; when `change` fails, nothing is saved.
    pub fn update(path: &Path, change: impl FnOnce(&mut StandIn) -> Result<()>) -> Result<Self> {
        let _lock = crate::store::FileLock::acquire(path)?;
        let mut standin = Self::load(path)?;
        change(&mut standin)?;
        standin.save(path)?;
        Ok(standin)
    }

    /// Sets the owner's label, trimmed; an empty one goes back to the default. It must be one
    /// line. One that doesn't say it is an AI is kept as given and gets [`AI_SUFFIX`] when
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
    /// default, or the owner's label, with [`AI_SUFFIX`] added when it doesn't say it is an
    /// AI.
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

    /// Why the stand-in would not answer now (empty when it would): it is off, the owner is
    /// not away (`auto` counts as not away until Proofkin reads the Outlook automatic
    /// replies), or it has no topics yet.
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

    /// What `proofkin standin show` prints: the configuration, then whether the stand-in
    /// would be active now, and if not, why and what changes that.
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
            let names: Vec<&str> = self.topics.iter().map(topic_name).collect();
            names.join(", ")
        };
        for (field, value) in [
            ("away", self.away.describe().to_owned()),
            ("label", self.label(profile).describe()),
            ("audience", self.audience.describe()),
            ("escalation", escalation),
            ("limits", self.limits.describe()),
            ("topics", topics),
        ] {
            text.push_str(&format!("  {field:<11} {value}\n"));
        }
        let why = self.inactive();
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
                Inactive::NoTopics => "a later version of Proofkin adds them".to_owned(),
            };
            text.push_str(&format!("  - {}; {fix}\n", reason.reason()));
        }
        text
    }
}

/// A topic's name, as `show` lists it.
fn topic_name(topic: &Value) -> &str {
    topic
        .get("name")
        .and_then(Value::as_str)
        .or_else(|| topic.as_str())
        .unwrap_or("(no name)")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::profile::{WorkIqAccount, WorkIqConnection};

    /// Profile alice in `root`, signed in to Work IQ with `display_name` if given.
    fn profile(root: &Path, display_name: Option<&str>) -> Profile {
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

    fn people(list: &[&str]) -> Vec<String> {
        list.iter().map(|&text| text.to_owned()).collect()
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

    /// A label must say it is an AI: one without the word "AI" gets " (AI)" added and says
    /// so, also when the file was changed by hand; one with it is kept as given; one of more
    /// than one line is refused; an empty one is the default again.
    #[test]
    fn a_label_without_the_word_ai_gets_ai_added() {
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
        for kept in [
            "Alice's AI assistant",
            "AI helper for Alice",
            "Alice (AI)",
            "Alice's AI-assistant",
        ] {
            standin.set_label(kept).unwrap();
            let label = standin.label_for("Alice");
            assert_eq!((label.text.as_str(), label.ai_added), (kept, false));
            assert_eq!(label.describe(), format!("{kept:?}"));
        }
        for added in ["Alice's MAIL bot", "Alice's ai helper", "Alice's AIbot"] {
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
        assert_eq!(standin.label.as_deref(), Some("Alice's AIbot"));
        standin.set_label(" ").unwrap();
        assert_eq!(standin.label, None);
        assert!(standin.label_for("Alice").default);
    }

    /// Saving and loading keeps the fields this version doesn't know, at the top (never,
    /// channels, status_message, ...) and inside audience, escalation and limits, and keeps
    /// the topics as they are; a change through `update` keeps them too. The file is written
    /// through a temporary file renamed into place, owner-only, with nothing left behind.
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
                "mcp": [],
                "mode": "answer"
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
        let never = json!(["HR", "legal", "personal matters"]);
        assert_eq!(standin.other["never"], never);
        assert_eq!(standin.audience.other["groups"], json!(["payments"]));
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

        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, [FILE], "a temporary or lock file was left behind");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = path.metadata().unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    /// The stand-in would be active only when it is on, the owner is away (`away on`; `auto`
    /// counts as not away until Outlook automatic replies are read) and it has topics; when
    /// it isn't, it says why.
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
        standin.topics.push(json!({"name": "payments-release"}));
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

    /// A chat cooldown is a number and a unit (s, m, h or d), from a minute to a day.
    #[test]
    fn the_chat_cooldown_is_a_number_and_a_unit_from_a_minute_to_a_day() {
        assert_eq!(parse_cooldown("10m"), Ok(600));
        assert_eq!(parse_cooldown(" 90s "), Ok(90));
        assert_eq!(parse_cooldown("2h"), Ok(7200));
        assert_eq!(parse_cooldown("1d"), Ok(86_400));
        for wrong in ["0m", "30s", "2d", "10", "ten minutes", ""] {
            let error = parse_cooldown(wrong).unwrap_err();
            assert!(error.contains("from 1m to 1d"), "{wrong}: {error}");
        }
    }

    /// Neither limit can be turned off: replies per asker per day are 1 to 50 and the chat
    /// cooldown a minute to a day. A limit left out is kept, a refused change changes
    /// nothing, and a limit out of range in a file changed by hand counts as the nearest it
    /// may be.
    #[test]
    fn the_limits_cannot_be_turned_off() {
        let mut limits = Limits::default();
        limits.set(Some(3), None).unwrap();
        limits.set(None, Some(1800)).unwrap();
        assert_eq!(limits.per_asker_per_day(), 3);
        assert_eq!(limits.cooldown_secs(), 1800);
        assert_eq!(
            limits.describe(),
            "3 replies a day per asker, and at least 30m between two replies in a chat"
        );
        let before = limits.clone();
        let wrong: [(Option<u32>, Option<u64>); 6] = [
            (Some(0), None),
            (Some(51), None),
            (None, Some(0)),
            (None, Some(30)),
            (None, Some(86_401)),
            (Some(4), Some(0)),
        ];
        for (per_day, cooldown) in wrong {
            assert!(
                limits.set(per_day, cooldown).is_err(),
                "{per_day:?} {cooldown:?}"
            );
        }
        assert_eq!(limits, before, "a refused change changed the limits");
        limits.set(Some(1), Some(60)).unwrap();
        assert_eq!(
            limits.describe(),
            "1 reply a day per asker, and at least 1m between two replies in a chat"
        );
        let edited: Limits = serde_json::from_value(json!({
            "replies_per_asker_per_day": 0,
            "chat_cooldown_secs": 0
        }))
        .unwrap();
        assert_eq!(edited.per_asker_per_day(), 1);
        assert_eq!(edited.cooldown_secs(), 60);
    }

    /// Audience entries are email addresses or Teams user IDs, kept as given (trimmed, each
    /// once). Allowing people answers only them, denying people answers everyone but them,
    /// and everyone answers everyone; a refused change changes nothing, and each keeps the
    /// audience's fields this version doesn't know.
    #[test]
    fn audience_entries_are_kept_as_given() {
        let mut audience = Audience::default();
        assert_eq!(audience.describe(), "everyone");
        let guid = "8f3c1b2a-4d5e-6f70-8192-a3b4c5d6e7f8";
        let allow = people(&[
            " Sam.Lee@Contoso.com ",
            "29:1a2b3c",
            "",
            "Sam.Lee@Contoso.com",
            guid,
        ]);
        audience.set_allow(&allow).unwrap();
        assert!(!audience.everyone);
        assert_eq!(audience.allow, ["Sam.Lee@Contoso.com", "29:1a2b3c", guid]);
        assert_eq!(
            audience.describe(),
            format!("only Sam.Lee@Contoso.com, 29:1a2b3c, {guid}")
        );
        audience
            .set_deny(&people(&["someone@fabrikam.com"]))
            .unwrap();
        assert!(audience.everyone);
        assert!(audience.allow.is_empty());
        assert_eq!(audience.describe(), "everyone but someone@fabrikam.com");
        let wrong: [&[&str]; 5] = [&["Sam Lee"], &["sam"], &["8f3c1b2a"], &[""], &[]];
        for people_given in wrong {
            assert!(
                audience.set_allow(&people(people_given)).is_err(),
                "{people_given:?}"
            );
        }
        assert!(audience.everyone);
        assert_eq!(audience.deny, ["someone@fabrikam.com"]);
        audience.other.insert("groups".into(), json!(["payments"]));
        audience.set_everyone();
        assert_eq!(audience.describe(), "everyone");
        assert_eq!(audience.other["groups"], json!(["payments"]));
    }

    /// The escalation contact is a name and maybe a Teams user (an email address or a Teams
    /// user ID). Setting it again replaces both and keeps the contact's fields this version
    /// doesn't know; one without a name, or with a Teams user that isn't one, is refused.
    #[test]
    fn the_escalation_contact_has_a_name_and_maybe_a_teams_user() {
        let mut standin = StandIn::default();
        standin
            .set_escalation(" Megan Bowen ", Some("megan@contoso.com"))
            .unwrap();
        let contact = standin.escalation.clone().unwrap();
        assert_eq!(contact.name, "Megan Bowen");
        assert_eq!(contact.teams_user.as_deref(), Some("megan@contoso.com"));
        assert_eq!(
            contact.describe(),
            "Megan Bowen (Teams user megan@contoso.com)"
        );
        let other = &mut standin.escalation.as_mut().unwrap().other;
        other.insert("note".into(), json!("on call in March"));
        standin.set_escalation("Sam Lee", None).unwrap();
        let contact = standin.escalation.clone().unwrap();
        assert_eq!(contact.describe(), "Sam Lee");
        assert_eq!(contact.other["note"], json!("on call in March"));
        assert!(standin.set_escalation("  ", None).is_err());
        let refused = standin.set_escalation("Megan Bowen", Some("Megan Bowen"));
        assert!(refused.is_err());
        assert_eq!(standin.escalation, Some(contact));
    }
}
