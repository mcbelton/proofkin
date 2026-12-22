//! The Inbox's sources (#2192): where it looks for what people ask the owner for, feeding the
//! requests (see [`super::requests`]). Each is on or off, looks every few minutes, and keeps
//! its checkpoint and its share of a daily budget:
//!
//! - Teams (see [`teams`]), through the stand-in's watcher's reads: @mentions of the owner,
//!   their 1:1 chats and the places they listed, from their organization only;
//! - mail (see [`mail`]), through Work IQ: new mail in the owner's inbox from their
//!   organization, and Azure DevOps' and GitHub's notification mail;
//! - GitHub notifications (see [`github`]), once for each account a repository connected for
//!   the Inbox uses, about those repositories only; it also listens to the github.com
//!   repositories' events through the agent's subscriptions (see [`crate::github_events`]), and
//!   looks at once when one may bring it something new (see [`GITHUB_EVENTS`]);
//! - Azure Boards (see [`azure`]), optional: work items assigned to the owner and Azure Repos
//!   pull requests with the owner as a reviewer, in the connected repositories' projects.
//!
//! The Inbox looks only while a connected repository is on for it (see [`InboxRepos::on`]).
//! After each GitHub or Azure Boards look, it reads what the requests from that source waiting
//! for the owner are about, at most once an hour each, and moves those done elsewhere (see
//! [`elsewhere`]).
//! Each source looks every [`SourceSettings::every_mins`] minutes: twice as often while the
//! owner is away, three times less often once it found nothing for [`QUIET_SECS`] (see
//! [`pace`]). A look is one small call when nothing changed. A failed look waits longer each
//! time it fails again, up to [`MAX_BACKOFF_SECS`]; the source keeps why until a look reads all
//! of it, so the Inbox's list shows a source that can't be read apart from an empty Inbox (see
//! [`Failing`]).
//!
//! Each source has a daily budget of calls ([`SourceSettings::calls_per_day`]); once it is
//! spent, the source stops looking until midnight. Teams and mail read on the stand-in's own
//! daily Work IQ budget (purpose `inbox` in the Work IQ audit log), and keep half of it for the
//! live stand-in's reads: a look stops before a call would leave the stand-in fewer (see
//! [`Meter::take`]). The calls to GitHub and Azure DevOps are in the agent's audit log (see
//! [`crate::audit::InboxCallRecord`]), never what they read.
//!
//! The settings are `inbox/sources.json` and the checkpoints `inbox/sources-state.json`, both
//! owner-only: IDs, times, links and counts, never a message. A checkpoint moves on only once
//! what its look found is kept, and a source turned off forgets its own.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, bail};
use chrono::{DateTime, Local, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Notify;

use super::{Added, Arrived, InboxRepos, Item, RepoSettings, Requests, Source};
use crate::audit::{AuditLog, InboxCallOutcome, InboxCallRecord};
use crate::github_events::{self, Accounts, Hub, Subject, Subscription};
use crate::profile::Profile;
use crate::repo_account::{Cli, CredentialStore, OsCredentialStore, RepoAccount, RepoAccounts};
use crate::standin::StandIn;
use crate::standin::away::{self, Absence, Connect, Failure, Log};
use crate::workiq::audit::{Audit, CallContext, Clock, Purpose, SystemClock};
use crate::workiq::client::{Class, Client, WorkIqError};
use crate::workiq::document::number;

pub mod azure;
pub mod elsewhere;
pub mod github;
pub mod mail;
pub mod teams;
#[cfg(test)]
mod tests;

/// The sources' settings' file in the Inbox's folder.
pub const SETTINGS_FILE: &str = "sources.json";
/// Their checkpoints' file in the Inbox's folder.
pub const STATE_FILE: &str = "sources-state.json";
/// The longest a source may be set to wait between looks, in minutes: a day.
pub const MAX_EVERY_MINS: u32 = 24 * 60;
/// How long a source finds nothing before it looks less often: two hours.
pub const QUIET_SECS: u64 = 2 * 60 * 60;
/// The longest a quiet source waits between looks, unless it is set to wait longer: an hour.
pub const MAX_QUIET_SECS: u64 = 60 * 60;
/// The longest a failing source waits before it looks again: an hour.
pub const MAX_BACKOFF_SECS: u64 = 60 * 60;
/// The most pages of a list one look reads.
pub const MAX_PAGES: usize = 3;
/// The order the sources look in.
pub const SOURCES: [Source; 4] = [
    Source::Teams,
    Source::Mail,
    Source::Github,
    Source::AzureBoards,
];
const MINUTE: u64 = 60;
/// How often the agent looks whether a source is due.
const TICK: Duration = Duration::from_secs(30);

/// A source's settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceSettings {
    /// Whether it looks.
    pub on: bool,
    /// How often it looks, in minutes, before the owner's absence and a quiet while change it
    /// (see [`pace`]).
    pub every_mins: u32,
    /// Its share of a daily budget, in calls: for Teams and mail, of the stand-in's Work IQ
    /// budget.
    pub calls_per_day: u32,
}

