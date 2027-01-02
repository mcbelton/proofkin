//! Each repository's settings for messages that ask code owners for approval:
//! `approval-messages.json` in the owner's profile on the boss, owner-only. Nothing is read
//! from a file in a repository, so what a pull request changes can't turn them on.
//!
//! They are the repository's own, by its host, owner and name: one name can be on two hosts.
//! A repository has six, each with its [`Origin`] and its own Reset, and each change is
//! recorded in the settings history (see [`crate::settings_history`]):
//!
//! - whether messages are sent (by default off), which needs a channel or mail;
//! - the one Teams channel they go to (by default none);
//! - whether they mention the whole channel (by default not);
//! - whether they also go by mail to the people who can approve (by default not, also while a
//!   channel gets them);
//! - whether one reminder follows, and after how many working hours (by default off);
//! - the working hours that counts (by default Monday to Friday, 9 to 17, by the boss's clock).
//!
//! What a repository's settings come to is its [`Effective`] value: they, and what limits them:
//! where the repository is connected, the tenant's Work IQ policy and Work IQ's budgets. The
//! most restrictive wins, and it is named. What stops only the channel, as its refused posts do,
//! doesn't stop the mail (see [`Limit::stops`]).
//!
//! Every repository the boss's pull request steps can work on is listed, also one that only a
//! worker's folder is connected to (see [`Connections`]). One that is connected nowhere any
//! more keeps its settings, but sends nothing.

use std::path::PathBuf;

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::outbox;
use super::reminder::{Remind, Reminder, WorkingHours};
use crate::agent::PeerInfo;
use crate::github::RepoStore;
use crate::inbox::repos::{ChannelRef, Invalid};
use crate::overrides::{Level, Origin, Parent};
use crate::profile::Profile;
use crate::project::Named;
use crate::repo_account::RepoRef;
use crate::repo_settings::same_repo;
use crate::settings_history::{self, Values};
use crate::shares::ShareInfo;
use crate::store::FileLock;
use crate::workiq::audit::Audit;
use crate::workiq::channel_refusals::{self, Refusal};

/// The settings' file in the profile's folder.
pub const FILE: &str = "approval-messages.json";
/// What the settings history's keys of these settings start with.
pub const HISTORY_KEY: &str = "approval_messages.";

/// One of a repository's settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Setting {
    On,
    Channel,
    MentionChannel,
    Mail,
    Remind,
    WorkingHours,
}

/// A way a message goes out. Each has its own log and its own outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Channel,
    Mail,
}

impl Setting {
    pub const ALL: [Self; 6] = [
        Self::On,
        Self::Channel,
        Self::MentionChannel,
        Self::Mail,
        Self::Remind,
        Self::WorkingHours,
    ];

    /// Its name, as the file, the settings history and an [`Invalid`] value name it.
    pub fn name(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::Channel => "channel",
            Self::MentionChannel => "mention_channel",
            Self::Mail => "mail",
            Self::Remind => "remind",
            Self::WorkingHours => "working_hours",
        }
    }
}

/// A repository's settings, each none while the owner hasn't set it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoMessages {
    #[serde(flatten)]
    pub repo: RepoRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    on: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    channel: Option<ChannelRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mention_channel: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mail: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    remind: Option<Remind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    working_hours: Option<WorkingHours>,
    /// Settings a newer release wrote, kept as they are.
    #[serde(flatten)]
    newer: Map<String, Value>,
}

impl RepoMessages {
    /// `repo`'s settings before the owner set any.
    pub fn new(repo: RepoRef) -> Self {
        Self {
            repo,
            on: None,
            channel: None,
            mention_channel: None,
            mail: None,
            remind: None,
            working_hours: None,
            newer: Map::new(),
        }
    }

    /// Whether the owner turned its messages on. Whether any is sent is its [`Effective`]
    /// value's to say.
    pub fn on(&self) -> bool {
        self.on.unwrap_or(false)
    }

    pub fn channel(&self) -> Option<&ChannelRef> {
        self.channel.as_ref()
    }

    /// Whether its messages mention the whole channel.
    pub fn mention_channel(&self) -> bool {
        self.mention_channel.unwrap_or(false)
    }

    /// Whether its messages also go by mail to the people who can approve.
    pub fn mail(&self) -> bool {
        self.mail.unwrap_or(false)
    }

    /// Whether the owner chose `route` for its messages, whether they are on or not.
    pub fn chose(&self, route: Route) -> bool {
        match route {
            Route::Channel => self.channel.is_some(),
            Route::Mail => self.mail(),
        }
    }

    /// Whether a reminder follows each message, and after how many working hours.
    pub fn remind(&self) -> Remind {
        self.remind.unwrap_or_default()
    }

    /// The working hours that counts.
    pub fn working_hours(&self) -> WorkingHours {
        self.working_hours.clone().unwrap_or_default()
    }

    /// When its reminders go, if at all, or why that can't be told.
    pub fn reminder(&self) -> Result<Option<Reminder>> {
        Reminder::of(self.remind(), &self.working_hours())
    }

    /// `setting`'s own value, null while it isn't set.
    fn own(&self, setting: Setting) -> Value {
        match setting {
            Setting::On => json!(self.on),
            Setting::Channel => json!(self.channel),
            Setting::MentionChannel => json!(self.mention_channel),
            Setting::Mail => json!(self.mail),
            Setting::Remind => json!(self.remind),
            Setting::WorkingHours => json!(self.working_hours),
        }
    }

    /// Where `setting`'s value comes from: set for this repository, or its default, which its
    /// Reset gives it.
    pub fn origin(&self, setting: Setting) -> Origin {
        let default = match setting {
            Setting::On | Setting::MentionChannel | Setting::Mail => json!(false),
            Setting::Channel => Value::Null,
            Setting::Remind => json!(Remind::default()),
            Setting::WorkingHours => json!(WorkingHours::default()),
        };
        let own = self.own(setting);
        let set_at = (!own.is_null()).then_some(Level::Repository);
        let value = if own.is_null() { default.clone() } else { own };
        Origin::of(value, default, set_at, Parent::Default)
    }

    /// Each setting with where its value comes from.
    pub fn origins(&self) -> Vec<(Setting, Origin)> {
        Setting::ALL
            .into_iter()
            .map(|setting| (setting, self.origin(setting)))
            .collect()
    }

    /// Whether nothing is set.
    fn is_empty(&self) -> bool {
        self.newer.is_empty() && Setting::ALL.iter().all(|s| self.own(*s).is_null())
    }

    /// Makes `change`, then checks what it makes. On an error, nothing changed.
    fn apply(&mut self, change: Change) -> Result<()> {
        let mut next = self.clone();
        if let Some(on) = change.on {
            next.on = on;
        }
        if let Some(channel) = change.channel {
            next.channel = channel.map(ChannelRef::trimmed);
        }
        if let Some(mention) = change.mention_channel {
            next.mention_channel = mention;
        }
        if let Some(mail) = change.mail {
            next.mail = mail;
        }
        if let Some(remind) = change.remind {
            let read = remind.map(|text| text.parse()).transpose();
            next.remind = read.map_err(|e| invalid(Setting::Remind, format!("{e:#}")))?;
        }
        if let Some(hours) = change.working_hours {
            let read = hours.map(|text| text.parse().and_then(WorkingHours::checked));
            let read = read.transpose();
            next.working_hours =
                read.map_err(|e| invalid(Setting::WorkingHours, format!("{e:#}")))?;
        }
        next.validate()?;
        *self = next;
        Ok(())
    }

