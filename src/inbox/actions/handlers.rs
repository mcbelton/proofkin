//! The Inbox's handlers (#2188): `inbox/handlers.json` in the owner's profile, owner-only.
//! Each handles one kind of request, as triage names it (see [`crate::inbox::triage`]), and
//! keeps:
//!
//! - its kind, which names it: a built-in handler's (see [`super::builtin`]), or one of the
//!   owner's with a one-line description of what it covers, which triage reads (see
//!   [`Handler::about`]);
//! - the owner's instructions, and the skills and read-only MCP tools its model decides with,
//!   picked and checked as a stand-in topic's are (see [`crate::standin::check_mcp`]);
//! - the actions it may take (see [`ActionKind`]), each with a policy (see [`Policy`]) for the
//!   repositories the owner names and one for the rest. Approving a pull request asks by
//!   default, and acts on its own only in the repositories the owner opts in, while automatic
//!   approvals aren't forbidden (#1209);
//! - whether `auto` acts only while the owner is away, or always (see [`AutoWhen`]);
//! - whether it practices, every change it proposes drafted for the owner to grade whatever
//!   its policy, or is live, each change going by its policy (see [`Mode`]);
//! - where it takes requests: in Teams 1:1 chats, group chats or channels, mail, GitHub or
//!   Azure DevOps, or everywhere the Inbox reads (see [`Where`]);
//! - whether it follows the item its request named until it is done, and for how long (see
//!   [`Follow`]);
//! - its daily budget of model calls, Work IQ calls and its follows' looks (see [`Budget`]);
//! - for a built-in handler's kind, the settings of its built-in's own, such as the largest
//!   pull request #2189's reviews take (see [`Handler::settings`]).
//!
//! The owner adds, changes and removes handlers (see [`add`], [`set`] and [`remove`]); a removed
//! handler can be brought back for [`UNDO_MS`] (see [`restore`]), after which it is gone. Each
//! change is checked against the profile first, changes nothing when it fails, and says which
//! field is wrong. One that turns on approving on its own in a repository comes back with a
//! notice for the web UI and the CLI to show: an approval is in the owner's name, and their
//! organization may require a human reviewer (see [`Handler::auto_approve_notice`]). The
//! engine (see [`super::engine`]) runs the handlers that are on, and each proposal goes by its
//! policy, the approvals rule and the away rule (see [`super::policies`]); a handler with a
//! follow follows what its requests name (see [`super::follows`]).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::builtin::{self, BuiltIn};
use super::rule_of_two::RuleOfTwo;
use crate::inbox::{Item, Source, repos};
use crate::mcp::McpServer;
use crate::profile::Profile;
use crate::repo_account::RepoAccounts;
use crate::settings_history::{self, History, NotRestorable, Origin, Values};
use crate::shares::ShareStore;

/// The handlers' file in the Inbox's folder.
pub const FILE: &str = "handlers.json";
/// The longest description of a kind, in characters: one line, as a repository's.
pub const MAX_ABOUT_CHARS: usize = repos::MAX_DESCRIPTION_CHARS;
/// The longest instructions, in characters.
pub const MAX_INSTRUCTIONS_CHARS: usize = 4000;
/// The longest custom completion condition of a follow, in characters.
pub const MAX_UNTIL_CHARS: usize = 300;
/// The least time between a follow's looks, in minutes.
pub const MIN_EVERY_MINS: u32 = 5;
/// The most time between a follow's looks, in minutes: a day.
pub const MAX_EVERY_MINS: u32 = 24 * 60;
/// The longest a follow lasts, in hours: 14 days.
pub const MAX_FOR_HOURS: u32 = 14 * 24;
/// The most runs a follow makes.
pub const MAX_FOLLOW_RUNS: u32 = 100;
/// The most model calls a handler may make a day.
pub const MAX_MODEL_CALLS_PER_DAY: u32 = 1000;
/// The most looks a handler's follows may make a day.
pub const MAX_LOOKS_PER_DAY: u32 = 5000;
/// The most Work IQ calls a handler may make a day: the stand-in's whole daily budget, by
/// default, which it shares (see [`crate::workiq::audit::DEFAULT_STANDIN_CALLS_PER_DAY`]).
pub const MAX_WORKIQ_CALLS_PER_DAY: u32 = crate::workiq::audit::DEFAULT_STANDIN_CALLS_PER_DAY;
/// The names no kind may have: the Inbox counts the grades of triages that named no kind by
/// their verdict, under these names (see [`crate::inbox::triage::tallies`]).
pub const RESERVED_KINDS: [&str; 3] = ["act", "fyi", "none"];
/// What the owner is told when a handler starts approving pull requests on its own (see
/// [`Handler::auto_approve_notice`]), for the web UI and the CLI to show.
pub const HUMAN_REVIEWER: &str = "Your organization may require a human reviewer, and an \
                                  automatic approval isn't one: check its rules before you rely \
                                  on it.";

/// A field of a handler that is wrong, and why.
pub type Refused = (&'static str, anyhow::Error);

/// An error about one field of a handler, such as one of a built-in's own settings
/// (`settings.max_lines`), for checks that answer an [`anyhow::Error`]: it reads as the error
/// it wraps, and [`Handler::check_fields`] refuses under its field.
#[derive(Debug)]
pub struct FieldError {
    /// The field, as the API names it.
    pub field: &'static str,
    error: anyhow::Error,
}

impl FieldError {
    /// `error`, about the field `field`.
    pub fn wrap(field: &'static str, error: anyhow::Error) -> anyhow::Error {
        anyhow::Error::new(Self { field, error })
    }

    /// The field `error` is about, if it says.
    pub fn field_of(error: &anyhow::Error) -> Option<&'static str> {
        error.downcast_ref::<Self>().map(|e| e.field)
    }
}

impl std::fmt::Display for FieldError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.error)
    }
}

impl std::error::Error for FieldError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.error.source()
    }
}

/// An action a handler may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ActionKind {
    /// Reply in the Teams thread a request was asked in.
    Reply,
    /// Reply to the mail a request was asked in.
    ReplyMail,
    /// Comment on a work item, or a GitHub issue.
    Comment,
    /// Comment on or review a pull request, in its threads.
    Review,
    /// Approve a pull request, in the owner's name.
    Approve,
    /// Draft a plan and start it on the owner's peers.
    Plan,
    /// File a work item, or a GitHub issue.
    File,
}

impl ActionKind {
    /// Every action, in the order the Inbox lists them.
    pub const ALL: [Self; 7] = [
        Self::Reply,
        Self::ReplyMail,
        Self::Comment,
        Self::Review,
        Self::Approve,
        Self::Plan,
        Self::File,
    ];

    /// Its name, as `handlers.json`, the API and the model name it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Reply => "reply",
            Self::ReplyMail => "reply-mail",
            Self::Comment => "comment",
            Self::Review => "review",
            Self::Approve => "approve",
            Self::Plan => "plan",
            Self::File => "file",
        }
    }

    /// What it does, in a line.
    pub fn about(self) -> &'static str {
        match self {
            Self::Reply => "reply in the Teams thread it was asked in",
            Self::ReplyMail => "reply to the mail it was asked in",
            Self::Comment => "comment on a work item or an issue",
            Self::Review => "comment on or review a pull request, in its threads",
            Self::Approve => "approve a pull request, in your name",
            Self::Plan => "draft a plan and start it on your peers",
            Self::File => "file a work item or an issue",
        }
    }

    /// The action named `name`, in any case.
    pub fn named(name: &str) -> Option<Self> {
        let name = name.trim();
        Self::ALL
            .into_iter()
            .find(|action| action.name().eq_ignore_ascii_case(name))
    }

    /// Its policy when the owner gives it none: approving asks, and the others practice.
    pub fn default_policy(self) -> Policy {
        match self {
            Self::Approve => Policy::Ask,
            _ => Policy::Practice,
        }
    }

    /// The most characters the text of a change it drafts keeps: a plan's
    /// ([`super::runs::MAX_PLAN_CHARS`]), or what it posts ([`super::runs::MAX_TEXT_CHARS`]).
    pub fn max_text_chars(self) -> usize {
        match self {
            Self::Plan => super::runs::MAX_PLAN_CHARS,
            _ => super::runs::MAX_TEXT_CHARS,
        }
    }

    /// Whether the text of a change it drafts is posted as Markdown, on GitHub or Azure Repos
    /// (or Azure Boards), and so goes through the outbound filter (#2711, see
    /// [`crate::outbound`]): commenting, reviewing, approving and filing.
    pub fn posts_markdown(self) -> bool {
        matches!(
            self,
            Self::Comment | Self::Review | Self::Approve | Self::File
        )
    }
}

