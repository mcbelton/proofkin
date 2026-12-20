//! The Inbox's daily digest (#2192): each morning, what waits for the owner in their Inbox, sent
//! to them through the profile's sign-off notice setting (see [`crate::workiq::notice`]).
//!
//! While the agent runs and a connected repository is on for the Inbox, the [`Watcher`] looks
//! once a minute. From [`HOUR`] o'clock in the owner's time zone, once a day, it builds the
//! digest from the Inbox's requests alone, without the model: the requests that wait for the
//! owner, each with what triage said of it, where it was asked and the link there; and how many
//! came since the last digest, how many of those are for their information, and how many
//! aren't triaged yet. A day with nothing waiting and nothing new sends none.
//!
//! By mail it goes in full to the owner's own address; in the chosen Teams chat, which may have
//! other members, it holds only the counts and a pointer to the web UI. Without a notice
//! setting, it is in the web UI and `proofkin inbox digest` only. What it holds came from
//! other people: each piece is cleaned as a notice is (see [`clean_to`]), and links are https
//! only. Nothing in it acts: it tells the owner what waits for them.
//!
//! A digest is noted as sent before it is sent, so an interrupted send is shown, not sent
//! again. The send is one Work IQ call, audited with purpose `inbox`, on the stand-in's own
//! daily budget. [`FILE`] keeps only the setting, times, counts and the delivery result. The
//! owner turns the digest off with `proofkin inbox digest --daily off`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use chrono::{DateTime, Local, TimeZone, Timelike};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::view::{headline, safe_link};
use super::{InboxRepos, Requests, State, Verdict};
use crate::profile::{Profile, WorkIqNotices};
use crate::redact::redact;
use crate::repo_account::RepoAccounts;
use crate::runs::one_line;
use crate::standin::away::{self, Connect, Failure, Log};
use crate::workiq::audit::{Clock, SystemClock};
use crate::workiq::client::WorkIqError;
use crate::workiq::notice::{self, Notifier, clean_to};

pub use crate::standin::digest::Delivery;

/// The digest's file in the Inbox's folder.
pub const FILE: &str = "digest.json";
/// The hour of the day, in the owner's time zone, from which the day's digest goes.
pub const HOUR: u32 = 8;
/// The most waiting requests a digest lists; it counts the rest.
pub const MAX_LISTED: usize = 20;
/// How often the watcher looks whether the day's digest is due.
const LOOK_EVERY: Duration = Duration::from_secs(60);
const DAY_SECS: u64 = 24 * 60 * 60;
/// The most characters of a headline, a kind, a repository or a place a digest holds.
const PIECE_CHARS: usize = 200;

/// What [`FILE`] keeps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DigestState {
    /// Whether the digest goes each morning: on unless the owner turned it off.
    #[serde(default = "on")]
    pub daily: bool,
    /// The day, in the owner's time zone (`YYYY-MM-DD`), whose digest was last due.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day: Option<String>,
    /// The last digest made, and where it went.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<Sent>,
}

fn on() -> bool {
    true
}

impl Default for DigestState {
    fn default() -> Self {
        Self {
            daily: true,
            day: None,
            last: None,
        }
    }
}

/// A digest the watcher made: when, how many requests waited, and where it went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sent {
    /// When, in seconds since the Unix epoch.
    pub at: u64,
    /// How many requests waited for the owner.
    pub waiting: usize,
    pub delivery: Delivery,
}

impl Sent {
    pub fn to_json(&self) -> Value {
        json!({
            "at_ms": self.at.saturating_mul(1000),
            "waiting": self.waiting,
            "delivery": self.delivery,
            "line": self.delivery.describe(),
        })
    }
}

impl DigestState {
    /// Where `profile` keeps it.
    pub fn path(profile: &Profile) -> PathBuf {
        profile.inbox_dir().join(FILE)
    }

    /// `profile`'s: the defaults when it has none yet.
    pub fn load(profile: &Profile) -> Result<Self> {
        super::read(&Self::path(profile))
    }