impl SourceSettings {
    /// `source`'s settings before the owner changes them: Teams and mail every 10 and 15
    /// minutes, within 150 and 100 of the stand-in's Work IQ calls a day; GitHub every 5
    /// minutes, within 1,000 calls; Azure Boards, which is optional, off.
    pub fn default_for(source: Source) -> Self {
        let (on, every_mins, calls_per_day) = match source {
            Source::Teams => (true, 10, 150),
            Source::Mail => (true, 15, 100),
            Source::Github => (true, 5, 1000),
            Source::AzureBoards => (false, 10, 300),
        };
        Self {
            on,
            every_mins,
            calls_per_day,
        }
    }

    fn validate(&self, source: Source) -> Result<()> {
        if !(1..=MAX_EVERY_MINS).contains(&self.every_mins) {
            bail!(
                "{} looks every 1 to {MAX_EVERY_MINS} minutes",
                source.name()
            );
        }
        if self.calls_per_day == 0 {
            bail!(
                "{}'s budget must allow at least one call a day",
                source.name()
            );
        }
        Ok(())
    }
}

/// A change to a source's settings: each field given is set, the others stay.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SourceChange {
    pub on: Option<bool>,
    pub every_mins: Option<u32>,
    pub calls_per_day: Option<u32>,
}

/// The sources' settings, as their file keeps them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub teams: SourceSettings,
    pub mail: SourceSettings,
    pub github: SourceSettings,
    pub azure_boards: SourceSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            teams: SourceSettings::default_for(Source::Teams),
            mail: SourceSettings::default_for(Source::Mail),
            github: SourceSettings::default_for(Source::Github),
            azure_boards: SourceSettings::default_for(Source::AzureBoards),
        }
    }
}

impl Settings {
    /// Where `profile` keeps them.
    pub fn path(profile: &Profile) -> PathBuf {
        profile.inbox_dir().join(SETTINGS_FILE)
    }

    /// `profile`'s settings: the defaults when it has none yet.
    pub fn load(profile: &Profile) -> Result<Self> {
        super::read(&Self::path(profile))
    }

    /// `source`'s settings.
    pub fn get(&self, source: Source) -> SourceSettings {
        match source {
            Source::Teams => self.teams,
            Source::Mail => self.mail,
            Source::Github => self.github,
            Source::AzureBoards => self.azure_boards,
        }
    }

    /// Makes `change` to `source`'s settings and returns them. On an error, nothing changed.
    pub fn set(&mut self, source: Source, change: SourceChange) -> Result<SourceSettings> {
        let mut next = self.get(source);
        next.on = change.on.unwrap_or(next.on);
        next.every_mins = change.every_mins.unwrap_or(next.every_mins);
        next.calls_per_day = change.calls_per_day.unwrap_or(next.calls_per_day);
        next.validate(source)?;
        *match source {
            Source::Teams => &mut self.teams,
            Source::Mail => &mut self.mail,
            Source::Github => &mut self.github,
            Source::AzureBoards => &mut self.azure_boards,
        } = next;
        Ok(next)
    }

    /// Makes `change` to `source`'s settings in `profile` under their lock, writing them
    /// owner-only, and returns them.
    pub fn update(
        profile: &Profile,
        source: Source,
        change: SourceChange,
    ) -> Result<SourceSettings> {
        let path = Self::path(profile);
        let _lock = super::lock(&path)?;
        let mut settings: Self = super::read(&path)?;
        let set = settings.set(source, change)?;
        super::write(&path, &settings)?;
        Ok(set)
    }
}

/// A source's calls on one day.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Calls {
    /// The local date, `YYYY-MM-DD`.
    pub day: String,
    pub count: u32,
}

/// What a source keeps between looks: when it looked, found something and looks next, its
/// calls today and its checkpoint.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, bound(deserialize = "C: Deserialize<'de> + Default"))]
pub struct Looks<C> {
    /// When it first looked, in seconds since the Unix epoch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<u64>,
    /// When it last looked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<u64>,
    /// When it last found something.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub found: Option<u64>,
    /// When it looks next.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<u64>,
    /// The looks that failed in a row.
    #[serde(skip_serializing_if = "is_zero")]
    pub failures: u32,
    /// The last line the agent logged about it, so as not to say it again each look.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub said: Option<String>,
    /// Why its last look failed, or read only part of it, until a look reads all of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed: Option<Failing>,
    pub calls: Calls,
    pub checkpoint: C,
}