impl std::fmt::Display for ActionKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// What a handler does with an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Policy {
    /// It doesn't take it.
    Off,
    /// It drafts what it would do, for the owner to grade, as the stand-in's places practice
    /// (#1845).
    Practice,
    /// It waits as a sign-off on the exact change, as Chat's actions do (#1745, #1746).
    Ask,
    /// It acts within the handler's limits: while the owner is away, unless the handler acts
    /// always (see [`AutoWhen`]).
    Auto,
}

impl Policy {
    /// Every policy, from the least it does to the most.
    pub const ALL: [Self; 4] = [Self::Off, Self::Practice, Self::Ask, Self::Auto];

    /// Its name, as `handlers.json` and the API name it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Practice => "practice",
            Self::Ask => "ask",
            Self::Auto => "auto",
        }
    }
}

/// An action's policies: one for the repositories the owner names, each by its name
/// (`host/slug`), and one for the rest, and for a request about no repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionPolicy {
    /// The policy where no repository's own applies.
    pub policy: Policy,
    /// Each named repository's own policy.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub repos: BTreeMap<String, Policy>,
}

impl ActionPolicy {
    /// `policy` everywhere.
    pub fn of(policy: Policy) -> Self {
        Self {
            policy,
            repos: BTreeMap::new(),
        }
    }

    /// The policy in `repo` (`host/slug`, in any case): its own, or else the one for the rest.
    pub fn in_repo(&self, repo: Option<&str>) -> Policy {
        repo.and_then(|repo| {
            self.repos
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(repo))
                .map(|(_, policy)| *policy)
        })
        .unwrap_or(self.policy)
    }

    /// The policies in words: "practice (github.com/contoso-labs/widgets: ask)".
    pub fn describe(&self) -> String {
        if self.repos.is_empty() {
            return self.policy.name().to_owned();
        }
        let repos: Vec<String> = self
            .repos
            .iter()
            .map(|(repo, policy)| format!("{repo}: {}", policy.name()))
            .collect();
        format!("{} ({})", self.policy.name(), repos.join(", "))
    }
}

/// When a handler's `auto` acts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AutoWhen {
    /// Only while the owner is away (their Outlook automatic replies are on, as the stand-in
    /// reads them); when they are back, actions already running go on and new ones ask.
    #[default]
    Away,
    /// Always.
    Always,
}

impl AutoWhen {
    /// In words.
    pub fn describe(self) -> &'static str {
        match self {
            Self::Away => "only while you are away",
            Self::Always => "always",
        }
    }
}

/// Whether a handler practices or is live, as a stand-in's place does (#1845).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Every change it proposes is drafted for the owner to grade, whatever its policy:
    /// nothing is posted, approved, filed or started (see [`Handler::policy`]).
    Practice,
    /// Each change goes by its policy. A handler kept before modes came is live.
    #[default]
    Live,
}

impl Mode {
    /// Its name, as `handlers.json` and the API name it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Practice => "practice",
            Self::Live => "live",
        }
    }

    /// In words.
    pub fn describe(self) -> &'static str {
        match self {
            Self::Practice => {
                "practice: it drafts every change for you to grade, whatever its policy"
            }
            Self::Live => "live: each change goes by its policy",
        }
    }

    fn is_live(&self) -> bool {
        *self == Self::Live
    }
}

/// Where a request was asked, as a handler takes requests by it (see [`Handler::places`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Where {
    /// The owner's 1:1 chats in Teams.
    OneOnOne,
    /// Group and meeting chats in Teams.
    GroupChats,
    /// Teams channels.
    Channels,
    /// The owner's mail.
    Mail,
    /// GitHub's notifications.
    Github,
    /// Azure DevOps': its Azure Boards work items and Azure Repos pull requests.
    AzureDevops,
}

impl Where {
    /// Every place, in the order the Inbox lists them.
    pub const ALL: [Self; 6] = [
        Self::OneOnOne,
        Self::GroupChats,
        Self::Channels,
        Self::Mail,
        Self::Github,
        Self::AzureDevops,
    ];

    /// Its name, as `handlers.json`, the API and the CLI name it.
    pub fn name(self) -> &'static str {
        match self {
            Self::OneOnOne => "one-on-one",
            Self::GroupChats => "group-chats",
            Self::Channels => "channels",
            Self::Mail => "mail",
            Self::Github => "github",
            Self::AzureDevops => "azure-devops",
        }
    }

    /// In words.
    pub fn describe(self) -> &'static str {
        match self {
            Self::OneOnOne => "your 1:1 chats in Teams",
            Self::GroupChats => "group and meeting chats in Teams",
            Self::Channels => "Teams channels",
            Self::Mail => "your mail",
            Self::Github => "GitHub's notifications",
            Self::AzureDevops => "Azure DevOps' work items and pull requests",
        }
    }

    /// The place called `name`, in any case.
    pub fn named(name: &str) -> Option<Self> {
        let name = name.trim();
        Self::ALL
            .into_iter()
            .find(|place| place.name().eq_ignore_ascii_case(name))
    }

    /// Where `item` was asked: in Teams, by its chat's or channel's ID, a channel's ending with
    /// `@thread.tacv2` (or `@thread.skype`, in older teams) and a 1:1 chat's with
    /// `@unq.gbl.spaces`; else by its source.
    pub fn of(item: &Item) -> Self {
        match item.source {
            Source::Teams => {
                let place = item.place.trim().to_ascii_lowercase();
                if place.ends_with("@thread.tacv2") || place.ends_with("@thread.skype") {
                    Self::Channels
                } else if place.ends_with("@unq.gbl.spaces") {
                    Self::OneOnOne
                } else {
                    Self::GroupChats
                }
            }
            Source::Mail => Self::Mail,
            Source::Github => Self::Github,
            Source::AzureBoards => Self::AzureDevops,
        }
    }
}

impl std::fmt::Display for Where {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// When a follow is done.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Until {
    /// The pull request the request named is approved.
    PullRequestApproved,
    /// It is merged.
    PullRequestMerged,
    /// It is closed, merged or not.
    PullRequestClosed,
    /// The work item the request named is resolved.
    WorkItemResolved,
    /// The mail the request was asked in is answered.
    MailAnswered,
    /// A condition of the owner's, in a line, which the model checks, with evidence.
    Custom(String),
}

impl Until {
    /// In words.
    pub fn describe(&self) -> String {
        match self {
            Self::PullRequestApproved => "its pull request is approved".to_owned(),
            Self::PullRequestMerged => "its pull request is merged".to_owned(),
            Self::PullRequestClosed => "its pull request is closed".to_owned(),
            Self::WorkItemResolved => "its work item is resolved".to_owned(),
            Self::MailAnswered => "its mail is answered".to_owned(),
            Self::Custom(condition) => format!("{condition:?}, as the model checks it"),
        }
    }
}

/// A handler's follow: it follows the item its request named (a pull request, a work item, a
/// mail thread, a Teams thread) until the action it needs is done, within a time bound (see
/// [`super::follows`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Follow {
    /// When it is done.
    pub until: Until,
    /// How often it looks, in minutes: at least [`MIN_EVERY_MINS`].
    pub every_mins: u32,
    /// How long it follows at most, in hours: at most [`MAX_FOR_HOURS`].
    pub for_hours: u32,
    /// The most runs it makes.
    pub max_runs: u32,
}