    fn validate(&self) -> Result<()> {
        let Some(channel) = &self.channel else {
            if self.on() && !self.mail() {
                return Err(invalid(
                    Setting::Channel,
                    "messages to code owners need a Teams channel or mail while they are on: \
                     choose a channel, turn mail on, or turn them off",
                ));
            }
            return Ok(());
        };
        channel
            .validate()
            .map_err(|e| invalid(Setting::Channel, format!("{e:#}")))?;
        let no_id = |id: &Option<String>| id.as_ref().is_none_or(String::is_empty);
        if no_id(&channel.channel_id) && (channel.channel.is_empty() || channel.team.is_empty()) {
            return Err(invalid(
                Setting::Channel,
                "a Teams channel needs its team's name and its own (team/channel), or its ID",
            ));
        }
        Ok(())
    }
}

/// An [`Invalid`] error in `setting`.
fn invalid(setting: Setting, why: impl Into<String>) -> anyhow::Error {
    Invalid {
        field: setting.name(),
        why: why.into(),
    }
    .into()
}

/// A change to a repository's settings: each given is set, or reset by `Some(None)`; the
/// others stay.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Change {
    pub on: Option<Option<bool>>,
    pub channel: Option<Option<ChannelRef>>,
    pub mention_channel: Option<Option<bool>>,
    pub mail: Option<Option<bool>>,
    /// As [`Remind`] reads it.
    pub remind: Option<Option<String>>,
    /// As [`WorkingHours`] reads them.
    pub working_hours: Option<Option<String>>,
}

impl Change {
    /// The Reset of `setting` alone.
    pub fn reset(setting: Setting) -> Self {
        let mut change = Self::default();
        match setting {
            Setting::On => change.on = Some(None),
            Setting::Channel => change.channel = Some(None),
            Setting::MentionChannel => change.mention_channel = Some(None),
            Setting::Mail => change.mail = Some(None),
            Setting::Remind => change.remind = Some(None),
            Setting::WorkingHours => change.working_hours = Some(None),
        }
        change
    }

    /// The change that gives `setting` the value the settings history kept of it; null resets
    /// it.
    pub(super) fn to_kept(setting: Setting, value: &Value) -> Result<Self> {
        let value = value.clone();
        let mut change = Self::default();
        match setting {
            Setting::On => change.on = Some(serde_json::from_value(value)?),
            Setting::Channel => change.channel = Some(serde_json::from_value(value)?),
            Setting::MentionChannel => {
                change.mention_channel = Some(serde_json::from_value(value)?);
            }
            Setting::Mail => change.mail = Some(serde_json::from_value(value)?),
            Setting::Remind => change.remind = Some(serde_json::from_value(value)?),
            Setting::WorkingHours => change.working_hours = Some(serde_json::from_value(value)?),
        }
        Ok(change)
    }
}

/// The repositories' settings, as their file keeps them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalMessages {
    #[serde(default)]
    repos: Vec<RepoMessages>,
    /// What a newer release wrote beside them, kept as it is.
    #[serde(flatten)]
    newer: Map<String, Value>,
}

impl ApprovalMessages {
    /// Where `profile` keeps them.
    pub fn path(profile: &Profile) -> PathBuf {
        profile.dir.join(FILE)
    }

    /// `profile`'s settings: none when it has none yet.
    pub fn load(profile: &Profile) -> Result<Self> {
        crate::inbox::read(&Self::path(profile))
    }

    /// `repo`'s settings: nothing set when the owner set none.
    pub fn of(&self, repo: &RepoRef) -> RepoMessages {
        self.repos
            .iter()
            .find(|settings| same_repo(&settings.repo, repo))
            .cloned()
            .unwrap_or_else(|| RepoMessages::new(repo.clone()))
    }

    /// The repository `text` names (`HOST/SLUG`, or a slug on github.com alone), in any case,
    /// among those with settings and those `connections` has a folder of.
    pub fn named(&self, connections: &Connections, text: &str) -> Result<RepoRef> {
        let text = text.trim();
        let set = self.repos.iter().map(|settings| &settings.repo);
        let connected = connections.folders.iter().map(|folder| &folder.repo);
        set.chain(connected)
            .find(|repo| {
                repo.to_string().eq_ignore_ascii_case(text)
                    || (repo.host.eq_ignore_ascii_case("github.com")
                        && repo.slug.eq_ignore_ascii_case(text))
            })
            .cloned()
            .ok_or_else(|| anyhow!("“{text}”: {}", not_connected(&connections.offline)))
    }

    /// The repositories `text` names in any form a project takes (`owner/name`, with its host or
    /// as a URL), by name, among those with settings and those `connections` has a folder of:
    /// more than one when it names no host and several have it.
    pub fn matching(&self, connections: &Connections, text: &str) -> Vec<RepoRef> {
        let wanted = Named::saved(text.trim());
        let set = self.repos.iter().map(|settings| &settings.repo);
        let connected = connections.folders.iter().map(|folder| &folder.repo);
        let mut found: Vec<RepoRef> = Vec::new();
        for repo in set.chain(connected) {
            if wanted.is(Some(&repo.host), &repo.slug) && !found.iter().any(|r| same_repo(r, repo))
            {
                found.push(repo.clone());
            }
        }
        found.sort_by_key(ToString::to_string);
        found
    }

    /// The one repository of [`Self::matching`]; a name on several hosts is refused without
    /// its host.
    pub fn find(&self, connections: &Connections, text: &str) -> Result<RepoRef> {
        let mut found = self.matching(connections, text);
        match found.len() {
            1 => Ok(found.remove(0)),
            0 => bail!("“{text}”: {}", not_connected(&connections.offline)),
            _ => {
                let names: Vec<String> = found.iter().map(ToString::to_string).collect();
                bail!(
                    "“{text}” is on several hosts: name it with its host, as {}",
                    names.join(" or ")
                )
            }
        }
    }

    /// What `change` would make of the settings of `repo`, saving nothing. `repo` must have
    /// settings already or be one that `connections` has a folder of.
    pub fn planned(
        &self,
        connections: &Connections,
        repo: &RepoRef,
        change: Change,
    ) -> Result<RepoMessages> {
        let mut settings = self.of(repo);
        let known = !settings.is_empty();
        if let (false, Place::NotConnected { offline }) = (known, connections.place(repo)) {
            bail!("{repo}: {}", not_connected(&offline));
        }
        settings.apply(change)?;
        Ok(settings)
    }