/// Why a source's last look failed (#2621), for the Inbox to show it apart from an empty Inbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failing {
    /// Why, in a line, secrets redacted.
    pub why: String,
    /// When, in seconds since the Unix epoch.
    pub at: u64,
    /// Whether it read part of the source: some accounts, chats or channels, not all.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
}

impl Failing {
    /// The most characters of why kept.
    const MAX_WHY_CHARS: usize = 500;

    fn new(why: &str, at: u64, partial: bool) -> Self {
        Self {
            why: super::cut(&super::redacted(why), Self::MAX_WHY_CHARS),
            at,
            partial,
        }
    }
}

/// How a source stands, as the Inbox's list shows it: when it last looked, and why that look
/// failed if it did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Checked<'a> {
    pub last: Option<u64>,
    pub failed: Option<&'a Failing>,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

impl<C> Looks<C> {
    /// Whether it is due at `now`.
    fn due(&self, now: u64) -> bool {
        self.next.is_none_or(|at| now >= at)
    }

    /// Whether it has found nothing for [`QUIET_SECS`] at `now`.
    fn quiet(&self, now: u64) -> bool {
        let from = self.found.or(self.since).unwrap_or(now);
        now.saturating_sub(from) >= QUIET_SECS
    }
}

/// The sources' checkpoints, as their file keeps them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub teams: Looks<teams::Checkpoint>,
    pub mail: Looks<mail::Checkpoint>,
    pub github: Looks<github::Checkpoint>,
    pub azure_boards: Looks<azure::Checkpoint>,
}

impl State {
    /// Where `profile` keeps them.
    pub fn path(profile: &Profile) -> PathBuf {
        profile.inbox_dir().join(STATE_FILE)
    }

    /// `profile`'s checkpoints: none when it has none yet.
    pub fn load(profile: &Profile) -> Result<Self> {
        super::read(&Self::path(profile))
    }

    /// Writes them, owner-only, under their lock.
    fn save(&self, profile: &Profile) -> Result<()> {
        let path = Self::path(profile);
        let _lock = super::lock(&path)?;
        super::write(&path, self)
    }

    /// Forgets `source`'s looks and checkpoint.
    fn forget(&mut self, source: Source) {
        match source {
            Source::Teams => self.teams = Looks::default(),
            Source::Mail => self.mail = Looks::default(),
            Source::Github => self.github = Looks::default(),
            Source::AzureBoards => self.azure_boards = Looks::default(),
        }
    }

    fn due(&self, source: Source, now: u64) -> bool {
        match source {
            Source::Teams => self.teams.due(now),
            Source::Mail => self.mail.due(now),
            Source::Github => self.github.due(now),
            Source::AzureBoards => self.azure_boards.due(now),
        }
    }

    /// How `source` stands: when it last looked, and why that look failed.
    pub fn checked(&self, source: Source) -> Checked<'_> {
        let (last, failed) = match source {
            Source::Teams => (self.teams.last, &self.teams.failed),
            Source::Mail => (self.mail.last, &self.mail.failed),
            Source::Github => (self.github.last, &self.github.failed),
            Source::AzureBoards => (self.azure_boards.last, &self.azure_boards.failed),
        };
        Checked {
            last,
            failed: failed.as_ref(),
        }
    }
}

/// How long a source set to look every `every_mins` minutes waits between looks: half that
/// (at least a minute) while the owner is `away`; three times that, up to [`MAX_QUIET_SECS`]
/// unless it is set to wait longer, once it is `quiet` (see [`QUIET_SECS`]); else that.
pub fn pace(every_mins: u32, away: bool, quiet: bool) -> u64 {
    let every = u64::from(every_mins.max(1)) * MINUTE;
    if away {
        (every / 2).max(MINUTE)
    } else if quiet {
        (every * 3).min(every.max(MAX_QUIET_SECS))
    } else {
        every
    }
}

/// Why a look stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// Its budget is spent for today, as it says: it looks again tomorrow.
    Budget(String),
    /// It failed, as it says; it looks again after at least `wait` seconds.
    Failed { why: String, wait: u64 },
}

impl Stop {
    fn failed(why: impl Into<String>) -> Self {
        Self::Failed {
            why: why.into(),
            wait: 0,
        }
    }