impl Follow {
    /// A follow until `until`, looking every 15 minutes, for 3 days at most, running 10 times
    /// at most.
    pub fn new(until: Until) -> Self {
        Self {
            until,
            every_mins: 15,
            for_hours: 72,
            max_runs: 10,
        }
    }

    /// Fails, naming the field that is wrong (`follow.until`, `follow.every_mins`,
    /// `follow.for_hours` or `follow.max_runs`) and why, unless the follow is within its
    /// bounds.
    fn check(&self) -> std::result::Result<(), Refused> {
        if let Until::Custom(condition) = &self.until {
            if condition.trim().is_empty() {
                return Err((
                    "follow.until",
                    anyhow!("say when the follow is done, in a line"),
                ));
            }
            one_line(condition, MAX_UNTIL_CHARS, "a follow's own condition")
                .map_err(|e| ("follow.until", e))?;
        }
        if !(MIN_EVERY_MINS..=MAX_EVERY_MINS).contains(&self.every_mins) {
            return Err((
                "follow.every_mins",
                anyhow!(
                    "a follow looks every {MIN_EVERY_MINS} to {MAX_EVERY_MINS} minutes, not {}",
                    self.every_mins
                ),
            ));
        }
        if !(1..=MAX_FOR_HOURS).contains(&self.for_hours) {
            return Err((
                "follow.for_hours",
                anyhow!(
                    "a follow lasts 1 hour to {} days, not {} hours",
                    MAX_FOR_HOURS / 24,
                    self.for_hours
                ),
            ));
        }
        if !(1..=MAX_FOLLOW_RUNS).contains(&self.max_runs) {
            return Err((
                "follow.max_runs",
                anyhow!(
                    "a follow runs 1 to {MAX_FOLLOW_RUNS} times, not {}",
                    self.max_runs
                ),
            ));
        }
        Ok(())
    }

    /// In words.
    pub fn describe(&self) -> String {
        format!(
            "until {}, looking every {} minutes, for {} hours and {} runs at most",
            self.until.describe(),
            self.every_mins,
            self.for_hours,
            self.max_runs
        )
    }
}

/// A handler's daily budget, apart from the live stand-in's: its model calls, its Work IQ
/// calls, which are on the stand-in's daily Work IQ budget, half of which stays the live
/// stand-in's (see [`crate::inbox::sources::Meter`]), and its follows' looks, on any host (see
/// [`super::follows`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Budget {
    pub model_calls_per_day: u32,
    pub workiq_calls_per_day: u32,
    #[serde(default = "default_looks")]
    pub looks_per_day: u32,
}

/// The looks a handler's follows make a day when the owner gives no number: 300.
fn default_looks() -> u32 {
    300
}

impl Default for Budget {
    /// 50 model calls, 50 Work IQ calls and 300 looks a day.
    fn default() -> Self {
        Self {
            model_calls_per_day: 50,
            workiq_calls_per_day: 50,
            looks_per_day: default_looks(),
        }
    }
}

impl Budget {
    /// Fails, naming the number that is wrong (`budget.model_calls_per_day`,
    /// `budget.workiq_calls_per_day` or `budget.looks_per_day`) and why, unless each is within
    /// its bounds.
    fn check(&self) -> std::result::Result<(), Refused> {
        if !(1..=MAX_MODEL_CALLS_PER_DAY).contains(&self.model_calls_per_day) {
            return Err((
                "budget.model_calls_per_day",
                anyhow!(
                    "a handler makes 1 to {MAX_MODEL_CALLS_PER_DAY} model calls a day, not {}",
                    self.model_calls_per_day
                ),
            ));
        }
        if self.workiq_calls_per_day > MAX_WORKIQ_CALLS_PER_DAY {
            return Err((
                "budget.workiq_calls_per_day",
                anyhow!(
                    "a handler makes at most {MAX_WORKIQ_CALLS_PER_DAY} Work IQ calls a day, not {}",
                    self.workiq_calls_per_day
                ),
            ));
        }
        if !(1..=MAX_LOOKS_PER_DAY).contains(&self.looks_per_day) {
            return Err((
                "budget.looks_per_day",
                anyhow!(
                    "a handler's follows make 1 to {MAX_LOOKS_PER_DAY} looks a day, not {}",
                    self.looks_per_day
                ),
            ));
        }
        Ok(())
    }
}

fn yes() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

/// A handler the owner configured: what it handles, how its model decides, and what it may do
/// (see the module's documentation).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handler {
    /// The kind of request it handles, as triage names it, which names the handler.
    pub kind: String,
    /// What its kind covers, in one line, for triage. A built-in handler's kind has its
    /// built-in's when this is empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub about: String,
    /// The built-in handler it is (see [`super::builtin`]), if it is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builtin: Option<String>,
    /// Whether it runs.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub on: bool,
    /// Whether it practices, drafting every change for the owner to grade, or is live.
    #[serde(default, skip_serializing_if = "Mode::is_live")]
    pub mode: Mode,
    /// Where it takes requests (see [`Where`]): those asked elsewhere are left out before
    /// anything is read of them (see [`super::rules`]). None: everywhere the Inbox reads.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub places: Vec<Where>,
    /// The owner's instructions to its model.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub instructions: String,
    /// The skills its model uses.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
    /// The MCP tools its model may use: servers the profile configured, each with the tools
    /// named one by one, as a stand-in topic's.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mcp: BTreeMap<String, Vec<String>>,
    /// The actions it may take, each with its policies; one it doesn't have is off.
    #[serde(default)]
    pub actions: BTreeMap<ActionKind, ActionPolicy>,
    /// When `auto` acts.
    #[serde(default)]
    pub auto: AutoWhen,
    /// Its follow, if it follows what its requests name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow: Option<Follow>,
    #[serde(default)]
    pub budget: Budget,
    /// Its built-in's own settings, as the owner set them (see [`BuiltIn::settings`]), such as
    /// the largest pull request #2189's reviews take (see [`super::pr_review::Settings`]):
    /// those left out are at its defaults. A handler of the owner's own kind has none.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub settings: Map<String, Value>,
    /// Fields this version doesn't know, kept as they are.
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

impl Handler {
    /// A handler, on, of the kind `kind`, which covers `about`, with nothing else set: live,
    /// taking requests everywhere, with no instructions, skills, tools or actions, `auto` only
    /// while the owner is away, no follow, the default budget and no settings of a built-in's.
    pub fn new(kind: &str, about: &str) -> Self {
        Self {
            kind: kind.trim().to_owned(),
            about: about.trim().to_owned(),
            builtin: None,
            on: true,
            mode: Mode::Live,
            places: Vec::new(),
            instructions: String::new(),
            skills: Vec::new(),
            mcp: BTreeMap::new(),
            actions: BTreeMap::new(),
            auto: AutoWhen::Away,
            follow: None,
            budget: Budget::default(),
            settings: Map::new(),
            other: Map::new(),
        }
    }

    /// The handler made from the built-in `builtin`: its kind, its actions with their
    /// policies, the mode it starts in, its follow, if it has one, and nothing else, its own
    /// settings at their defaults, until the owner changes them.
    pub fn of_builtin(builtin: &dyn BuiltIn) -> Self {
        Self {
            builtin: Some(builtin.name().to_owned()),
            actions: builtin.actions(),
            mode: builtin.mode(),
            follow: builtin.follow(),
            ..Self::new(builtin.kind(), "")
        }
    }

    /// Whether it handles requests of the kind `kind`, in any case.
    pub fn handles(&self, kind: &str) -> bool {
        self.kind.eq_ignore_ascii_case(kind.trim())
    }

    /// The policy of `action` in `repo` (`host/slug`), or where a request names none: off for
    /// an action it doesn't have; in practice, `practice` for one that isn't off.
    pub fn policy(&self, action: ActionKind, repo: Option<&str>) -> Policy {
        let policy = self
            .actions
            .get(&action)
            .map_or(Policy::Off, |policy| policy.in_repo(repo));
        match (self.mode, policy) {
            (Mode::Practice, Policy::Ask | Policy::Auto) => Policy::Practice,
            _ => policy,
        }
    }