    /// Each value set, as the settings history records it, under
    /// `approval_messages.HOST/SLUG.NAME`, its repository in lower case.
    pub fn values(&self) -> Values {
        self.repos
            .iter()
            .flat_map(|settings| {
                let repo = settings.repo.to_string().to_ascii_lowercase();
                Setting::ALL.into_iter().map(move |setting| {
                    let key = format!("{HISTORY_KEY}{repo}.{}", setting.name());
                    (key, settings.own(setting))
                })
            })
            .filter(|(_, value)| !value.is_null())
            .collect()
    }

    /// Every repository `connections` has a folder of for pull request steps, and every one
    /// with settings, by name, each with what its settings come to with `workiq`.
    pub fn listed(&self, connections: &Connections, workiq: &WorkIq) -> Vec<Listed> {
        let mut repos: Vec<RepoRef> = self.repos.iter().map(|s| s.repo.clone()).collect();
        for folder in connections.folders.iter().filter(|f| f.pull_requests) {
            if !repos.iter().any(|repo| same_repo(repo, &folder.repo)) {
                repos.push(folder.repo.clone());
            }
        }
        repos.sort_by_key(|repo| repo.to_string().to_ascii_lowercase());
        repos
            .into_iter()
            .map(|repo| Listed::of(self.of(&repo), connections, workiq))
            .collect()
    }
}

/// Refuses a digital worker: the settings are its owner's.
pub fn owners_only(profile: &Profile) -> Result<()> {
    if let Some(owner) = &profile.config.owner {
        bail!(
            "'{}' is a digital worker of '{owner}': messages to code owners are set on '{owner}'",
            profile.name
        );
    }
    Ok(())
}

/// Makes each of `changes` to the settings of its repository in `profile`, all or none, only if
/// `may` accepts the settings as they are saved then, under their lock. It records them in the
/// settings history as made by `origin`, and returns the settings. A repository must have
/// settings already or be one that `connections` has a folder of. On an error, nothing
/// changed. Only [`super::Prepared::save`] calls it, after the owner's checks.
pub(super) fn set_all_if(
    profile: &Profile,
    connections: &Connections,
    changes: Vec<(RepoRef, Change)>,
    origin: &settings_history::Origin,
    may: impl FnOnce(&ApprovalMessages) -> Result<()>,
) -> Result<Vec<RepoMessages>> {
    owners_only(profile)?;
    let path = ApprovalMessages::path(profile);
    let _lock = FileLock::acquire(&path)?;
    let mut all: ApprovalMessages = crate::inbox::read(&path)?;
    may(&all)?;
    let before = all.clone();
    let mut set = Vec::with_capacity(changes.len());
    for (repo, change) in changes {
        let settings = all.planned(connections, &repo, change)?;
        all.repos.retain(|other| !same_repo(&other.repo, &repo));
        if !settings.is_empty() {
            all.repos.push(settings.clone());
            all.repos
                .sort_by_key(|settings| settings.repo.to_string().to_ascii_lowercase());
        }
        set.push(settings);
    }
    if all != before {
        crate::inbox::write(&path, &all)?;
        settings_history::record(&profile.dir, origin, &before.values(), &all.values());
    }
    Ok(set)
}

/// A folder connected to a repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Folder {
    pub repo: RepoRef,
    /// The agent that has it: this profile, a digital worker of it, or a peer.
    pub agent: String,
    /// Whether it takes pull request steps.
    pub pull_requests: bool,
}

/// The folders the boss knows to be connected to repositories.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Connections {
    pub folders: Vec<Folder>,
    /// The allowlisted peers that are offline, whose folders aren't known now.
    pub offline: Vec<String>,
}

impl Connections {
    /// The folders of `profile` and its digital workers on this machine, as they recorded
    /// them, and those that the connected `peers` say they share with it.
    pub fn of(profile: &Profile, peers: &[PeerInfo]) -> Result<Self> {
        let mut folders = recorded(profile)?;
        for worker in crate::workers::workers_of(profile)? {
            folders.extend(recorded(&worker)?);
        }
        for peer in peers {
            folders.extend(peer.shares.iter().filter_map(|share| shared(peer, share)));
        }
        let workers = crate::trust::Own::of(profile).peers;
        let offline = profile
            .trust()?
            .peers
            .into_iter()
            .filter(|known| !peers.iter().any(|peer| peer.id == known.id))
            .filter(|known| !workers.contains(&known.id))
            .map(|known| known.name)
            .collect();
        Ok(Self { folders, offline })
    }

    /// Where `repo` is connected.
    pub fn place(&self, repo: &RepoRef) -> Place {
        let mut agents: Vec<String> = self
            .folders
            .iter()
            .filter(|folder| same_repo(&folder.repo, repo))
            .map(|folder| folder.agent.clone())
            .collect();
        agents.sort();
        agents.dedup();
        if agents.is_empty() {
            Place::NotConnected {
                offline: self.offline.clone(),
            }
        } else {
            Place::Connected { agents }
        }
    }
}

/// The folders `profile` linked to repositories.
fn recorded(profile: &Profile) -> Result<Vec<Folder>> {
    let shares = profile.shares()?;
    let linked = RepoStore::load(&profile.repos_path())?.repos;
    Ok(linked
        .into_iter()
        .map(|linked| Folder {
            pull_requests: shares.get(&linked.name).is_some_and(|share| {
                share.path == linked.path && share.worktrees && share.pull_requests
            }),
            repo: RepoRef {
                host: linked.host.to_ascii_lowercase(),
                slug: linked.slug,
            },
            agent: profile.name.clone(),
        })
        .collect())
}

/// The folder `share` of `peer`, if it is connected to a repository.
fn shared(peer: &PeerInfo, share: &ShareInfo) -> Option<Folder> {
    let (host, slug) = share.repo_parts()?;
    Some(Folder {
        repo: RepoRef {
            host: host.to_ascii_lowercase(),
            slug: slug.to_owned(),
        },
        agent: peer.name.clone(),
        pull_requests: share.pull_requests,
    })
}

/// Where a repository is connected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// These agents have a folder of it.
    Connected { agents: Vec<String> },
    /// No agent the boss can ask has a folder of it. A peer that is `offline` may have one;
    /// with none offline, it is connected nowhere any more.
    NotConnected { offline: Vec<String> },
}

/// A repository, as the settings list it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub settings: RepoMessages,
    pub place: Place,
    pub effective: Effective,
}

impl Listed {
    /// `settings` with where their repository is connected and what they come to.
    pub fn of(settings: RepoMessages, connections: &Connections, workiq: &WorkIq) -> Self {
        let place = connections.place(&settings.repo);
        Self {
            effective: Effective::of(&settings, &place, workiq),
            settings,
            place,
        }
    }

    /// Whether its messages are on, but something stops them.
    pub fn stopped(&self) -> bool {
        self.settings.on() && !self.effective.sends
    }