    /// Changes `profile`'s with `change` under its lock, and writes it, owner-only, when it
    /// changed.
    pub fn update<T>(profile: &Profile, change: impl FnOnce(&mut Self) -> T) -> Result<T> {
        let path = Self::path(profile);
        let _lock = super::lock(&path)?;
        let mut state: Self = super::read(&path)?;
        let before = state.clone();
        let result = change(&mut state);
        if state != before {
            super::write(&path, &state)?;
        }
        Ok(result)
    }

    /// Since when the next digest counts what came: the last one, or else a day before `now`.
    fn since(&self, now: u64) -> u64 {
        self.last
            .as_ref()
            .map_or(now.saturating_sub(DAY_SECS), |last| last.at)
    }
}

/// Turns `profile`'s daily digest on or off.
pub fn set_daily(profile: &Profile, daily: bool) -> Result<()> {
    DigestState::update(profile, |state| state.daily = daily)
}

/// A request that waits for the owner, as a digest lists it, cleaned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiting {
    pub id: String,
    pub headline: String,
    pub kind: Option<String>,
    pub repo: Option<String>,
    /// Where it was last asked: the source's name and the place there.
    pub source: String,
    pub place: String,
    /// The link there, if it is an https URL.
    pub link: Option<String>,
    /// When it was last asked, in seconds since the Unix epoch.
    pub at: u64,
}

/// What the Inbox holds for the owner at a time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Digest {
    /// When it was made, and since when it counts what came, in seconds since the Unix epoch.
    pub at: u64,
    pub since: u64,
    /// Whether `since` is the last digest's time, not a day before `at`.
    pub since_last: bool,
    /// The requests that wait for the owner, but those snoozed (#2621), asked last first, at
    /// most [`MAX_LISTED`].
    pub waiting: Vec<Waiting>,
    /// How many wait in all.
    pub waiting_count: usize,
    /// The requests not ignored that something came to since `since`.
    pub arrived: usize,
    /// Of those, the ones triaged as for the owner's information.
    pub fyi: usize,
    /// The requests not triaged yet.
    pub untriaged: usize,
}

fn piece(text: &str) -> String {
    clean_to(text, PIECE_CHARS)
}

impl Digest {
    /// The digest of `requests` at `now`, counting what came since `since`.
    pub fn build(requests: &Requests, since: u64, since_last: bool, now: u64) -> Self {
        let mut waiting: Vec<Waiting> = Vec::new();
        let (mut arrived, mut fyi, mut untriaged) = (0, 0, 0);
        for request in &requests.requests {
            if request.put_away() {
                continue;
            }
            let came = request.items.iter().any(|item| item.seen > since);
            if came {
                arrived += 1;
                let for_info = request.state == State::Triaged
                    && request
                        .triage
                        .as_ref()
                        .is_some_and(|t| t.verdict == Verdict::Fyi);
                fyi += usize::from(for_info);
            }
            if request.state == State::New {
                untriaged += 1;
            }
            if request.state != State::Waiting || request.snoozed_at(now).is_some() {
                continue;
            }
            let place = request.places().into_iter().max_by_key(|place| place.at);
            let triage = request.triage.as_ref();
            waiting.push(Waiting {
                id: request.id.clone(),
                headline: headline(request),
                kind: triage.and_then(|t| t.kind.as_deref()).map(piece),
                repo: triage.and_then(|t| t.repo.as_deref()).map(piece),
                source: place
                    .as_ref()
                    .map(|p| p.source.name().to_owned())
                    .unwrap_or_default(),
                place: place
                    .as_ref()
                    .map(|p| piece(&p.shown()))
                    .unwrap_or_default(),
                link: super::view::link(request).map(str::to_owned),
                at: request.last_asked(),
            });
        }
        waiting.sort_by_key(|w| std::cmp::Reverse(w.at));
        let waiting_count = waiting.len();
        waiting.truncate(MAX_LISTED);
        Self {
            at: now,
            since,
            since_last,
            waiting,
            waiting_count,
            arrived,
            fyi,
            untriaged,
        }
    }