    /// Whether it takes requests asked where `item` was (see [`Handler::places`]).
    pub fn takes(&self, item: &Item) -> bool {
        self.places.is_empty() || self.places.contains(&Where::of(item))
    }

    /// Where it takes requests, in words: "everywhere the Inbox reads", or "your 1:1 chats in
    /// Teams and your mail".
    pub fn describe_places(&self) -> String {
        let places: Vec<&str> = self.places.iter().map(|place| place.describe()).collect();
        match places.as_slice() {
            [] => "everywhere the Inbox reads".to_owned(),
            [one] => (*one).to_owned(),
            [first @ .., last] => format!("{} and {last}", first.join(", ")),
        }
    }

    /// The built-in it is, among `builtins`.
    pub fn builtin_in<'a>(&self, builtins: &'a [Arc<dyn BuiltIn>]) -> Option<&'a dyn BuiltIn> {
        let name = self.builtin.as_deref()?;
        builtin::named(builtins, name)
    }

    /// The policy `action` has for the repositories without their own when the owner gives it
    /// none: its built-in's, among `builtins`, for a built-in handler that takes it, else the
    /// action's own (see [`ActionKind::default_policy`]).
    pub fn default_policy(&self, action: ActionKind, builtins: &[Arc<dyn BuiltIn>]) -> Policy {
        self.builtin_in(builtins)
            .and_then(|builtin| builtin.actions().get(&action).map(|policy| policy.policy))
            .unwrap_or_else(|| action.default_policy())
    }

    /// Where each policy of the actions it takes comes from (#2622, see
    /// [`crate::overrides::Origin`]), in the order the Inbox lists actions: each `{action,
    /// policy, repos}`, `policy` the origin of its policy for the repositories without their
    /// own, against its default (see [`Self::default_policy`]), and `repos` each repository's
    /// own, `{repo, origin}`, set for that repository over that policy.
    pub fn policy_origins(&self, builtins: &[Arc<dyn BuiltIn>]) -> Value {
        use crate::overrides::{Level, Origin, Parent};
        ActionKind::ALL
            .iter()
            .filter_map(|action| self.actions.get(action).map(|policy| (action, policy)))
            .map(|(action, policy)| {
                let default = self.default_policy(*action, builtins);
                let repos: Vec<Value> = policy
                    .repos
                    .iter()
                    .map(|(repo, own)| {
                        let origin = Origin::of(
                            own.name(),
                            policy.policy.name(),
                            Some(Level::Repository),
                            Parent::Setting(OTHER_REPOSITORIES.to_owned()),
                        );
                        json!({ "repo": repo, "origin": origin })
                    })
                    .collect();
                json!({
                    "action": action.name(),
                    "policy": Origin::against_default(
                        policy.policy.name(),
                        default.name(),
                        Level::Handler,
                    ),
                    "repos": repos,
                })
            })
            .collect()
    }

    /// What its kind covers, for triage: its own description, or else its built-in's.
    pub fn about_for_triage(&self, builtins: &[Arc<dyn BuiltIn>]) -> String {
        if !self.about.is_empty() {
            return self.about.clone();
        }
        self.builtin_in(builtins)
            .map(|builtin| builtin.about().to_owned())
            .unwrap_or_default()
    }

    /// The MCP servers its model gets, as `shares` configure them (see
    /// [`crate::standin::mcp_servers_of`]).
    pub fn mcp_servers(&self, shares: &ShareStore) -> BTreeMap<String, McpServer> {
        crate::standin::mcp_servers_of(&self.mcp, shares)
    }

    /// The handler with its names trimmed, and the repositories of its policies named as
    /// `accounts` connected them (`host/slug`): refused when one isn't connected.
    fn tidied(mut self, accounts: &RepoAccounts) -> Result<Self, Refused> {
        self.kind = self.kind.trim().to_owned();
        self.about = self.about.trim().to_owned();
        self.instructions = self.instructions.trim().to_owned();
        self.builtin = self.builtin.map(|name| name.trim().to_owned());
        let mut skills: Vec<String> = Vec::new();
        for skill in self.skills.iter().map(|skill| skill.trim()) {
            if !skill.is_empty() && !skills.iter().any(|known| known == skill) {
                skills.push(skill.to_owned());
            }
        }
        self.skills = skills;
        self.mcp = crate::standin::trimmed_mcp(self.mcp);
        let mut places = std::mem::take(&mut self.places);
        places.sort();
        places.dedup();
        // Every place is everywhere the Inbox reads, the places it reads later too.
        if places.len() < Where::ALL.len() {
            self.places = places;
        }
        for policy in self.actions.values_mut() {
            let mut named = BTreeMap::new();
            for (repo, set) in std::mem::take(&mut policy.repos) {
                let repo = repos::named(accounts, &repo).map_err(|e| {
                    let e = e.context("an action's policy names a repository");
                    ("actions", e)
                })?;
                named.insert(repo.to_string(), set);
            }
            policy.repos = named;
        }
        Ok(self)
    }

    /// Fails, saying which field is wrong (`kind`, `about`, `builtin`, `instructions`,
    /// `skills`, `mcp`, `actions`, `follow.*`, `budget.*` or `settings`, each of a follow's and
    /// a budget's numbers by its own name, and a built-in's own setting too when it says which,
    /// such as `settings.max_lines`) and why, unless the handler
    /// can work with `profile` and the built-in handlers `builtins`: its kind is a name a
    /// profile could have, not one triage keeps for itself (see [`RESERVED_KINDS`]); a custom
    /// kind says what it covers in a line, and a built-in handler's kind is its built-in's; its
    /// instructions are at most [`MAX_INSTRUCTIONS_CHARS`] characters; its skills exist; its MCP
    /// tools are checked as a stand-in topic's are; it takes at least one action; approving
    /// automatically is set only for repositories the owner names (see
    /// [`Handler::check_auto_approvals`] for when they may); its follow and budget are within
    /// their bounds, its follow one its built-in can follow (see [`BuiltIn::check_follow`]);
    /// and its settings are its built-in's (see [`BuiltIn::settings`]), none for a kind of the
    /// owner's own.
    pub fn check_fields(
        &self,
        profile: &Profile,
        builtins: &[Arc<dyn BuiltIn>],
    ) -> std::result::Result<(), Refused> {
        self.check_kind().map_err(|e| ("kind", e))?;
        self.check_builtin(builtins).map_err(|e| ("builtin", e))?;
        self.check_about(builtins).map_err(|e| ("about", e))?;
        self.check_instructions().map_err(|e| ("instructions", e))?;
        let skills = profile.skills();
        for skill in &self.skills {
            skills.text(skill).map_err(|e| ("skills", e))?;
        }
        crate::standin::check_mcp(profile, &self.mcp, "handler").map_err(|e| ("mcp", e))?;
        self.check_actions().map_err(|e| ("actions", e))?;
        if let Some(builtin) = self.builtin_in(builtins)
            && let Some(allowed) = builtin.allowed_actions()
        {
            super::limits::check_actions(builtin.name(), allowed, self.actions.keys())
                .map_err(|why| ("actions", anyhow!(why)))?;
        }
        if let Some(follow) = &self.follow {
            follow.check()?;
            if let Some(builtin) = self.builtin_in(builtins) {
                builtin
                    .check_follow(follow)
                    .map_err(|e| ("follow.until", e))?;
            }
        }
        self.budget.check()?;
        self.check_settings(builtins)
            .map_err(|e| (FieldError::field_of(&e).unwrap_or("settings"), e))
    }

    /// Fails unless its settings are its built-in's, and valid: a kind of the owner's own has
    /// none.
    fn check_settings(&self, builtins: &[Arc<dyn BuiltIn>]) -> Result<()> {
        match self.builtin_in(builtins) {
            Some(builtin) => builtin.settings(&self.settings).map(drop),
            None => {
                ensure!(
                    self.settings.is_empty(),
                    "only a built-in handler has settings of its own"
                );
                Ok(())
            }
        }
    }

    /// Fails while automatic approvals are forbidden for `profile` (#1209) when the handler
    /// approves automatically in a repository it didn't as it was `before`: one that already
    /// did can still change its other settings.
    pub fn check_auto_approvals(&self, profile: &Profile, before: Option<&Handler>) -> Result<()> {
        if !self.auto_approving_since(before).is_empty()
            && let Some(by) = profile.auto_approvals().forbidden_by
        {
            bail!("automatic approvals are forbidden by {by}: approving asks or is off");
        }
        Ok(())
    }

    /// The repositories it approves pull requests in on its own, as it names them: those the
    /// owner opted in.
    pub fn auto_approving(&self) -> Vec<&str> {
        let Some(approve) = self.actions.get(&ActionKind::Approve) else {
            return Vec::new();
        };
        let auto = approve.repos.iter().filter(|(_, p)| **p == Policy::Auto);
        auto.map(|(repo, _)| repo.as_str()).collect()
    }

    /// The repositories it approves pull requests in on its own that it didn't as it was
    /// `before`.
    fn auto_approving_since(&self, before: Option<&Handler>) -> Vec<&str> {
        let had = before.map(Handler::auto_approving).unwrap_or_default();
        let added = self.auto_approving().into_iter();
        added
            .filter(|repo| !had.iter().any(|known| known.eq_ignore_ascii_case(repo)))
            .collect()
    }

    /// The repositories it approves pull requests in on its own now: those the owner opted in,
    /// once it is live.
    fn approving_alone(&self) -> Vec<&str> {
        match self.mode {
            Mode::Live => self.auto_approving(),
            Mode::Practice => Vec::new(),
        }
    }

    /// What the owner is told when the handler, as it was `before`, starts approving pull
    /// requests on its own in a repository, opted in while it is live or taken live with it
    /// opted in (see [`HUMAN_REVIEWER`]): None when it doesn't.
    pub fn auto_approve_notice(&self, before: Option<&Handler>) -> Option<String> {
        let had = before.map(Handler::approving_alone).unwrap_or_default();
        let added: Vec<&str> = self
            .approving_alone()
            .into_iter()
            .filter(|repo| !had.iter().any(|known| known.eq_ignore_ascii_case(repo)))
            .collect();
        if added.is_empty() {
            return None;
        }
        Some(format!(
            "The handler {} now approves pull requests on its own, in your name, in {} ({}). \
             {HUMAN_REVIEWER}",
            self.kind,
            added.join(", "),
            self.auto.describe()
        ))
    }

    fn check_kind(&self) -> Result<()> {
        let kind = &self.kind;
        ensure!(
            crate::profile::name_ok(kind),
            "a kind is letters, digits, '-', '_' and '.', at most 64 characters and not starting \
             with '.', not {kind:?}"
        );
        ensure!(
            !RESERVED_KINDS
                .iter()
                .any(|reserved| kind.eq_ignore_ascii_case(reserved)),
            "a kind can't be called '{kind}': the Inbox counts triages that named no kind as act, \
             fyi or none"
        );
        Ok(())
    }

    fn check_builtin(&self, builtins: &[Arc<dyn BuiltIn>]) -> Result<()> {
        let Some(name) = &self.builtin else {
            return Ok(());
        };
        let Some(builtin) = builtin::named(builtins, name) else {
            let known: Vec<&str> = builtins.iter().map(|b| b.name()).collect();
            bail!(
                "there is no built-in handler '{name}' (there are: {})",
                if known.is_empty() {
                    "none yet".to_owned()
                } else {
                    known.join(", ")
                }
            );
        };
        ensure!(
            self.handles(builtin.kind()),
            "the built-in handler '{name}' handles the kind '{}', not '{}'",
            builtin.kind(),
            self.kind
        );
        Ok(())
    }

    fn check_about(&self, builtins: &[Arc<dyn BuiltIn>]) -> Result<()> {
        if self.about.is_empty() {
            ensure!(
                self.builtin_in(builtins).is_some(),
                "say what the kind '{}' covers, in a line: triage reads it",
                self.kind
            );
            return Ok(());
        }
        one_line(&self.about, MAX_ABOUT_CHARS, "what a kind covers")
    }

    fn check_instructions(&self) -> Result<()> {
        let chars = self.instructions.chars().count();
        ensure!(
            chars <= MAX_INSTRUCTIONS_CHARS,
            "a handler's instructions have at most {MAX_INSTRUCTIONS_CHARS} characters, not \
             {chars}"
        );
        ensure!(
            !self
                .instructions
                .chars()
                .any(|c| c.is_control() && c != '\n' && c != '\t'),
            "a handler's instructions are text: lines, without other control characters"
        );
        Ok(())
    }

    fn check_actions(&self) -> Result<()> {
        ensure!(
            !self.actions.is_empty(),
            "give the handler the actions it may take ({}), each with its policy",
            ActionKind::ALL.map(ActionKind::name).join(", ")
        );
        let Some(approve) = self.actions.get(&ActionKind::Approve) else {
            return Ok(());
        };
        ensure!(
            approve.policy != Policy::Auto,
            "approving automatically is set only for the repositories you name: an approval is \
             in your name"
        );
        Ok(())
    }

    /// The handler in words, as the Inbox's commands show it: its kind and what it covers,
    /// then whether it is on, whether it practices or is live, where it takes requests, its
    /// actions with their policies (each repository's own in brackets), when `auto` acts, the
    /// start of its instructions, its skills, tools, follow and budget, then its built-in's own
    /// settings.
    pub fn describe(&self, builtins: &[Arc<dyn BuiltIn>]) -> String {
        /// The most characters of the instructions' first line shown.
        const INSTRUCTIONS_CHARS: usize = 160;
        let mut text = format!("{}: {}\n", self.kind, self.about_for_triage(builtins));
        let actions: Vec<String> = self
            .actions
            .iter()
            .map(|(action, policy)| format!("{action}: {}", policy.describe()))
            .collect();
        let tools: Vec<String> = self
            .mcp
            .iter()
            .map(|(server, tools)| format!("{server}: {}", tools.join(", ")))
            .collect();
        let first = self.instructions.lines().next().unwrap_or_default();
        let mut instructions: String = first.chars().take(INSTRUCTIONS_CHARS).collect();
        if instructions.chars().count() < self.instructions.chars().count() {
            instructions = format!("{}…", instructions.trim_end());
        }
        let or_none = |text: String| {
            if text.is_empty() {
                "none".to_owned()
            } else {
                text
            }
        };
        let mut rows = vec![
            ("on", if self.on { "yes" } else { "no" }.to_owned()),
            ("mode", self.mode.describe().to_owned()),
            ("places", self.describe_places()),
            ("actions", or_none(actions.join("; "))),
            ("auto", self.auto.describe().to_owned()),
            ("instructions", or_none(instructions)),
            ("skills", or_none(self.skills.join(", "))),
            ("tools", or_none(tools.join("; "))),
            (
                "follow",
                self.follow
                    .as_ref()
                    .map_or_else(|| "no".to_owned(), Follow::describe),
            ),
            (
                "budget",
                format!(
                    "{} model calls, {} Work IQ calls and {} looks a day",
                    self.budget.model_calls_per_day,
                    self.budget.workiq_calls_per_day,
                    self.budget.looks_per_day
                ),
            ),
        ];
        if let Some(builtin) = &self.builtin {
            rows.insert(0, ("built in", builtin.clone()));
        }
        if let Some(Ok(settings)) = self
            .builtin_in(builtins)
            .map(|builtin| builtin.settings(&self.settings))
        {
            rows.extend(settings);
        }
        for (field, value) in rows {
            text.push_str(&format!("  {field:<12} {value}\n"));
        }
        text
    }

    /// The handler as the web UI's API and `proofkin inbox action list --json` answer it: its
    /// settings, with whether it is on, whether it practices or is live (`mode`), where it
    /// takes requests (`places`, none for everywhere), what its kind covers for triage
    /// (`about_shown`), its built-in's own settings in words (`settings_shown`, each `{name,
    /// value}`), the handler in words (`shown`), and its legs of the Rule of Two
    /// (`rule_of_two`, see [`RuleOfTwo`]).
    pub fn to_json(&self, builtins: &[Arc<dyn BuiltIn>]) -> Value {
        let mut value = serde_json::to_value(self).unwrap_or(Value::Null);
        value["on"] = json!(self.on);
        value["mode"] = json!(self.mode.name());
        value["places"] = json!(self.places.iter().map(|p| p.name()).collect::<Vec<_>>());
        value["about_shown"] = json!(self.about_for_triage(builtins));
        let settings = self
            .builtin_in(builtins)
            .and_then(|builtin| builtin.settings(&self.settings).ok())
            .unwrap_or_default();
        value["settings_shown"] = settings
            .into_iter()
            .map(|(name, said)| json!({ "name": name, "value": said }))
            .collect();
        value["shown"] = json!(self.describe(builtins));
        value["rule_of_two"] = json!(RuleOfTwo::of(self));
        value["policy_origins"] = self.policy_origins(builtins);
        value
    }
}