    /// The stop of a failed Work IQ call: the budget, or the failure in Proofkin's words,
    /// never Work IQ's (see [`Failure`]), with the wait Work IQ asked for when throttling.
    fn of_workiq(error: &anyhow::Error) -> Self {
        let failure = Failure::of(error);
        if failure == Failure::Budget {
            return Self::Budget(failure.describe());
        }
        let wait = match error.downcast_ref::<WorkIqError>().map(|e| &e.class) {
            Some(Class::Throttled(delay)) => delay.map_or(MINUTE, |delay| delay.as_secs()),
            _ => 0,
        };
        Self::Failed {
            why: failure.describe(),
            wait,
        }
    }
}

/// A source's calls today against its share of its daily budget, and for Teams and mail, the
/// stand-in's Work IQ budget, half of which is kept for the live stand-in's reads.
pub struct Meter<'a> {
    calls: &'a mut Calls,
    per_day: u32,
    today: String,
    workiq: Option<&'a Audit>,
}

impl<'a> Meter<'a> {
    /// A meter of `calls`, which are `per_day` a day at most, `today` (`YYYY-MM-DD`); for a
    /// Work IQ source, on the stand-in's budget in `workiq`.
    pub fn new(calls: &'a mut Calls, per_day: u32, today: &str, workiq: Option<&'a Audit>) -> Self {
        Self {
            calls,
            per_day,
            today: today.to_owned(),
            workiq,
        }
    }

    /// Takes one call, or says why there is none left today: the source's share is spent,
    /// or, on the stand-in's Work IQ budget, a call would leave the stand-in fewer calls than
    /// half its budget, which is kept for its live reads.
    pub fn take(&mut self) -> Result<(), Stop> {
        if self.calls.day != self.today {
            *self.calls = Calls {
                day: self.today.clone(),
                count: 0,
            };
        }
        if self.calls.count >= self.per_day {
            return Err(Stop::Budget(format!(
                "its share of {} calls a day is spent",
                self.per_day
            )));
        }
        if let Some(audit) = self.workiq {
            let per_day = audit.standin_per_day();
            let kept = per_day.div_ceil(2);
            if audit.standin_today().saturating_add(kept) >= per_day {
                return Err(Stop::Budget(format!(
                    "{kept} of the stand-in's {per_day} Work IQ calls a day are kept for its \
                     live reads"
                )));
            }
        }
        self.calls.count += 1;
        Ok(())
    }
}

/// What a look found: the items, the checkpoint to keep once they are kept, where the owner
/// answered, and what went wrong in part of it, which didn't stop the rest (an account, a chat
/// or a channel).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Look<C> {
    pub items: Vec<Arrived>,
    pub next: C,
    pub answered: Vec<Answered>,
    pub problems: Vec<String>,
}

/// The owner wrote in a Teams chat or thread: what was asked there before answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answered {
    /// The chat's ID, or the channel's and its thread's (`channel/root`).
    pub conversation: String,
    /// When, in seconds since the Unix epoch.
    pub at: u64,
}

/// The data Work IQ's `fetch` gave for each of `urls`, in order, through `client` on the
/// stand-in's budget (purpose `inbox`), or the status Microsoft Graph answered for it. A
/// throttled or failing Work IQ stops the look.
pub(super) async fn fetch(client: &Client, urls: &[&str]) -> Result<Vec<Result<Value, u16>>, Stop> {
    let context = CallContext::local(Purpose::Inbox);
    let result = client
        .fetch_in(&context, urls)
        .await
        .map_err(|e| Stop::of_workiq(&e))?;
    let (answer, _) = result.answer_with_status();
    let entities = crate::standin::chats::entities(&answer, urls)
        .ok_or_else(|| Stop::failed("Proofkin couldn't read Work IQ's answer"))?;
    entities.into_iter().map(entity).collect()
}

/// What Work IQ's `call_function` gave for `url` through `client` on the stand-in's budget
/// (purpose `inbox`), or the status Microsoft Graph answered.
pub(super) async fn call_function(client: &Client, url: &str) -> Result<Result<Value, u16>, Stop> {
    let context = CallContext::local(Purpose::Inbox);
    let result = client
        .call_function_in(&context, url)
        .await
        .map_err(|e| Stop::of_workiq(&e))?;
    let (answer, status) = result.answer_with_status();
    let first = answer.pointer("/results/0");
    let status = status.or_else(|| {
        let status = number(first.and_then(|result| result.get("statusCode")))?;
        Some(u16::try_from(status).unwrap_or(u16::MAX))
    });
    match status {
        Some(429) => Err(throttled()),
        Some(status @ 500..) => Err(Stop::failed(format!("Work IQ answered {status}"))),
        Some(status) if status != 200 => Ok(Err(status)),
        _ => {
            let data = answer
                .get("data")
                .or_else(|| first.and_then(|result| result.get("data")))
                .unwrap_or(&answer);
            Ok(Ok(data.clone()))
        }
    }
}