    /// Whether it holds nothing to tell: nothing waits, and nothing came.
    pub fn is_empty(&self) -> bool {
        self.waiting_count == 0 && self.arrived == 0
    }

    /// Its counts, in a line.
    pub fn summary(&self) -> String {
        let waits = match self.waiting_count {
            0 => "nothing waits for you".to_owned(),
            1 => "1 request waits for you".to_owned(),
            n => format!("{n} requests wait for you"),
        };
        let since = if self.since_last {
            "since the last digest"
        } else {
            "in the last day"
        };
        let mut text = format!("{waits}; {} came {since}", plural(self.arrived, "request"));
        if self.fyi > 0 {
            text.push_str(&format!(", {} of them for your information", self.fyi));
        }
        if self.untriaged > 0 {
            text.push_str(&format!(
                "; {} not triaged yet",
                plural(self.untriaged, "request")
            ));
        }
        text
    }

    /// The subject of its mail.
    pub fn subject(&self) -> String {
        match self.waiting_count {
            0 => "Proofkin Inbox: nothing waits for you".to_owned(),
            1 => "Proofkin Inbox: 1 request waits for you".to_owned(),
            n => format!("Proofkin Inbox: {n} requests wait for you"),
        }
    }

    /// It in full, as its mail and `proofkin inbox digest` show it, times in `tz`.
    pub fn describe<Tz: TimeZone>(&self, profile: &str, tz: &Tz) -> String
    where
        Tz::Offset: std::fmt::Display,
    {
        let mut text = format!(
            "Your Proofkin Inbox (profile {profile}), {}: {}.\n",
            when(self.at, tz),
            self.summary()
        );
        if !self.waiting.is_empty() {
            text.push_str("\nWaiting for you:\n");
            for waiting in &self.waiting {
                let mut about = Vec::new();
                about.extend(waiting.kind.clone());
                about.extend(waiting.repo.clone());
                let about = if about.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", about.join(", "))
                };
                text.push_str(&format!(
                    "- {}: {}{about}\n  asked in {}: {}, {}\n",
                    waiting.id,
                    waiting.headline,
                    waiting.source,
                    waiting.place,
                    when(waiting.at, tz)
                ));
                if let Some(link) = &waiting.link {
                    text.push_str(&format!("  {link}\n"));
                }
            }
            let more = self.waiting_count.saturating_sub(self.waiting.len());
            if more > 0 {
                text.push_str(&format!("…and {more} more.\n"));
            }
        }
        text.push_str(&format!(
            "\nNothing acts on these until you do. See them in Proofkin's web UI (the Inbox) or \
             with: proofkin inbox list --profile {profile}\nTurn this digest off with: proofkin \
             inbox digest --daily off --profile {profile}\n"
        ));
        text
    }

    /// Only its counts and where the details are, as it goes to a Teams chat, which may have
    /// other members.
    pub fn teams_text(&self, profile: &str) -> String {
        format!(
            "Your Proofkin Inbox (profile {profile}): {}. The details are only in Proofkin's web \
             UI (the Inbox) and with: proofkin inbox list --profile {profile}",
            self.summary()
        )
    }

    pub fn to_json(&self) -> Value {
        let waiting: Vec<Value> = self
            .waiting
            .iter()
            .map(|w| {
                json!({
                    "id": w.id,
                    "headline": w.headline,
                    "kind": w.kind,
                    "repo": w.repo,
                    "source_name": w.source,
                    "where": w.place,
                    "link": w.link.as_deref().and_then(safe_link),
                    "asked_ms": w.at.saturating_mul(1000),
                })
            })
            .collect();
        json!({
            "at_ms": self.at.saturating_mul(1000),
            "since_ms": self.since.saturating_mul(1000),
            "since_last": self.since_last,
            "waiting": waiting,
            "waiting_count": self.waiting_count,
            "arrived": self.arrived,
            "fyi": self.fyi,
            "untriaged": self.untriaged,
            "summary": self.summary(),
            "subject": self.subject(),
        })
    }
}