/// What a repository's own policy falls back to, as the Inbox names it (see
/// [`Handler::policy_origins`]).
pub const OTHER_REPOSITORIES: &str = "the policy for other repositories";

/// Fails unless `text`, `what`, is one line of at most `max` characters.
fn one_line(text: &str, max: usize, what: &str) -> Result<()> {
    ensure!(
        !text.chars().any(char::is_control),
        "{what} is one line of text"
    );
    let chars = text.chars().count();
    ensure!(
        chars <= max,
        "{what} has at most {max} characters, not {chars}"
    );
    Ok(())
}

/// A change to a handler: each field given is set, the others stay.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HandlerChange {
    pub about: Option<String>,
    pub on: Option<bool>,
    pub mode: Option<Mode>,
    /// Where it takes requests, replacing where it took them: none for everywhere.
    pub places: Option<Vec<Where>>,
    pub instructions: Option<String>,
    pub skills: Option<Vec<String>>,
    pub mcp: Option<BTreeMap<String, Vec<String>>>,
    /// The actions it may take, replacing those it had.
    pub actions: Option<BTreeMap<ActionKind, ActionPolicy>>,
    pub auto: Option<AutoWhen>,
    /// `Some(None)` stops following.
    pub follow: Option<Option<Follow>>,
    pub budget: Option<Budget>,
    /// Its built-in's own settings, replacing those it had (see [`Handler::settings`]).
    pub settings: Option<Map<String, Value>>,
}