/// An entity of a `fetch`: its data, or its status. Throttling and a server's failure stop
/// the look.
fn entity(entity: &Value) -> Result<Result<Value, u16>, Stop> {
    let status = number(entity.get("statusCode")).map(|s| u16::try_from(s).unwrap_or(u16::MAX));
    match status {
        Some(200) => Ok(Ok(entity.get("data").cloned().unwrap_or(Value::Null))),
        Some(429) => Err(throttled()),
        Some(status @ 500..) => Err(Stop::failed(format!("Work IQ answered {status}"))),
        Some(status) => Ok(Err(status)),
        None => Ok(Err(0)),
    }
}

fn throttled() -> Stop {
    Stop::Failed {
        why: Failure::Throttled.describe(),
        wait: MINUTE,
    }
}

/// What the gh and az sources call with: the CLIs, where repository tokens are kept, and the
/// agent's audit log, which records each call.
pub struct Tools<'a> {
    pub gh: &'a Cli,
    pub az: &'a Cli,
    pub store: &'a dyn CredentialStore,
    pub audit: &'a AuditLog,
}

impl Tools<'_> {
    /// Records a call of `source`'s in the audit log, without what it read.
    fn record(
        &self,
        source: Source,
        call: &str,
        target: &str,
        account: &str,
        outcome: InboxCallOutcome,
        items: usize,
    ) {
        self.audit.record_inbox_call(InboxCallRecord {
            ts_ms: 0,
            inbox_call: source,
            call: call.to_owned(),
            target: target.to_owned(),
            account: account.to_owned(),
            outcome,
            items,
        });
    }
}

/// A connected repository on for the Inbox, with its settings and account.
pub type OnRepo = (RepoSettings, RepoAccount);

/// The repository events that may bring the GitHub source something new: an issue or a pull
/// request opened or assigned, a review asked for, and a comment or a review written. One wakes
/// the source, which looks at once, as often as GitHub lets it (see [`github`]).
pub const GITHUB_EVENTS: [&str; 8] = [
    "issues.opened",
    "issues.assigned",
    "issue_comment.created",
    "pull_request.opened",
    "pull_request.assigned",
    "pull_request.review_requested",
    "pull_request_review.submitted",
    "pull_request_review_comment.created",
];

/// Looks at the Inbox's sources for `profile`'s owner while the agent runs (see the module's
/// documentation), keeping what they find in the Inbox's requests.
pub struct Looker {
    profile: Profile,
    connect: Connect,
    client: Option<Client>,
    gh: Cli,
    az: Cli,
    store: Arc<dyn CredentialStore>,
    clock: Arc<dyn Clock>,
    log: Log,
    audit: AuditLog,
    /// The last error the looker logged about its files, so as not to say it again.
    said: Option<String>,
    /// The subscriptions to repositories' events the GitHub source listens to, if it does.
    hub: Option<Hub>,
    /// Its subscription to each github.com repository on for the Inbox, by its key (see
    /// [`github_events::key`]).
    subs: HashMap<String, Subscription>,
    /// Told when one of them hears an event, or connects.
    wake: Arc<Notify>,
    /// Until when each query of what requests are about that failed waits, by its repository
    /// or project (see [`elsewhere`]).
    elsewhere: HashMap<String, u64>,
}

impl Looker {
    /// The looker of `profile`'s owner, which connects to Work IQ with the profile as saved at
    /// the time, calls gh and az, keeps repository tokens in the OS credential store, goes by
    /// the machine's clock, listens to the repositories' events through the agent's
    /// subscriptions and logs to `log`.
    pub fn new(profile: &Profile, log: Log) -> Self {
        let mut looker = Self::with(
            profile,
            away::connect(profile),
            Cli::gh(),
            Cli::az(),
            Arc::new(OsCredentialStore::new(profile.clone())),
            Arc::new(SystemClock),
            log,
        );
        looker.listen_through(github_events::hub().clone());
        looker
    }

    /// A looker with these Work IQ connection, CLIs, credential store, clock and log, which
    /// doesn't listen to the repositories' events.
    pub fn with(
        profile: &Profile,
        connect: Connect,
        gh: Cli,
        az: Cli,
        store: Arc<dyn CredentialStore>,
        clock: Arc<dyn Clock>,
        log: Log,
    ) -> Self {
        Self {
            profile: profile.clone(),
            connect,
            client: None,
            gh,
            az,
            store,
            clock,
            log,
            audit: AuditLog::new(profile.audit_path()),
            said: None,
            hub: None,
            subs: HashMap::new(),
            wake: Arc::new(Notify::new()),
            elsewhere: HashMap::new(),
        }
    }