    /// It in lines: what its settings come to, each value with where it comes from, where the
    /// repository is connected, and what else limits it.
    pub fn describe(&self) -> String {
        let settings = &self.settings;
        let switch = |on| if on { "on" } else { "off" }.to_owned();
        let mut text = format!("{}: {}\n", settings.repo, self.effective.shown);
        for (setting, origin) in settings.origins() {
            let value = match setting {
                Setting::On => switch(settings.on()),
                Setting::Channel => settings
                    .channel()
                    .map_or_else(|| "none".to_owned(), ChannelRef::describe),
                Setting::MentionChannel => switch(settings.mention_channel()),
                Setting::Mail => switch(settings.mail()),
                Setting::Remind => settings.remind().to_string(),
                Setting::WorkingHours => settings.working_hours().describe(),
            };
            let name = setting.name().replace('_', "-");
            text += &format!("  {name}: {value} ({})\n", origin.shown);
        }
        if let Place::Connected { agents } = &self.place {
            text += &format!("  connected on: {}\n", agents.join(", "));
        }
        // While they are on, what they come to names the first.
        let named = usize::from(settings.on());
        for limit in self.effective.limits.iter().skip(named) {
            text += &format!("  limited by: {}\n", limit.describe());
        }
        text
    }

    /// It as JSON: each value with its origin, where the repository is connected, whether its
    /// messages are sent and what limits them.
    pub fn to_json(&self) -> Value {
        let settings = &self.settings;
        let origins: Map<String, Value> = settings
            .origins()
            .into_iter()
            .map(|(setting, origin)| (setting.name().to_owned(), json!(origin)))
            .collect();
        let (agents, offline): (&[String], &[String]) = match &self.place {
            Place::Connected { agents } => (agents, &[]),
            Place::NotConnected { offline } => (&[], offline),
        };
        let limits: Vec<String> = self.effective.limits.iter().map(Limit::describe).collect();
        json!({
            "repo": settings.repo.to_string(),
            "on": settings.on(),
            "channel": settings.channel(),
            "channel_shown": settings.channel().map(ChannelRef::describe),
            "mention_channel": settings.mention_channel(),
            "mail": settings.mail(),
            "remind": settings.remind(),
            "working_hours": settings.working_hours(),
            "working_hours_parts": settings.working_hours().parts(),
            "working_hours_shown": settings.working_hours().describe(),
            "origins": origins,
            "agents": agents,
            "offline": offline,
            "sends": self.effective.sends,
            "limits": limits,
            "shown": self.effective.shown,
        })
    }
}

/// Whether the tenant's Work IQ policy allows messages in Teams channels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Policy {
    /// No message was tried yet: only a real one tells.
    #[default]
    NotKnown,
    Allowed,
    /// It refused the last message: a decision, not a failure to try again.
    Denied,
}

/// What a budget of Work IQ calls is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Per {
    Day,
    Run,
}

/// One of a profile's budgets of Work IQ calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Budget {
    pub per: Per,
    pub profile: String,
    pub calls: u32,
    pub left: u32,
}

impl Budget {
    /// What is left of it, or how to raise it once it is used up.
    pub fn describe(&self) -> String {
        let Self {
            profile,
            calls,
            left,
            ..
        } = self;
        match (self.per, left) {
            (Per::Day, 0) => format!(
                "the daily Work IQ budget of {calls} calls is used up: raise it with `proofkin \
                 workiq budget --per-day <calls> --profile {profile}`, or wait until tomorrow"
            ),
            (Per::Run, 0) => format!(
                "the Work IQ budget of {calls} calls per run is used up: raise it with `proofkin \
                 workiq budget --per-run <calls> --profile {profile}`"
            ),
            (Per::Day, _) => format!("{left} of the {calls} Work IQ calls a day are left today"),
            (Per::Run, _) => format!("{left} of the {calls} Work IQ calls a run may make are left"),
        }
    }
}

/// What Work IQ lets a profile send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkIq {
    /// Why it has no Work IQ account to send with, if it has none.
    pub no_account: Option<String>,
    pub policy: Policy,
    /// The channels where the policy refused the account's last check or message, whatever
    /// `policy` says.
    pub refused: Vec<Refusal>,
    /// Why `refused` can't be read, if it can't: any channel may be one of them.
    pub unread: Option<String>,
    /// The IDs of the channels where the last message to code owners was posted.
    pub posted: Vec<String>,
    pub budgets: Vec<Budget>,
}

impl WorkIq {
    /// What it lets `profile` send now, in the run `run` if one is given. Of the tenant's
    /// policy, only the channels it refused and those a message was posted in are known. Outside
    /// a run, only the day's budget counts the calls.
    pub fn of(profile: &Profile, run: Option<&str>) -> Self {
        let audit = Audit::for_profile(profile);
        let used = audit.usage(run);
        let budget = |per, calls: u32, used| Budget {
            per,
            profile: profile.name.clone(),
            calls,
            left: calls.saturating_sub(used),
        };
        let mut budgets = vec![budget(Per::Day, audit.budget().per_day(), used.today)];
        if let Some(calls) = used.run {
            budgets.push(budget(Per::Run, audit.budget().per_run(), calls));
        }
        let (no_account, refused) = match profile.workiq_account() {
            Ok((holder, account)) => (None, channel_refusals::of(&holder, &account)),
            Err(e) => (Some(format!("{e:#}")), Ok(Vec::new())),
        };
        let (refused, unread) = match refused {
            Ok(refused) => (refused, None),
            Err(e) => (Vec::new(), Some(format!("{e:#}"))),
        };
        Self {
            no_account,
            policy: Policy::NotKnown,
            refused,
            unread,
            posted: outbox::posted_in(&profile.dir),
            budgets,
        }
    }

    fn refusal_in(&self, channel: Option<&ChannelRef>) -> Option<&Refusal> {
        let id = channel?.channel_id.as_ref()?;
        self.refused
            .iter()
            .find(|refusal| refusal.channel_id == *id)
    }

    /// What is known of the tenant's policy for messages in `channel`.
    pub(super) fn policy_in(&self, channel: Option<&ChannelRef>) -> Policy {
        let id = channel.and_then(|channel| channel.channel_id.as_ref());
        if self.refusal_in(channel).is_some() {
            Policy::Denied
        } else if id.is_some_and(|id| self.posted.contains(id)) {
            Policy::Allowed
        } else {
            self.policy
        }
    }

    /// What stops messages in `channel` when the policy refused the last one there, or may have.
    pub(super) fn denied_in(&self, channel: Option<&ChannelRef>) -> Option<Limit> {
        if let Some(why) = &self.unread {
            return Some(Limit::RefusalsUnread(why.clone()));
        }
        (self.policy_in(channel) == Policy::Denied).then(|| {
            let refusal = self.refusal_in(channel);
            let words = refusal.map(|refusal| (refusal.why.clone(), refusal.fix.clone()));
            let (why, fix) = words.unwrap_or_default();
            Limit::Policy { why, fix }
        })
    }

    /// The budget with the fewest calls left.
    fn tightest(&self) -> Option<&Budget> {
        self.budgets.iter().min_by_key(|budget| budget.left)
    }
}

/// Something that stops a repository's messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Limit {
    NotConnected {
        offline: Vec<String>,
    },
    NoChannel,
    NoAccount(String),
    /// Work IQ refused the last message in the channel as the tenant's policy does: why and what
    /// changes that, in its answer's words when they are known. The channel's own settings can be
    /// the reason too.
    Policy {
        why: String,
        fix: String,
    },
    /// Whether the policy refused the last message in the channel can't be read, and why.
    RefusalsUnread(String),
    Budget(Budget),
}