/// `n` and the noun: "1 request", "3 requests".
fn plural(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

/// `at`, in seconds since the Unix epoch, as a local time in `tz`.
fn when<Tz: TimeZone>(at: u64, tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    i64::try_from(at)
        .ok()
        .and_then(|at| DateTime::from_timestamp(at, 0))
        .map(|time| time.with_timezone(tz).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

/// `profile`'s digest as it would be now (see [`Digest::build`]), and its saved state.
pub fn now(profile: &Profile) -> Result<(Digest, DigestState)> {
    let state = DigestState::load(profile)?;
    let requests = Requests::load(profile)?;
    let now = crate::runs::unix_now();
    let digest = Digest::build(&requests, state.since(now), state.last.is_some(), now);
    Ok((digest, state))
}

/// Whether `profile`'s Inbox is on: a repository it has connected is on for it.
fn inbox_on(profile: &Profile) -> Result<bool> {
    let repos = InboxRepos::load(profile)?;
    let accounts = RepoAccounts::load(&profile.dir)?;
    Ok(!repos.on(&accounts).is_empty())
}

/// Where the digest goes and the last one went, in a line, as `proofkin inbox digest` says it.
pub fn describe_setting(profile: &Profile, state: &DigestState) -> String {
    let setting = notice::Setting::of(profile);
    let goes = match &setting.to {
        None => "is in the web UI and proofkin inbox digest only, as no sign-off notices are \
                 set (proofkin workiq notices mail|teams)"
            .to_owned(),
        Some(WorkIqNotices::Mail) => format!(
            "goes by mail to {}, in full",
            setting
                .address
                .as_deref()
                .unwrap_or("your account's address")
        ),
        Some(WorkIqNotices::Teams { chat }) => {
            format!("goes to Teams chat {chat}, with only the counts")
        }
    };
    let mut text = if state.daily {
        format!(
            "daily: each morning from {HOUR}:00, when something waits or came, the Inbox's \
             digest {goes}; turn it off with: proofkin inbox digest --daily off --profile {}",
            profile.name
        )
    } else {
        format!(
            "off: no daily digest is made; turn it on with: proofkin inbox digest --daily on \
             --profile {}",
            profile.name
        )
    };
    if let Some(last) = &state.last {
        text.push_str(&format!(
            "; the last, {}, {}",
            when(last.at, &Local),
            last.delivery.describe()
        ));
    }
    text
}

/// Sends the Inbox's daily digest while the agent runs (see the module's documentation).
pub struct Watcher<Tz: TimeZone> {
    profile: Profile,
    connect: Connect,
    clock: Arc<dyn Clock>,
    tz: Tz,
    log: Log,
}

impl<Tz: TimeZone> Watcher<Tz>
where
    Tz::Offset: std::fmt::Display,
{
    /// A watcher for `profile` that connects to Work IQ with `connect`, goes by `clock`, shows
    /// times in `tz` and logs to `log`.
    pub fn new(
        profile: &Profile,
        connect: Connect,
        clock: Arc<dyn Clock>,
        tz: Tz,
        log: Log,
    ) -> Self {
        Self {
            profile: profile.clone(),
            connect,
            clock,
            tz,
            log,
        }
    }

    /// Sends the day's digest when it is due: the Inbox is on and the digest too, it is
    /// [`HOUR`] o'clock or later and today's wasn't made yet, and something waits or came.
    pub async fn tick(&mut self) {
        let Ok(profile) = self.profile.reload() else {
            return;
        };
        if profile.config.owner.is_some() || !inbox_on(&profile).unwrap_or(false) {
            return;
        }
        let (now, day) = {
            let local = self.clock.now().with_timezone(&self.tz);
            if local.hour() < HOUR {
                return;
            }
            let now = u64::try_from(local.timestamp()).unwrap_or_default();
            (now, local.date_naive().to_string())
        };
        let state = match DigestState::load(&profile) {
            Ok(state) => state,
            Err(e) => {
                (self.log)(&format!("inbox: couldn't read the digest's state: {e:#}"));
                return;
            }
        };
        if !state.daily || state.day.as_deref() == Some(day.as_str()) {
            return;
        }
        let requests = match Requests::load(&profile) {
            Ok(requests) => requests,
            Err(e) => {
                (self.log)(&format!("inbox: couldn't read the requests: {e:#}"));
                return;
            }
        };
        let digest = Digest::build(&requests, state.since(now), state.last.is_some(), now);
        let due = !digest.is_empty();
        // Noted before it is sent, so an interruption can't send it twice.
        let noted = DigestState::update(&profile, |state| {
            state.day = Some(day);
            if due {
                state.last = Some(Sent {
                    at: now,
                    waiting: digest.waiting_count,
                    delivery: Delivery::Failed {
                        why: "interrupted before delivery was confirmed".to_owned(),
                    },
                });
            }
        });
        if let Err(e) = noted {
            (self.log)(&format!("inbox: couldn't save the digest's state: {e:#}"));
            return;
        }
        if !due {
            return;
        }
        let delivery = self.send(&profile, &digest).await;
        (self.log)(&format!(
            "inbox: the daily digest ({}) {}",
            digest.summary(),
            delivery.describe()
        ));
        let saved = DigestState::update(&profile, |state| {
            if let Some(last) = state.last.as_mut().filter(|last| last.at == now) {
                last.delivery = delivery;
            }
        });
        if let Err(e) = saved {
            (self.log)(&format!(
                "inbox: couldn't save the digest's delivery result: {e:#}"
            ));
        }
    }

    /// Sends `digest` where `profile`'s notice setting says: in full by mail, only the counts
    /// in Teams; none without a setting.
    async fn send(&self, profile: &Profile, digest: &Digest) -> Delivery {
        if notice::Setting::of(profile).to.is_none() {
            return Delivery::WebOnly;
        }
        let client = match (self.connect)() {
            Ok(client) => Arc::new(client),
            Err(_) => {
                return Delivery::Failed {
                    why: Failure::Connect.describe(),
                };
            }
        };
        let Some(notifier) = Notifier::with_client(profile, client) else {
            return Delivery::WebOnly;
        };
        let sent = notifier
            .send_inbox_digest(
                &digest.subject(),
                &digest.describe(&profile.name, &self.tz),
                &digest.teams_text(&profile.name),
            )
            .await;
        match sent {
            Ok(()) => match notifier.setting() {
                WorkIqNotices::Mail => Delivery::Mail,
                WorkIqNotices::Teams { .. } => Delivery::Teams,
            },
            Err(e) => Delivery::Failed { why: why_of(&e) },
        }
    }
}

/// Why sending failed, without what Work IQ said: from a Work IQ error, only its class;
/// Proofkin's own errors, on one line, redacted.
fn why_of(error: &anyhow::Error) -> String {
    if error.downcast_ref::<WorkIqError>().is_some() {
        Failure::of(error).describe()
    } else {
        redact(&one_line(&format!("{error:#}"))).0
    }
}

/// Sends `profile`'s daily Inbox digest in the background while the agent runs (see
/// [`Watcher`]), by the machine's clock and in its time zone, logging to `log`. Each
/// connection to Work IQ uses the profile as saved then, and records its call in the
/// profile's audit file.
pub fn spawn(profile: &Profile, log: Log) {
    let connect = away::connect(profile);
    let mut watcher = Watcher::new(profile, connect, Arc::new(SystemClock), Local, log);
    tokio::spawn(async move {
        loop {
            watcher.tick().await;
            tokio::time::sleep(LOOK_EVERY).await;
        }
    });
}

#[cfg(test)]
mod tests;