    /// Has its GitHub source listen to the events of the github.com repositories on for the
    /// Inbox through `hub`'s subscriptions (see [`GITHUB_EVENTS`]).
    pub fn listen_through(&mut self, hub: Hub) {
        self.subs.clear();
        self.hub = Some(hub);
    }

    /// Holds the GitHub source's subscriptions to the events of `on`'s github.com
    /// repositories while it is `listening`, and lets go of the others; whether one heard an
    /// event, or connected again, since the last tick, so the source looks now.
    fn listen(&mut self, listening: bool, on: &[OnRepo]) -> bool {
        let Some(hub) = self.hub.clone() else {
            return false;
        };
        let wanted: HashMap<String, String> = on
            .iter()
            .filter(|_| listening)
            .filter(|(settings, _)| github_events::Why::of_host(&settings.repo.host).is_none())
            .map(|(settings, _)| {
                let repo = settings.repo.to_string();
                (github_events::key(&repo), repo)
            })
            .collect();
        self.subs.retain(|key, _| wanted.contains_key(key));
        let mut woke = false;
        for (key, repo) in wanted {
            let sub = self.subs.entry(key).or_insert_with(|| {
                let accounts =
                    Accounts::new(&self.profile.dir, self.gh.clone(), self.store.clone());
                let hold = hub.hold_with(&repo, Arc::new(accounts));
                hold.subscribe_with(&GITHUB_EVENTS, Subject::Repository, self.wake.clone())
            });
            woke |= sub.reconnected();
            woke |= !sub.heard().is_empty();
        }
        woke
    }