impl HandlerChange {
    /// `handler` with the change made.
    pub fn applied(self, mut handler: Handler) -> Handler {
        if let Some(about) = self.about {
            handler.about = about;
        }
        if let Some(on) = self.on {
            handler.on = on;
        }
        if let Some(mode) = self.mode {
            handler.mode = mode;
        }
        if let Some(places) = self.places {
            handler.places = places;
        }
        if let Some(instructions) = self.instructions {
            handler.instructions = instructions;
        }
        if let Some(skills) = self.skills {
            handler.skills = skills;
        }
        if let Some(mcp) = self.mcp {
            handler.mcp = mcp;
        }
        if let Some(actions) = self.actions {
            handler.actions = actions;
        }
        if let Some(auto) = self.auto {
            handler.auto = auto;
        }
        if let Some(follow) = self.follow {
            handler.follow = follow;
        }
        if let Some(budget) = self.budget {
            handler.budget = budget;
        }
        if let Some(settings) = self.settings {
            handler.settings = settings;
        }
        handler
    }
}

/// The owner's handlers, as their file keeps them, in the order they were added.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handlers {
    #[serde(default)]
    pub handlers: Vec<Handler>,
    /// The handlers removed less than [`UNDO_MS`] ago, which [`restore`] can still bring back
    /// (#2672); none runs, and triage doesn't name their kinds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<Removed>,
}

/// How long a removed handler can be brought back (#2672): as long as a deleted chat
/// conversation or lead session can.
pub const UNDO_MS: u64 = crate::develop::UNDO_MS;

/// A handler removed less than [`UNDO_MS`] ago, kept so that [`restore`] can bring it back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Removed {
    pub handler: Handler,
    /// Where it was in the list.
    pub at: usize,
    /// When it was removed, in ms since the Unix epoch.
    pub removed_ms: u64,
}

impl Removed {
    /// Whether it can still be brought back at `now_ms`.
    pub fn restorable(&self, now_ms: u64) -> bool {
        now_ms < self.removed_ms.saturating_add(UNDO_MS)
    }
}

impl Handlers {
    /// Where `profile` keeps them.
    pub fn path(profile: &Profile) -> PathBuf {
        profile.inbox_dir().join(FILE)
    }

    /// `profile`'s handlers: none when it has none yet.
    pub fn load(profile: &Profile) -> Result<Self> {
        crate::inbox::read(&Self::path(profile))
    }

    /// Changes `profile`'s handlers with `change` under their lock, and writes them,
    /// owner-only, when it succeeds and changed them, recording each handler whose policies
    /// it changed in the settings history as changed by `origin` (see [`Handlers::values`]).
    fn update<T>(
        profile: &Profile,
        origin: &Origin,
        change: impl FnOnce(&mut Self) -> std::result::Result<T, Refused>,
    ) -> std::result::Result<T, Refused> {
        let path = Self::path(profile);
        let _lock = crate::inbox::lock(&path).map_err(|e| ("kind", e))?;
        let mut handlers: Self = crate::inbox::read(&path).map_err(|e| ("kind", e))?;
        let before = handlers.clone();
        let result = change(&mut handlers)?;
        if handlers != before {
            crate::inbox::write(&path, &handlers).map_err(|e| ("kind", e))?;
            settings_history::record(&profile.dir, origin, &before.values(), &handlers.values());
        }
        Ok(result)
    }

    /// Each handler's policies as the settings history records them (#2622), under
    /// `handler.KIND.policies`, its kind in lower case: the policy of each action it may take,
    /// and when `auto` acts. Removed handlers have none.
    pub fn values(&self) -> Values {
        self.handlers
            .iter()
            .map(|handler| (policies_setting(&handler.kind), policies_of(handler)))
            .collect()
    }

    /// The handler of the kind `kind`, in any case.
    pub fn get(&self, kind: &str) -> Option<&Handler> {
        self.handlers.iter().find(|handler| handler.handles(kind))
    }

    /// Whether a handler of the kind `kind` was removed less than [`UNDO_MS`] before `now_ms`,
    /// so that [`restore`] can bring it back.
    pub fn restorable(&self, kind: &str, now_ms: u64) -> bool {
        self.removed
            .iter()
            .any(|r| r.handler.handles(kind) && r.restorable(now_ms))
    }

    /// The handlers that run.
    pub fn on(&self) -> impl Iterator<Item = &Handler> {
        self.handlers.iter().filter(|handler| handler.on)
    }