impl Limit {
    /// Whether it stops what goes by `route`: what is about the channel doesn't stop the mail.
    pub fn stops(&self, route: Route) -> bool {
        match self {
            Self::NoChannel | Self::Policy { .. } | Self::RefusalsUnread(_) => {
                route == Route::Channel
            }
            Self::NotConnected { .. } | Self::NoAccount(_) | Self::Budget(_) => true,
        }
    }

    /// It in words, with who can change it.
    pub fn describe(&self) -> String {
        match self {
            Self::NotConnected { offline } => not_connected(offline),
            Self::NoChannel => "no Teams channel is set".to_owned(),
            Self::NoAccount(why) => why.clone(),
            Self::Policy { why, fix } => {
                let refused = if why.is_empty() {
                    "the tenant's Work IQ policy doesn't allow messages in Teams channels: an \
                     admin can change it in the Microsoft 365 admin center (Agents, Tools, Work \
                     IQ MCP); it takes up to 24 hours to apply"
                        .to_owned()
                } else {
                    let stop = |text: &str| text.trim_end_matches('.').to_owned();
                    format!(
                        "Work IQ refused the last message in this channel: {}. To change that: {}",
                        stop(why),
                        stop(fix)
                    )
                };
                format!(
                    "{refused}. Then check the channel again (`proofkin workiq check-writes \
                     --channel`): its refusal holds until a check posts there"
                )
            }
            Self::RefusalsUnread(why) => format!(
                "whether Work IQ's policy refused the last message in this channel can't be \
                 read: {why}"
            ),
            Self::Budget(budget) => budget.describe(),
        }
    }
}

/// Why a repository that isn't connected sends nothing, naming the peers that are `offline`.
fn not_connected(offline: &[String]) -> String {
    if offline.is_empty() {
        return "it isn't connected on this machine or any peer's: connect it first".to_owned();
    }
    format!(
        "no connected peer has a folder of it now; these are offline and may have one: {}",
        offline.join(", ")
    )
}

/// What a repository's settings come to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Effective {
    /// Whether its messages are sent: they are on, and nothing stops them in the channel or by
    /// mail.
    pub sends: bool,
    /// What stops them, or would once they are on: first what holds longest. With both a channel
    /// and mail, it may be only the channel's.
    pub limits: Vec<Limit>,
    /// It in words, with what limits it.
    pub shown: String,
}

impl Effective {
    /// What `settings` come to for a repository at `place`, with what `workiq` allows.
    pub fn of(settings: &RepoMessages, place: &Place, workiq: &WorkIq) -> Self {
        let mut limits = Vec::new();
        if let Place::NotConnected { offline } = place {
            limits.push(Limit::NotConnected {
                offline: offline.clone(),
            });
        }
        let channel = settings.channel();
        if settings.on() && channel.is_none() && !settings.mail() {
            limits.push(Limit::NoChannel);
        }
        limits.extend(workiq.no_account.clone().map(Limit::NoAccount));
        if channel.is_some() || !settings.mail() {
            limits.extend(workiq.denied_in(channel));
        }
        let tightest = workiq.tightest();
        limits.extend(
            tightest
                .filter(|budget| budget.left == 0)
                .cloned()
                .map(Limit::Budget),
        );
        let goes = |route| settings.chose(route) && !limits.iter().any(|l| l.stops(route));
        let (posts, mails) = (goes(Route::Channel), goes(Route::Mail));
        let to = channel.map(ChannelRef::describe).unwrap_or_default();
        let shown = match (settings.on(), limits.first()) {
            (false, _) => "Off: nothing is sent".to_owned(),
            (true, Some(limit)) if !posts && !mails => {
                format!("On, but nothing is sent: {}", limit.describe())
            }
            (true, limit) => {
                let mut shown = match (posts, mails) {
                    (true, true) => format!("On, in {to} and by mail"),
                    (true, false) => format!("On, in {to}"),
                    _ => "On, by mail".to_owned(),
                };
                if let Some(budget) = tightest {
                    shown.push_str(&format!(": {}", budget.describe()));
                }
                if posts && workiq.policy_in(channel) == Policy::NotKnown {
                    shown.push_str(
                        "; whether the tenant's Work IQ policy allows it isn't known until the \
                         first message",
                    );
                }
                if let Some(limit) = limit {
                    shown.push_str(&format!(
                        "; nothing is posted in {to}: {}",
                        limit.describe()
                    ));
                }
                shown
            }
        };
        Self {
            sends: settings.on() && (posts || mails),
            limits,
            shown,
        }
    }