    /// Looks at each source that is on and due, while a connected repository is on for the
    /// Inbox; keeps what they found, and their checkpoints once it is kept.
    pub async fn tick(&mut self) {
        let at = self.clock.now();
        let now = u64::try_from(at.timestamp()).unwrap_or_default();
        let today = at.date_naive().to_string();
        let loaded = (|| -> Result<_> {
            let settings = Settings::load(&self.profile)?;
            let repos = InboxRepos::load(&self.profile)?;
            let accounts = RepoAccounts::load(&self.profile.dir)?;
            let standin = StandIn::load(&self.profile.standin_path())?;
            Ok((settings, repos, accounts, standin))
        })();
        let (settings, repos, accounts, standin) = match loaded {
            Ok(loaded) => loaded,
            Err(e) => return self.error(format!("inbox: {e:#}, so it looks nowhere for now")),
        };
        let on: Vec<OnRepo> = repos
            .on(&accounts)
            .into_iter()
            .map(|(settings, account)| (settings.clone(), account.clone()))
            .collect();
        let heard = self.listen(settings.get(Source::Github).on, &on);
        if on.is_empty() {
            return;
        }
        let mut state = match State::load(&self.profile) {
            Ok(state) => state,
            Err(e) => {
                self.error(format!("inbox: {e:#}; its checkpoints start over"));
                State::default()
            }
        };
        let before = state.clone();
        if heard && state.github.next.is_some_and(|next| next > now) {
            state.github.next = Some(now);
        }
        // An event an account's poll interval (GitHub's `X-Poll-Interval`) holds back is read
        // once that interval lets it, not a whole look later.
        let held_back = heard
            .then(|| {
                (state.github.checkpoint.accounts.values())
                    .filter_map(|account| account.next)
                    .filter(|at| *at > now)
                    .min()
            })
            .flatten();
        self.said = None;
        // The owner's organization, as the profile says it now.
        let current = self
            .profile
            .reload()
            .unwrap_or_else(|_| self.profile.clone());
        let away = {
            let read = away::State::load(&away::path(&self.profile)).unwrap_or_default();
            Absence::at(standin.away, &read, at.timestamp(), &Local).away
        };
        for source in SOURCES {
            let set = settings.get(source);
            if !set.on {
                state.forget(source);
                continue;
            }
            if !state.due(source, now) {
                continue;
            }
            let ctx = Settle {
                profile: &self.profile,
                log: &self.log,
                source,
                settings: set,
                now,
                at,
                away,
            };
            match source {
                Source::Teams | Source::Mail => {
                    if self.client.is_none() {
                        match (self.connect)() {
                            Ok(client) => self.client = Some(client),
                            Err(_) => {
                                let failed = Stop::failed(Failure::Connect.describe());
                                match source {
                                    Source::Teams => ctx.settle(&mut state.teams, Err(failed)),
                                    _ => ctx.settle(&mut state.mail, Err(failed)),
                                };
                                continue;
                            }
                        }
                    }
                    let Some(client) = self.client.as_ref() else {
                        continue;
                    };
                    let failed = if source == Source::Teams {
                        let looks = &mut state.teams;
                        let mut meter =
                            Meter::new(&mut looks.calls, set.calls_per_day, &today, client.audit());
                        let places = teams::Places::of(&standin, &on);
                        let tenant = crate::standin::audience::tenant(&current);
                        let found = teams::look(
                            client,
                            &mut meter,
                            &looks.checkpoint,
                            &places,
                            tenant.as_deref(),
                            at.timestamp_millis(),
                        )
                        .await;
                        ctx.settle(looks, found)
                    } else {
                        let looks = &mut state.mail;
                        let mut meter =
                            Meter::new(&mut looks.calls, set.calls_per_day, &today, client.audit());
                        let domain = mail::domain(&current);
                        let owner = mail::owner(&current);
                        let found = mail::look(
                            client,
                            &mut meter,
                            &looks.checkpoint,
                            domain.as_deref(),
                            owner.as_deref(),
                            at.timestamp_millis(),
                        )
                        .await;
                        ctx.settle(looks, found)
                    };
                    if failed {
                        // The next look connects again.
                        self.client = None;
                    }
                }
                Source::Github | Source::AzureBoards => {
                    let tools = Tools {
                        gh: &self.gh,
                        az: &self.az,
                        store: self.store.as_ref(),
                        audit: &self.audit,
                    };
                    let looks_calls = if source == Source::Github {
                        let looks = &mut state.github;
                        let mut meter =
                            Meter::new(&mut looks.calls, set.calls_per_day, &today, None);
                        let found =
                            github::look(&tools, &mut meter, &looks.checkpoint, &on, now).await;
                        let failed = ctx.settle(looks, found);
                        if let Some(at) = held_back.filter(|_| !failed) {
                            looks.next = Some(looks.next.map_or(at, |next| next.min(at)));
                        }
                        &mut looks.calls
                    } else {
                        let looks = &mut state.azure_boards;
                        let mut meter =
                            Meter::new(&mut looks.calls, set.calls_per_day, &today, None);
                        let found = azure::look(
                            &tools,
                            &mut meter,
                            &looks.checkpoint,
                            &on,
                            at.timestamp_millis(),
                        )
                        .await;
                        ctx.settle(looks, found);
                        &mut looks.calls
                    };
                    // Then what the requests from it are about, on the same share of calls.
                    let mut meter = Meter::new(looks_calls, set.calls_per_day, &today, None);
                    let moved = elsewhere::look(
                        &tools,
                        &mut meter,
                        &self.profile,
                        &mut self.elsewhere,
                        source,
                        &on,
                        now,
                    )
                    .await;
                    match moved {
                        Ok(0) => {}
                        Ok(n) => (self.log)(&format!(
                            "inbox: {n} request{} done elsewhere",
                            if n == 1 { " was" } else { "s were" }
                        )),
                        Err(e) => {
                            let line = format!("inbox: {e:#}");
                            if self.said.as_deref() != Some(line.as_str()) {
                                (self.log)(&line);
                                self.said = Some(line);
                            }
                        }
                    }
                }
            }
        }
        if state != before {
            self.save(&state);
        }
    }

    /// Saves the checkpoints, logging why not.
    fn save(&mut self, state: &State) {
        if let Err(e) = state.save(&self.profile) {
            self.error(format!("inbox: {e:#}"));
        }
    }

    /// Logs `line`, unless it is the last error logged.
    fn error(&mut self, line: String) {
        if self.said.as_deref() != Some(line.as_str()) {
            (self.log)(&line);
            self.said = Some(line);
        }
    }
}

/// What settling a look needs: where to keep what it found, the log, the source and its
/// settings, the time, and whether the owner is away.
struct Settle<'a> {
    profile: &'a Profile,
    log: &'a Log,
    source: Source,
    settings: SourceSettings,
    now: u64,
    at: DateTime<Local>,
    away: bool,
}