    /// The handlers, and what a handler can be given, as the web UI's API and `proofkin inbox
    /// action list --json` answer them: each handler (see [`Handler::to_json`]) with where its
    /// real posts go once it is live (`destination`, see [`super::live::Live::destination`]),
    /// each action
    /// with what it does and its policy when none is given, the policies, the places it may
    /// take requests in (see [`Where`]), the built-in handlers `builtins`, each with what a
    /// handler made from it starts with (its mode, actions and follow, and its own settings at
    /// their defaults), the only actions it may take when it allows only some (null: any), and
    /// whether its auto acts only while the owner is away; and what forbids automatic approvals
    /// for `profile`, if anything does.
    pub fn to_json(&self, profile: &Profile, builtins: &[Arc<dyn BuiltIn>]) -> Value {
        let live = super::live::Live::of(profile).ok();
        let handlers: Vec<Value> = self
            .handlers
            .iter()
            .map(|handler| {
                let mut value = handler.to_json(builtins);
                if let Some(live) = &live {
                    value["destination"] = json!(live.destination(handler));
                }
                value
            })
            .collect();
        let actions: Vec<Value> = ActionKind::ALL
            .iter()
            .map(|action| {
                json!({
                    "action": action.name(),
                    "about": action.about(),
                    "policy": action.default_policy().name(),
                })
            })
            .collect();
        let places: Vec<Value> = Where::ALL
            .iter()
            .map(|place| json!({ "place": place.name(), "about": place.describe() }))
            .collect();
        let builtins: Vec<Value> = builtins
            .iter()
            .map(|builtin| {
                let made = Handler::of_builtin(builtin.as_ref());
                let allowed = builtin.allowed_actions().map(|allowed| {
                    allowed
                        .iter()
                        .map(|action| action.name())
                        .collect::<Vec<_>>()
                });
                json!({
                    "name": builtin.name(),
                    "kind": builtin.kind(),
                    "about": builtin.about(),
                    "mode": made.mode.name(),
                    "actions": made.actions,
                    "follow": made.follow,
                    "settings": builtin.defaults(),
                    "allowed_actions": allowed,
                    "auto_only_when_away": builtin.auto_only_when_away(),
                })
            })
            .collect();
        json!({
            "handlers": handlers,
            "actions": actions,
            "policies": Policy::ALL.map(Policy::name),
            "places": places,
            "builtins": builtins,
            "auto_approvals_forbidden_by": profile.auto_approvals().forbidden_by,
        })
    }
}

/// A handler as kept, with what its owner is told of the change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    pub handler: Handler,
    /// When the change turned on approving on its own in a repository: that an approval is in
    /// the owner's name and their organization may require a human reviewer (see
    /// [`Handler::auto_approve_notice`]).
    pub notice: Option<String>,
}

/// Adds `handler` to `profile`'s handlers, checked against the profile and `builtins` (see
/// [`Handler::check_fields`] and [`Handler::check_auto_approvals`]), and returns it as kept,
/// with the notice to show when it approves pull requests on its own. Refused, changing
/// nothing, when a handler of its kind is there already: a kind has one handler.
pub fn add(
    profile: &Profile,
    handler: Handler,
    builtins: &[Arc<dyn BuiltIn>],
) -> std::result::Result<Saved, Refused> {
    add_by(profile, handler, builtins, &Origin::automatic())
}

/// [`add`], recording the handler's policies in the settings history as added by `origin`.
pub fn add_by(
    profile: &Profile,
    handler: Handler,
    builtins: &[Arc<dyn BuiltIn>],
    origin: &Origin,
) -> std::result::Result<Saved, Refused> {
    let accounts = RepoAccounts::load(&profile.dir).map_err(|e| ("actions", e))?;
    let handler = handler.tidied(&accounts)?;
    handler.check_fields(profile, builtins)?;
    handler
        .check_auto_approvals(profile, None)
        .map_err(|e| ("actions", e))?;
    Handlers::update(profile, origin, |handlers| {
        if let Some(there) = handlers.get(&handler.kind) {
            return Err((
                "kind",
                anyhow!(
                    "the kind '{}' has a handler already: change it, or remove it first",
                    there.kind
                ),
            ));
        }
        handlers.handlers.push(handler.clone());
        Ok(Saved {
            notice: handler.auto_approve_notice(None),
            handler,
        })
    })
}

/// Makes `change` to `profile`'s handler of the kind `kind`, checked as [`add`] checks it, and
/// returns it as kept, with the notice to show when it starts approving pull requests on its
/// own in a repository. Refused, changing nothing, when there is no such handler or the change
/// isn't valid.
pub fn set(
    profile: &Profile,
    kind: &str,
    change: HandlerChange,
    builtins: &[Arc<dyn BuiltIn>],
) -> std::result::Result<Saved, Refused> {
    set_by(profile, kind, change, builtins, &Origin::automatic())
}

/// [`set`], recording a change of the handler's policies in the settings history as made by
/// `origin`.
pub fn set_by(
    profile: &Profile,
    kind: &str,
    change: HandlerChange,
    builtins: &[Arc<dyn BuiltIn>],
    origin: &Origin,
) -> std::result::Result<Saved, Refused> {
    set_with(profile, kind, |_| Ok(change), builtins, origin)
}

/// As [`set_by`], for the owner's own change, from the web UI: one that takes a practicing
/// handler live is refused, under the `destination` field with an
/// [`Unconfirmed`](super::live::Unconfirmed), unless `confirmed` names where its real posts go
/// then, as [`super::live::Live::destination`] words it (see [`super::live::check_confirmed`]).
pub fn set_confirmed_by(
    profile: &Profile,
    kind: &str,
    change: HandlerChange,
    confirmed: Option<&str>,
    builtins: &[Arc<dyn BuiltIn>],
    origin: &Origin,
) -> std::result::Result<Saved, Refused> {
    let live = super::live::Live::of(profile).map_err(|e| ("destination", e))?;
    let checked = |current: &Handler| {
        let after = change.clone().applied(current.clone());
        let after = after.clone().tidied(live.accounts()).unwrap_or(after);
        super::live::check_confirmed(current, &after, &live, confirmed)
            .map_err(|e| ("destination", anyhow::Error::new(e)))?;
        Ok(change)
    };
    set_with(profile, kind, checked, builtins, origin)
}

/// As [`set_by`], with the change `change` makes of the handler as it is now, under the
/// handlers' lock.
fn set_with(
    profile: &Profile,
    kind: &str,
    change: impl FnOnce(&Handler) -> std::result::Result<HandlerChange, Refused>,
    builtins: &[Arc<dyn BuiltIn>],
    origin: &Origin,
) -> std::result::Result<Saved, Refused> {
    let accounts = RepoAccounts::load(&profile.dir).map_err(|e| ("actions", e))?;
    Handlers::update(profile, origin, |handlers| {
        changed(profile, handlers, kind, change, builtins, &accounts)
    })
}

/// Makes `change` to the handler of the kind `kind` in `handlers`, checked as [`set`] checks
/// it.
fn changed(
    profile: &Profile,
    handlers: &mut Handlers,
    kind: &str,
    change: impl FnOnce(&Handler) -> std::result::Result<HandlerChange, Refused>,
    builtins: &[Arc<dyn BuiltIn>],
    accounts: &RepoAccounts,
) -> std::result::Result<Saved, Refused> {
    let at = handlers
        .handlers
        .iter()
        .position(|handler| handler.handles(kind))
        .ok_or_else(|| ("kind", no_handler(kind)))?;
    let current = &handlers.handlers[at];
    let change = change(current)?;
    let changed = change.applied(current.clone()).tidied(accounts)?;
    changed.check_fields(profile, builtins)?;
    changed
        .check_auto_approvals(profile, Some(current))
        .map_err(|e| ("actions", e))?;
    let notice = changed.auto_approve_notice(Some(current));
    handlers.handlers[at] = changed.clone();
    Ok(Saved {
        handler: changed,
        notice,
    })
}

/// The settings history's key for the policies of the handler of the kind `kind`.
pub fn policies_setting(kind: &str) -> String {
    format!("handler.{}.policies", kind.trim().to_lowercase())
}

/// `handler`'s policies as the settings history records them.
fn policies_of(handler: &Handler) -> Value {
    json!({ "actions": handler.actions, "auto": handler.auto })
}

/// Why restoring `change` of the policies of the handler of the kind `kind` is refused though
/// it still holds: it added the handler (remove it instead), or removed it (add it again).
pub fn policies_restore_refused(kind: &str, change: &settings_history::Change) -> Option<String> {
    let kind = kind.trim();
    if change.before.is_null() {
        Some(format!(
            "that change added the handler {kind:?}: remove it instead"
        ))
    } else if change.after.is_null() {
        Some(format!(
            "that change removed the handler {kind:?}: add it again instead"
        ))
    } else {
        None
    }
}