    /// What stops what goes by `route`, first what holds longest.
    pub fn stop(&self, route: Route) -> Option<&Limit> {
        self.limits.iter().find(|limit| limit.stops(route))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::tests::peer;
    use crate::settings_history::{By, History, Via};

    const GHE: &str = "corp.ghe.com";

    fn repo(host: &str, slug: &str) -> RepoRef {
        RepoRef {
            host: host.into(),
            slug: slug.into(),
        }
    }

    fn channel(team: &str, channel: &str) -> ChannelRef {
        ChannelRef {
            team: team.into(),
            channel: channel.into(),
            ..ChannelRef::default()
        }
    }

    fn turn_on(team: &str) -> Change {
        Change {
            on: Some(Some(true)),
            channel: Some(Some(channel(team, "Reviews"))),
            ..Change::default()
        }
    }

    /// The boss's profile in `dir`, with no folder of its own.
    fn boss(dir: &tempfile::TempDir) -> Profile {
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        std::fs::create_dir_all(&profile.dir).unwrap();
        profile
    }

    /// The folders of `repos` that the worker dev has.
    fn on_dev(profile: &Profile, repos: &[&str]) -> Connections {
        let folders: Vec<(&str, &str)> = repos.iter().map(|repo| ("app", *repo)).collect();
        Connections::of(profile, &[peer("dev", &folders)]).unwrap()
    }

    /// `change` as [`set_all_if`] makes it, without the owner's checks.
    fn change(
        profile: &Profile,
        connections: &Connections,
        repo: &RepoRef,
        change: Change,
    ) -> Result<RepoMessages> {
        let origin = settings_history::Origin::cli();
        let changes = vec![(repo.clone(), change)];
        let mut set = set_all_if(profile, connections, changes, &origin, |_| Ok(()))?;
        Ok(set.remove(0))
    }

    /// Work IQ with an account, `day` calls left today and `run` in the run.
    fn workiq(policy: Policy, day: u32, run: u32) -> WorkIq {
        let budget = |per, calls, left| Budget {
            per,
            profile: "boss".into(),
            calls,
            left,
        };
        WorkIq {
            no_account: None,
            policy,
            refused: Vec::new(),
            unread: None,
            posted: Vec::new(),
            budgets: vec![budget(Per::Day, 200, day), budget(Per::Run, 25, run)],
        }
    }

    #[test]
    fn the_same_name_on_two_hosts_has_settings_of_its_own_on_each() {
        let dir = tempfile::tempdir().unwrap();
        let boss = boss(&dir);
        let connections = on_dev(&boss, &["github.com/acme/web", "corp.ghe.com/acme/web"]);
        let (public, ghe) = (repo("github.com", "acme/web"), repo(GHE, "acme/web"));
        change(&boss, &connections, &ghe, turn_on("Web")).unwrap();

        let saved = ApprovalMessages::load(&boss).unwrap();
        assert!(saved.of(&ghe).on());
        assert_eq!(saved.of(&public), RepoMessages::new(public.clone()));

        // One repository in any case, as GitHub has it.
        let typed = repo("Corp.GHE.com", "Acme/Web");
        change(&boss, &connections, &typed, turn_on("Platform")).unwrap();
        change(&boss, &connections, &public, turn_on("Open source")).unwrap();
        let saved = ApprovalMessages::load(&boss).unwrap();
        let team = |repo| saved.of(repo).channel().unwrap().team.clone();
        assert_eq!(team(&ghe), "Platform");
        assert_eq!(team(&public), "Open source");
        let listed = saved.listed(&connections, &workiq(Policy::Allowed, 9, 9));
        assert_eq!(listed.len(), 2, "{listed:?}");
    }

    #[test]
    fn a_repository_only_a_workers_folder_is_connected_to_is_listed_and_takes_settings() {
        let dir = tempfile::tempdir().unwrap();
        let boss = boss(&dir);
        let mut dev = peer("dev", &[("app", "acme/web"), ("docs", "acme/docs")]);
        // No pull request step works in this folder.
        dev.shares[1].pull_requests = false;
        let connections = Connections::of(&boss, &[dev]).unwrap();
        let web = repo("github.com", "acme/web");

        let workiq = workiq(Policy::Allowed, 9, 9);
        let listed = ApprovalMessages::default().listed(&connections, &workiq);
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert_eq!(listed[0].settings, RepoMessages::new(web.clone()));
        let agents = vec!["dev".to_owned()];
        assert_eq!(listed[0].place, Place::Connected { agents });
        // Nothing is set, so nothing is sent.
        assert!(!listed[0].effective.sends);
        assert_eq!(listed[0].effective.shown, "Off: nothing is sent");

        change(&boss, &connections, &web, turn_on("Web")).unwrap();
        let listed = ApprovalMessages::load(&boss)
            .unwrap()
            .listed(&connections, &workiq);
        assert!(listed[0].effective.sends, "{listed:?}");
    }

    #[test]
    fn a_repository_the_boss_or_its_offline_digital_worker_linked_stays_connected() {
        let dir = tempfile::tempdir().unwrap();
        let boss = boss(&dir);
        let mut worker = Profile::open_in(dir.path(), "builder").unwrap();
        worker.config.owner = Some("boss".into());
        worker.save().unwrap();
        for (profile, slug) in [(&boss, "acme/web"), (&worker, "acme/api")] {
            let store = RepoStore {
                repos: vec![crate::github::Repo {
                    name: "app".into(),
                    slug: slug.into(),
                    host: "github.com".into(),
                    path: "app".into(),
                    branch: "main".into(),
                }],
            };
            store.save(&profile.repos_path()).unwrap();
        }
        let connections = Connections::of(&boss, &[]).unwrap();
        let place = |slug| connections.place(&repo("github.com", slug));
        let on = |agent: &str| Place::Connected {
            agents: vec![agent.to_owned()],
        };
        assert_eq!(place("acme/web"), on("boss"));
        assert_eq!(place("acme/api"), on("builder"));

        // The settings are the owner's, never a digital worker's.
        let refused = change(
            &worker,
            &connections,
            &repo("github.com", "acme/api"),
            turn_on("Web"),
        );
        assert!(refused.unwrap_err().to_string().contains("set on 'boss'"));
    }

    #[test]
    fn a_repository_connected_nowhere_any_more_keeps_its_settings_and_sends_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let boss = boss(&dir);
        let web = repo("github.com", "acme/web");
        let set = change(&boss, &on_dev(&boss, &["acme/web"]), &web, turn_on("Web")).unwrap();

        let nowhere = Connections::of(&boss, &[]).unwrap();
        let saved = ApprovalMessages::load(&boss).unwrap();
        let workiq = workiq(Policy::Allowed, 9, 9);
        let listed = saved.listed(&nowhere, &workiq);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].settings, set);
        assert_eq!(listed[0].place, Place::NotConnected { offline: vec![] });
        assert!(!listed[0].effective.sends);
        let shown = &listed[0].effective.shown;
        assert!(shown.contains("isn't connected"), "{shown}");

        // A peer that is offline may still have it, so it isn't said to be connected nowhere.
        let away = Connections {
            offline: vec!["dev".into()],
            ..Connections::default()
        };
        let effective = saved.listed(&away, &workiq).remove(0).effective;
        assert!(!effective.sends);
        assert!(
            effective.shown.ends_with("may have one: dev"),
            "{effective:?}"
        );

        // It can still be turned off, but one that was never set or connected takes nothing.
        let off = Change {
            on: Some(Some(false)),
            ..Change::default()
        };
        assert!(!change(&boss, &nowhere, &web, off.clone()).unwrap().on());
        let typo = repo("github.com", "acme/wbe");
        let refused = change(&boss, &nowhere, &typo, off).unwrap_err();
        assert!(
            refused.to_string().contains("connect it first"),
            "{refused}"
        );
    }

    /// Nothing a plan says or a peer sends is one of these settings: a plan has no header for
    /// them, a peer no message, and what a peer says of its folder beside its repository only
    /// lists that repository, off.
    #[test]
    fn nothing_a_plan_says_or_a_peer_sends_turns_messages_on_or_names_their_channel() {
        use crate::plan::Plan;
        use crate::protocol::Message;

        let mut sent = json!({
            "repo": "acme/web", "on": true, "channel": channel("Web", "Reviews"), "agreed": [],
        });
        for kind in ["approval_messages", "repo_notify"] {
            sent["type"] = json!(kind);
            let read: Message = serde_json::from_value(sent.clone()).unwrap();
            assert_eq!(read, Message::Unknown, "{kind}");
        }
        let step = "fix @dev:app Fix the parser";
        assert!(Plan::parse(step).is_ok());
        for header in [
            "notify: on",
            "approval-messages: on",
            "channel: Web/Reviews",
        ] {
            let plan = Plan::parse(&format!("{header}\n{step}"));
            assert!(plan.is_err(), "{header}");
        }

        let dir = tempfile::tempdir().unwrap();
        let boss = boss(&dir);
        let mut dev = peer("dev", &[("app", "acme/web")]);
        let mut share = json!(dev.shares[0]);
        for (name, value) in sent.as_object().unwrap() {
            share[name] = value.clone();
        }
        dev.shares[0] = serde_json::from_value(share).unwrap();
        let connections = Connections::of(&boss, &[dev]).unwrap();
        let saved = ApprovalMessages::load(&boss).unwrap();
        let listed = saved.listed(&connections, &workiq(Policy::Allowed, 9, 9));
        let web = RepoMessages::new(repo("github.com", "acme/web"));
        assert_eq!(listed[0].settings, web);
        assert!(!ApprovalMessages::path(&boss).exists());
    }

    #[test]
    fn an_invalid_value_changes_nothing_and_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let boss = boss(&dir);
        let connections = on_dev(&boss, &["acme/web"]);
        let web = repo("github.com", "acme/web");
        let refused_for = |field: &str, with: Change, why: &str| {
            let before = std::fs::read_to_string(ApprovalMessages::path(&boss)).ok();
            let history = History::load(&History::path(&boss.dir)).unwrap();
            let error = change(&boss, &connections, &web, with).unwrap_err();
            assert_eq!(Invalid::field_of(&error), Some(field), "{error:#}");
            assert!(error.to_string().contains(why), "{error:#}");
            let after = std::fs::read_to_string(ApprovalMessages::path(&boss)).ok();
            assert_eq!(after, before);
            assert_eq!(History::load(&History::path(&boss.dir)).unwrap(), history);
        };
        let refused = |with: Change, why: &str| refused_for("channel", with, why);
        let to = |channel| Change {
            channel: Some(Some(channel)),
            mention_channel: Some(Some(true)),
            ..Change::default()
        };
        let on = Change {
            on: Some(Some(true)),
            ..Change::default()
        };
        refused(on, "need a Teams channel");
        refused(to(channel("Web", " ")), "its name or its ID");
        refused(to(channel("Web", "Re\nviews")), "isn't a Teams");
        refused(to(channel("", "Reviews")), "its team's name");
        let blank_id = ChannelRef {
            channel_id: Some(" ".into()),
            ..ChannelRef::default()
        };
        refused(to(blank_id), "or its ID");

        change(&boss, &connections, &web, turn_on(" Web ")).unwrap();
        refused(Change::reset(Setting::Channel), "turn them off");
        let saved = ApprovalMessages::load(&boss).unwrap().of(&web);
        assert_eq!(saved.channel(), Some(&channel("Web", "Reviews")));

        // Nor is what is valid beside a wrong reminder or wrong working hours saved.
        let remind = |remind: &str, hours: &str| Change {
            mention_channel: Some(Some(true)),
            remind: Some(Some(remind.into())),
            working_hours: Some(Some(hours.into())),
            ..Change::default()
        };
        let week = "mon-fri 09:00-17:00";
        refused_for("remind", remind("41h", week), "1h to 40h");
        let hours = |hours, why| refused_for("working_hours", remind("8h", hours), why);
        hours("mon-fri 17:00-09:00", "end on the day they begin");
        hours("mon-fri 09:00-17:00 Mars/Base", "no time zone “Mars/Base”");

        // A channel's ID alone is enough.
        let id = ChannelRef {
            channel_id: Some("19:reviews@thread.tacv2".into()),
            ..ChannelRef::default()
        };
        change(&boss, &connections, &web, to(id)).unwrap();
    }

    #[test]
    fn each_value_has_its_origin_and_its_own_reset_and_each_change_is_in_the_history() {
        let dir = tempfile::tempdir().unwrap();
        let boss = boss(&dir);
        let connections = on_dev(&boss, &["corp.ghe.com/Acme/web.app"]);
        let web = repo(GHE, "Acme/web.app");
        let shown = |settings: &RepoMessages| -> Vec<String> {
            let origins = settings.origins().into_iter();
            origins.map(|(_, origin)| origin.shown).collect()
        };
        let unset = [
            "Default: off",
            "Default: none",
            "Default: off",
            "Default: off",
            "Default: off",
            "Default: mon-fri 09:00-17:00",
        ];
        assert_eq!(shown(&RepoMessages::new(web.clone())), unset);

        let mut all = turn_on("Web");
        all.mention_channel = Some(Some(false));
        all.mail = Some(Some(true));
        all.remind = Some(Some("8H".into()));
        all.working_hours = Some(Some("mon-thu 8:00-16:30 europe/berlin".into()));
        let set = change(&boss, &connections, &web, all).unwrap();
        assert_eq!(shown(&set), ["Set for this repository"; 6]);
        assert_eq!(set.remind(), Remind::After(8));
        let hours = set.working_hours().to_string();
        assert_eq!(hours, "mon-thu 08:00-16:30 Europe/Berlin");
        assert_eq!(ApprovalMessages::load(&boss).unwrap().of(&web), set);
        // Set to its default: its own, but not modified.
        assert!(set.origin(Setting::On).modified);
        assert!(!set.origin(Setting::MentionChannel).modified);

        let reset = |setting| change(&boss, &connections, &web, Change::reset(setting)).unwrap();
        let off = reset(Setting::On);
        assert!(!off.on());
        assert_eq!(off.channel(), set.channel());
        assert_eq!(shown(&off)[0], "Default: off");
        assert_eq!(shown(&off)[1..], shown(&set)[1..]);
        reset(Setting::Channel);
        assert!(!reset(Setting::Mail).mail());
        let unreminded = reset(Setting::Remind);
        assert_eq!(unreminded.remind(), Remind::Off);
        assert_eq!(unreminded.working_hours(), set.working_hours());
        reset(Setting::WorkingHours);
        assert_eq!(shown(&reset(Setting::MentionChannel)), unset);
        // Resetting what isn't set changes nothing.
        reset(Setting::On);
        assert_eq!(
            ApprovalMessages::load(&boss).unwrap(),
            ApprovalMessages::default()
        );

        let history = History::load(&History::path(&boss.dir)).unwrap();
        let key = "approval_messages.corp.ghe.com/acme/web.app.on";
        let changes = history.changes(key);
        let values: Vec<_> = changes.iter().map(|c| (&c.before, &c.after)).collect();
        assert_eq!(
            values,
            [(&Value::Null, &json!(true)), (&json!(true), &Value::Null)]
        );
        assert_eq!((&changes[0].by, changes[0].via), (&By::Owner, Via::Cli));
        assert_eq!(history.settings.len(), 6, "{history:?}");
        let hours = history.changes("approval_messages.corp.ghe.com/acme/web.app.working_hours");
        assert_eq!(hours[0].after, json!("mon-thu 08:00-16:30 Europe/Berlin"));
        let label = &history.to_json(&Values::new(), Some(key))["settings"][0]["label"];
        assert_eq!(
            label,
            "Messages to code owners of corp.ghe.com/acme/web.app: on or off"
        );
    }

    /// #4783: mail is off until the owner turns it on, also while the channel is on. Messages
    /// can be on with it and no channel, but not with neither.
    #[test]
    fn mail_is_off_until_it_is_turned_on_and_is_enough_to_have_messages_on() {
        let dir = tempfile::tempdir().unwrap();
        let boss = boss(&dir);
        let connections = on_dev(&boss, &["acme/web"]);
        let web = repo("github.com", "acme/web");
        let set = |with: Change| change(&boss, &connections, &web, with);
        assert!(!set(turn_on("Web")).unwrap().mail());

        let only_mail = Change {
            channel: Some(None),
            mail: Some(Some(true)),
            ..Change::default()
        };
        let mailed = set(only_mail).unwrap();
        assert!(mailed.on() && mailed.mail() && mailed.channel().is_none());
        let saved = ApprovalMessages::load(&boss).unwrap();
        let listed = saved.listed(&connections, &workiq(Policy::Allowed, 9, 9));
        assert!(listed[0].effective.sends, "{listed:?}");

        let refused = set(Change::reset(Setting::Mail)).unwrap_err().to_string();
        assert!(
            refused.contains("need a Teams channel or mail"),
            "{refused}"
        );
        assert_eq!(ApprovalMessages::load(&boss).unwrap(), saved);
    }

    #[test]
    fn the_most_restrictive_of_the_policy_and_the_budgets_wins_and_is_named() {
        let mut settings = RepoMessages::new(repo("github.com", "acme/web"));
        settings.apply(turn_on("Web")).unwrap();
        let place = Place::Connected {
            agents: vec!["dev".into()],
        };
        let of = |workiq: &WorkIq| Effective::of(&settings, &place, workiq);

        // Nothing stops it: the budget with the fewest calls left is the one named.
        let day = of(&workiq(Policy::Allowed, 3, 20));
        assert!(day.sends && day.limits.is_empty());
        assert_eq!(
            day.shown,
            "On, in Web/Reviews: 3 of the 200 Work IQ calls a day are left today"
        );
        let run = of(&workiq(Policy::NotKnown, 100, 20));
        assert!(run.sends);
        assert!(run.shown.contains("20 of the 25"), "{}", run.shown);
        assert!(run.shown.contains("isn't known until"), "{}", run.shown);

        // Either budget used up stops it, whatever the other has left.
        for (day, run, named) in [(0, 20, "--per-day"), (100, 0, "--per-run")] {
            let effective = of(&workiq(Policy::Allowed, day, run));
            assert!(!effective.sends);
            assert!(effective.shown.contains(named), "{}", effective.shown);
        }

        // A budget is back tomorrow, the policy isn't: it is named first.
        let denied = of(&workiq(Policy::Denied, 0, 20));
        assert!(!denied.sends);
        assert_eq!(denied.limits.len(), 2);
        assert!(denied.shown.contains("an admin can change it"));

        let no_account = WorkIq {
            no_account: Some("Work IQ is not signed in".into()),
            ..workiq(Policy::Allowed, 9, 9)
        };
        assert!(!of(&no_account).sends);
    }

    /// A refusal is told in the words the answer gave, such as those of the channel's own
    /// settings, and only for its channel. Where the last message was posted, it isn't said that
    /// the first will tell.
    #[test]
    fn a_channels_last_answer_says_what_is_known_of_the_policy_there() {
        let dir = tempfile::tempdir().unwrap();
        let asked = |id: &str, channel: &str, outcome: Value| {
            let sending = json!({
                "event": "sending", "id": id, "at_ms": 1, "to": "Web/Reviews",
                "channel_id": channel, "pulls": [],
                "repo": { "host": "github.com", "slug": "acme/web" },
            });
            let ended = json!({ "event": "ended", "id": id, "outcome": outcome });
            format!("{sending}\n{ended}\n")
        };
        let sent = || json!({ "result": "sent", "link": null });
        let refused = json!({ "result": "refused", "why": "no", "who": "you", "fix": "ask" });
        let unclear = json!({ "result": "may_have_been_sent", "why": null });
        let log = [
            asked("1", "19:posted", sent()),
            asked("2", "19:posted", unclear),
            asked("3", "19:refused", sent()),
            asked("4", "19:refused", refused),
        ];
        std::fs::write(dir.path().join(outbox::FILE), log.concat()).unwrap();
        let refusal = json!({
            "upn": "ada@contoso.example", "tenant_id": "t", "channel_id": "19:moderated",
            "why": "Only moderators may post here.", "fix": "ask a team owner",
        });
        let workiq = WorkIq {
            refused: vec![serde_json::from_value(refusal).unwrap()],
            posted: outbox::posted_in(dir.path()),
            ..workiq(Policy::NotKnown, 9, 9)
        };
        let place = Place::Connected { agents: Vec::new() };
        let shown = |id: &str| {
            let mut settings = RepoMessages::new(repo("github.com", "acme/web"));
            let to = ChannelRef {
                channel_id: Some(id.into()),
                ..channel("Web", "Reviews")
            };
            let change = Change {
                channel: Some(Some(to)),
                ..turn_on("Web")
            };
            settings.apply(change).unwrap();
            Effective::of(&settings, &place, &workiq).shown
        };
        let moderated = shown("19:moderated");
        assert!(
            moderated.contains("Only moderators may post here. To change that: ask a team owner."),
            "{moderated}"
        );
        assert!(!moderated.contains("tenant"), "{moderated}");
        for (id, known) in [
            ("19:posted", true),
            ("19:refused", false),
            ("19:new", false),
        ] {
            let shown = shown(id);
            assert_eq!(!shown.contains("isn't known until"), known, "{id}: {shown}");
        }
    }

    #[test]
    fn the_budgets_are_the_profiles_and_count_the_calls_it_made() {
        let dir = tempfile::tempdir().unwrap();
        let mut boss = boss(&dir);
        boss.config.workiq_budget = Some(crate::profile::WorkIqBudget {
            calls_per_day: Some(2),
            calls_per_run: Some(1),
        });
        let context =
            crate::workiq::audit::CallContext::local(crate::workiq::audit::Purpose::Notice {
                run: Some("r1".into()),
                step: None,
            });
        let audit = Audit::for_profile(&boss);
        drop(audit.begin(&context, "create_entity", &json!({})).unwrap());
        let left = |run| -> Vec<u32> {
            let workiq = WorkIq::of(&boss, run);
            assert!(workiq.no_account.is_some());
            workiq.budgets.iter().map(|budget| budget.left).collect()
        };
        assert_eq!(left(Some("r1")), [1, 0]);
        assert_eq!(left(Some("r2")), [1, 1]);
        // What is sent outside a run, as the settings list it, no run's budget limits.
        assert_eq!(left(None), [1]);
    }

    #[test]
    fn a_change_keeps_what_a_newer_release_saved() {
        let dir = tempfile::tempdir().unwrap();
        let boss = boss(&dir);
        let web = repo("github.com", "acme/web");
        let saved = json!({
            "repos": [{ "host": "github.com", "slug": "acme/web", "digest": ["weekly"] }],
            "working_hours": "9-17",
        });
        let path = ApprovalMessages::path(&boss);
        std::fs::write(&path, saved.to_string()).unwrap();
        let connections = on_dev(&boss, &["acme/web"]);
        change(&boss, &connections, &web, turn_on("Web")).unwrap();
        let off = change(&boss, &connections, &web, Change::reset(Setting::On)).unwrap();
        assert!(!off.on());
        change(&boss, &connections, &web, Change::reset(Setting::Channel)).unwrap();
        let after: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(after, saved);
    }
}