impl Settle<'_> {
    /// Keeps what `found` found in the Inbox's requests, then moves `looks`'s checkpoint on
    /// and sets its next look; or, when it stopped, when it looks again. Whether it failed.
    fn settle<C>(&self, looks: &mut Looks<C>, found: Result<Look<C>, Stop>) -> bool {
        let now = self.now;
        looks.since.get_or_insert(now);
        looks.last = Some(now);
        let name = self.source.name();
        let pace = pace(self.settings.every_mins, self.away, looks.quiet(now));
        match found {
            Ok(look) => {
                for problem in &look.problems {
                    self.say(looks, format!("inbox: {name}: {problem}"));
                }
                let read = look.items.len();
                let items: Vec<Item> = look
                    .items
                    .into_iter()
                    .map(|arrived| Item::keep(self.source, arrived, now))
                    .collect();
                let kept = if items.is_empty() && look.answered.is_empty() {
                    Ok((0, 0))
                } else {
                    Requests::update(self.profile, |requests| {
                        let (mut new, mut joined) = (0, 0);
                        for item in items {
                            match requests.add(item) {
                                Added::New(_) => new += 1,
                                Added::Joined(_) => joined += 1,
                                Added::Seen(_) | Added::Deleted => {}
                            }
                        }
                        for answered in &look.answered {
                            requests.answered(self.source, &answered.conversation, answered.at);
                        }
                        Ok((new, joined))
                    })
                };
                match kept {
                    Ok((new, joined)) => {
                        looks.checkpoint = look.next;
                        looks.failures = 0;
                        if read > 0 {
                            looks.found = Some(now);
                        }
                        if look.problems.is_empty() {
                            looks.said = None;
                            looks.failed = None;
                        } else {
                            looks.failed = Some(Failing::new(&look.problems.join("; "), now, true));
                        }
                        looks.next = Some(now + pace);
                        if new + joined > 0 {
                            (self.log)(&format!(
                                "inbox: {name} gave {} and {} about requests already there",
                                count(new, "new request", "new requests"),
                                count(joined, "item", "items"),
                            ));
                        }
                        false
                    }
                    Err(e) => {
                        self.failed(
                            looks,
                            format!("couldn't keep what it found: {e:#}"),
                            0,
                            pace,
                        );
                        true
                    }
                }
            }
            Err(Stop::Budget(why)) => {
                let midnight = next_midnight(self.at);
                looks.next = Some(midnight);
                self.say(
                    looks,
                    format!("inbox: {name} stops looking until midnight: {why}"),
                );
                false
            }
            Err(Stop::Failed { why, wait }) => {
                self.failed(looks, why, wait, pace);
                true
            }
        }
    }

    /// Notes a failed look of `looks`, `why`, waiting at least `wait` seconds, and longer
    /// each time it fails again, up to [`MAX_BACKOFF_SECS`].
    fn failed<C>(&self, looks: &mut Looks<C>, why: String, wait: u64, pace: u64) {
        looks.failures = looks.failures.saturating_add(1);
        looks.failed = Some(Failing::new(&why, self.now, false));
        let backoff = pace
            .saturating_mul(1 << looks.failures.min(10))
            .min(MAX_BACKOFF_SECS)
            .max(wait);
        looks.next = Some(self.now + backoff);
        let name = self.source.name();
        self.say(
            looks,
            format!("inbox: skipped looking at {name}: {why}; it looks again later"),
        );
    }

    /// Logs `line`, unless it is the last line logged about the source.
    fn say<C>(&self, looks: &mut Looks<C>, line: String) {
        if looks.said.as_deref() != Some(line.as_str()) {
            (self.log)(&line);
            looks.said = Some(line);
        }
    }
}

/// `n` and the word for it: "1 item", "2 items".
fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Midnight after `at`, in its time zone, in seconds since the Unix epoch.
fn next_midnight(at: DateTime<Local>) -> u64 {
    let midnight = at
        .date_naive()
        .succ_opt()
        .and_then(|day| day.and_hms_opt(0, 0, 0))
        .and_then(|midnight| Local.from_local_datetime(&midnight).earliest())
        .map_or(at.timestamp() + 24 * 60 * 60, |midnight| {
            midnight.timestamp()
        });
    u64::try_from(midnight).unwrap_or_default()
}

/// Looks at the Inbox's sources for `profile`'s owner in the background while the agent runs
/// (see [`Looker`]), logging to `log`.
pub fn spawn(profile: &Profile, log: Log) {
    let mut looker = Looker::new(profile, log);
    let wake = looker.wake.clone();
    tokio::spawn(async move {
        loop {
            looker.tick().await;
            tokio::select! {
                () = tokio::time::sleep(TICK) => {}
                () = wake.notified() => {}
            }
        }
    });
}

/// The time Microsoft Graph or GitHub gives (RFC 3339), in milliseconds since the Unix epoch.
pub(super) fn millis(value: Option<&Value>) -> Option<i64> {
    let text = value?.as_str()?.trim();
    Some(DateTime::parse_from_rfc3339(text).ok()?.timestamp_millis())
}

/// Milliseconds as seconds since the Unix epoch.
pub(super) fn secs(ms: i64) -> u64 {
    u64::try_from(ms / 1000).unwrap_or_default()
}

/// The text at `key` of `value`, trimmed; empty when there is none.
pub(super) fn text_of<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).map_or("", str::trim)
}