/// Restores the change `id` of the policies of `profile`'s handler of the kind `kind`, by
/// `origin` (#2622): sets the policies it had before back, checked as [`set`] checks a
/// change, and records the restore as a change of its own. Refused, changing nothing, when
/// the handler no longer has the policies that change set (see
/// [`History::restorable`]), or that change added or removed the handler (see
/// [`policies_restore_refused`]).
pub fn restore_policies(
    profile: &Profile,
    kind: &str,
    id: u64,
    builtins: &[Arc<dyn BuiltIn>],
    origin: Origin,
) -> std::result::Result<Saved, Refused> {
    let accounts = RepoAccounts::load(&profile.dir).map_err(|e| ("actions", e))?;
    let setting = policies_setting(kind);
    let history_path = History::path(&profile.dir);
    Handlers::update(profile, &origin.restoring(id), |handlers| {
        let current = handlers.get(kind).map_or(Value::Null, policies_of);
        let history = History::load(&history_path).map_err(|e| ("change", e))?;
        let change = history
            .restorable(&setting, id, &current)
            .map_err(|e| ("change", anyhow::Error::new(e)))?;
        if let Some(why) = policies_restore_refused(kind, change) {
            return Err(("change", NotRestorable::Refused(why).into()));
        }
        let shape = "the earlier policies can't be read back";
        let actions = serde_json::from_value(change.before["actions"].clone())
            .map_err(|e| ("change", anyhow!("{shape}: {e}")))?;
        let auto = serde_json::from_value(change.before["auto"].clone())
            .map_err(|e| ("change", anyhow!("{shape}: {e}")))?;
        let back = HandlerChange {
            actions: Some(actions),
            auto: Some(auto),
            ..HandlerChange::default()
        };
        changed(profile, handlers, kind, |_| Ok(back), builtins, &accounts)
    })
}

/// Reset (#2622): with a `repo` (`host/slug`, in any case), removes that repository's own
/// policy of `action` from `profile`'s handler of the kind `kind`, so that it takes the
/// handler's policy for other repositories again; without, gives that policy its default (see
/// [`Handler::default_policy`]), keeping the repositories' own. Checked and kept as [`set`]
/// keeps a change. Refused, changing nothing, when the handler doesn't take `action` or the
/// repository has no policy of its own for it.
pub fn reset_policy(
    profile: &Profile,
    kind: &str,
    action: ActionKind,
    repo: Option<&str>,
    builtins: &[Arc<dyn BuiltIn>],
) -> std::result::Result<Saved, Refused> {
    reset_policy_by(profile, kind, action, repo, builtins, &Origin::automatic())
}

/// [`reset_policy`], recording the change in the settings history as made by `origin`.
pub fn reset_policy_by(
    profile: &Profile,
    kind: &str,
    action: ActionKind,
    repo: Option<&str>,
    builtins: &[Arc<dyn BuiltIn>],
    origin: &Origin,
) -> std::result::Result<Saved, Refused> {
    set_with(
        profile,
        kind,
        |handler| {
            let mut actions = handler.actions.clone();
            let Some(policy) = actions.get_mut(&action) else {
                return Err((
                    "actions",
                    anyhow!(
                        "the handler {:?} doesn't take the action {action}",
                        handler.kind
                    ),
                ));
            };
            match repo.map(str::trim) {
                Some(repo) => {
                    let before = policy.repos.len();
                    policy
                        .repos
                        .retain(|name, _| !name.eq_ignore_ascii_case(repo));
                    if policy.repos.len() == before {
                        return Err((
                            "repo",
                            anyhow!("{repo} has no policy of its own for the action {action}"),
                        ));
                    }
                }
                None => policy.policy = handler.default_policy(action, builtins),
            }
            Ok(HandlerChange {
                actions: Some(actions),
                ..HandlerChange::default()
            })
        },
        builtins,
        origin,
    )
}

/// Removes `profile`'s handler of the kind `kind`, and returns it. Its runs stay in the Inbox
/// until their retention ends. For [`UNDO_MS`] [`restore`] can bring it back.
pub fn remove(profile: &Profile, kind: &str) -> std::result::Result<Handler, Refused> {
    remove_at(profile, kind, now_ms())
}

/// [`remove`], recording the removal in the settings history as made by `origin`.
pub fn remove_by(
    profile: &Profile,
    kind: &str,
    origin: &Origin,
) -> std::result::Result<Handler, Refused> {
    remove_at_by(profile, kind, now_ms(), origin)
}

/// As [`remove`], at `now_ms` (ms since the Unix epoch): it is kept until [`UNDO_MS`] after,
/// for [`restore`], in place of one of its kind removed before. Those removed longer ago are
/// let go.
pub fn remove_at(
    profile: &Profile,
    kind: &str,
    now_ms: u64,
) -> std::result::Result<Handler, Refused> {
    remove_at_by(profile, kind, now_ms, &Origin::automatic())
}

/// [`remove_at`], recording the removal in the settings history as made by `origin`.
pub fn remove_at_by(
    profile: &Profile,
    kind: &str,
    now_ms: u64,
    origin: &Origin,
) -> std::result::Result<Handler, Refused> {
    Handlers::update(profile, origin, |handlers| {
        let at = handlers
            .handlers
            .iter()
            .position(|handler| handler.handles(kind))
            .ok_or_else(|| ("kind", no_handler(kind)))?;
        let handler = handlers.handlers.remove(at);
        handlers
            .removed
            .retain(|r| r.restorable(now_ms) && !r.handler.handles(kind));
        handlers.removed.push(Removed {
            handler: handler.clone(),
            at,
            removed_ms: now_ms,
        });
        Ok(handler)
    })
}

/// Brings back `profile`'s handler of the kind `kind` (#2672), removed less than [`UNDO_MS`]
/// before `now_ms`, where it was in the list, as it was; follows it stopped meanwhile stay
/// stopped. Checked against the profile and `builtins` as [`add`] checks a handler, as things
/// may have changed since. Refused, changing nothing, when none of its kind can be brought back
/// (its time is up: it is gone for good), or a handler of its kind was added since.
pub fn restore(
    profile: &Profile,
    kind: &str,
    builtins: &[Arc<dyn BuiltIn>],
    now_ms: u64,
) -> std::result::Result<Handler, Refused> {
    restore_by(profile, kind, builtins, now_ms, &Origin::automatic())
}

/// [`restore`], recording the handler's policies in the settings history as brought back by
/// `origin`.
pub fn restore_by(
    profile: &Profile,
    kind: &str,
    builtins: &[Arc<dyn BuiltIn>],
    now_ms: u64,
    origin: &Origin,
) -> std::result::Result<Handler, Refused> {
    let accounts = RepoAccounts::load(&profile.dir).map_err(|e| ("actions", e))?;
    Handlers::update(profile, origin, |handlers| {
        handlers.removed.retain(|r| r.restorable(now_ms));
        let Some(index) = handlers
            .removed
            .iter()
            .position(|r| r.handler.handles(kind))
        else {
            return Err(("kind", gone_for_good(kind)));
        };
        if let Some(there) = handlers.get(kind) {
            return Err((
                "kind",
                anyhow!(
                    "the kind '{}' has a handler again, added since: remove it first",
                    there.kind
                ),
            ));
        }
        let removed = handlers.removed.remove(index);
        let handler = removed.handler.tidied(&accounts)?;
        handler.check_fields(profile, builtins)?;
        handler
            .check_auto_approvals(profile, None)
            .map_err(|e| ("actions", e))?;
        let at = removed.at.min(handlers.handlers.len());
        handlers.handlers.insert(at, handler.clone());
        Ok(handler)
    })
}

/// Why a handler of the kind `kind` can't be brought back.
pub fn gone_for_good(kind: &str) -> anyhow::Error {
    anyhow!(
        "the handler {:?} can't be brought back: a removed handler can be for {} minutes",
        kind.trim(),
        UNDO_MS / 60_000
    )
}

/// The time now, in ms since the Unix epoch.
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn no_handler(kind: &str) -> anyhow::Error {
    anyhow!("there is no handler of the kind {:?}", kind.trim())
}
