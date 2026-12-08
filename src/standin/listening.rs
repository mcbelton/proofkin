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

use std::collections::HashSet;

use anyhow::{Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::StandIn;
use super::channels::{self, Channel, same_id};
use super::chats::ChatKind;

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

/// Whether `value` is its type's default, which `standin.json` leaves out.
pub(super) fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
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

    /// The chat with its ID trimmed and its name kept on one line, once its ID can be a Teams
    /// chat's; else the field that is wrong (`id`) and why.
    pub fn checked(mut self) -> Result<Self, (&'static str, anyhow::Error)> {
        self.id = self.id.trim().to_owned();
        chat_id(&self.id).map_err(|e| ("id", e))?;
        self.name = channels::clean(&self.name);
        Ok(self)
    }

    /// The chat as `show` gives it: "Design review (group chat): any question to the group,
    /// always".
    pub fn describe(&self) -> String {
        let name = if self.name.is_empty() {
            &self.id
        } else {
            &self.name
        };
        format!(
            "{} ({}): {}",
            name,
            self.kind.describe(),
            self.listen().describe()
        )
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

    /// The team with its ID trimmed and its name kept on one line, once its ID can be a
    /// team's; else the field that is wrong (`id`) and why.
    pub fn checked(mut self) -> Result<Self, (&'static str, anyhow::Error)> {
        self.id = self.id.trim().to_owned();
        if !channels::team_id_ok(&self.id) {
            return Err(("id", not_a_team_id(&self.id)));
        }
        self.name = channels::clean(&self.name);
        Ok(self)
    }

    /// The team as `show` gives it: "Payments: when you're mentioned, while you're away".
    pub fn describe(&self) -> String {
        let name = if self.name.is_empty() {
            &self.id
        } else {
            &self.name
        };
        format!("{name}: {}", self.listen().describe())
    }
}

/// A channel the owner lists through the web UI, with its names kept on one line, once it has
/// both IDs, each one a Teams ID, or (as one written by hand) neither, but both names; else
/// the field that is wrong and why.
pub fn checked_channel(mut channel: Channel) -> Result<Channel, (&'static str, anyhow::Error)> {
    channel.team = channels::clean(&channel.team);
    channel.channel = channels::clean(&channel.channel);
    channel.team_id = trimmed(channel.team_id);
    channel.channel_id = trimmed(channel.channel_id);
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
    /// for a group or meeting chat, else as [`StandIn::unlisted_chats`] says: in a 1:1 chat,
    /// any message is a question to the owner; in a group or meeting chat, one that @mentions
    /// them. A watched channel isn't a chat: see [`StandIn::listening_in_channel`].
    pub fn listening_in_chat(&self, chat: &str, kind: ChatKind) -> Listen {
        let one_on_one = kind == ChatKind::OneOnOne;
        if !one_on_one && let Some(listed) = self.chats.iter().find(|c| same_id(&c.id, chat)) {
            return listed.listen();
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
    /// the owner listed the channel, else as they listed its team, else not at all.
    pub fn listening_in_channel(&self, team: &str, channel: &str) -> Listen {
        let listed = self.channels.iter().find(|c| {
            c.team_id.as_deref().is_some_and(|id| same_id(id, team))
                && c.channel_id
                    .as_deref()
                    .is_some_and(|id| same_id(id, channel))
        });
        if let Some(listed) = listed {
            return listed.listen();
        }
        match self.teams.iter().find(|t| same_id(&t.id, team)) {
            Some(listed) => listed.listen(),
            None => Listen::OFF,
        }
    }

    /// Whether the stand-in answers somewhere always, even while the owner isn't away: a
    /// listed chat, team or looked-up channel set to `always` and not off. Unlisted chats
    /// answer only while the owner is away.
    pub fn listens_always(&self) -> bool {
        self.chats.iter().any(|chat| chat.listen().always())
            || self.teams.iter().any(|team| team.listen().always())
            || self
                .channels
                .iter()
                .any(|channel| channel.resolved() && channel.listen().always())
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
    /// [`ListenedChat::checked`]), keeping the fields this version doesn't know of those
    /// listed already. Refuses a chat listed twice; when one is refused, nothing changes.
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
            if let Some(old) = self.chats.iter().find(|old| same_id(&old.id, &chat.id)) {
                chat.other = merged(&old.other, chat.other);
            }
            kept.push(chat);
        }
        self.chats = kept;
        Ok(())
    }

    /// Sets the teams the owner lists, each checked (see [`ListenedTeam::checked`]), keeping
    /// the fields this version doesn't know of those listed already. Refuses a team listed
    /// twice; when one is refused, nothing changes.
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
            if let Some(old) = self.teams.iter().find(|old| same_id(&old.id, &team.id)) {
                team.other = merged(&old.other, team.other);
            }
            kept.push(team);
        }
        self.teams = kept;
        Ok(())
    }

    /// Sets the watched channels, as the web UI lists them, each checked (see
    /// [`checked_channel`]), keeping the fields this version doesn't know of those watched
    /// already. Refuses a channel listed twice; when one is refused, nothing changes.
    pub fn set_listened_channels(&mut self, list: Vec<Channel>) -> Result<()> {
        not_too_many(&list, "channels")?;
        let mut kept: Vec<Channel> = Vec::new();
        for channel in list {
            let mut channel = checked_channel(channel).map_err(|(_, e)| e)?;
            if kept.iter().any(|old| old.same(&channel)) {
                bail!("the channel {} is listed twice", channel.name());
            }
            if let Some(old) = self.channels.iter().find(|old| old.same(&channel)) {
                channel.other = merged(&old.other, channel.other);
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

#[cfg(test)]
mod tests {
    use serde_json::json;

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
            "mode": "any-question", "when": "always"
        }]);
        assert_eq!(saved["chats"], chat);
        let teams = json!([{ "id": TEAM, "name": "Payments", "mode": "any-question" }]);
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
        assert_eq!(standin.channels, [by_hand]);
    }
}
