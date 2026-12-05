//! Away detection from the owner's Outlook automatic replies, for `away auto` (see
//! docs/stand-in.md).
//!
//! While the stand-in is on with `away auto`, the agent reads `/me/mailboxSettings` through
//! Work IQ when it starts and every 15 minutes (see [`Watcher`]), on the stand-in's own daily
//! Work IQ budget. The owner is away while the automatic replies are on: always
//! (`alwaysEnabled`), or `scheduled` with now within their schedule. Only their status and the
//! schedule's start and end are kept, in [`FILE`]. Work IQ sends the reply texts too: they are
//! never kept or logged, and neither is Work IQ's answer or the text of an error, which could
//! quote them. After a failed read, the last state read holds for up to an hour after that
//! read ([`HOLD_SECS`]); then the owner counts as not away. `away on` and `away off` override
//! the automatic replies.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::{DateTime, Datelike, Local, NaiveDateTime, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Away, Decision, Inactive, Judgment, Owner, Posted, Question, StandIn};
use crate::knowledge::KnowledgeBase;
use crate::llm::Executor;
use crate::profile::Profile;
use crate::workiq::audit::{Audit, CallContext, Clock, Purpose, SystemClock};
use crate::workiq::client::{Class, Client, ToolResult, WorkIqError, WorkIqErrorKind};
use crate::workiq::document::number;

/// The file in the profile's folder that keeps what was last read of the automatic replies,
/// and since when reading them fails, if it does.
pub const FILE: &str = "standin-away.json";
/// What the stand-in reads, with Work IQ's `fetch`.
pub const MAILBOX_SETTINGS: &str = "/me/mailboxSettings";
/// How often the automatic replies are read: every 15 minutes.
pub const READ_EVERY_SECS: i64 = 15 * 60;
/// How long what was read holds, from that read, when the reads after it fail: an hour.
pub const HOLD_SECS: i64 = 60 * 60;
/// How often the watcher looks whether a read is due, or the stand-in's settings changed.
const LOOK_EVERY: Duration = Duration::from_secs(60);
/// How times are shown, in the owner's time zone.
const TIME: &str = "%a %Y-%m-%d %H:%M";
/// When the automatic replies are read, for `proofkin standin show`.
const READS: &str = "the agent reads them every 15 minutes while the stand-in is on";
/// What the watcher logs when no read succeeded in the last hour and none failed.
const UNREAD: &str =
    "your Outlook automatic replies weren't read in the last hour, so you count as not away";

/// Where `profile` keeps what was read of its owner's automatic replies.
pub fn path(profile: &Profile) -> PathBuf {
    profile.dir.join(FILE)
}

/// The owner's Outlook automatic replies, as far as the stand-in keeps them: their status and,
/// when scheduled, the schedule's start and end, in seconds since the Unix epoch. Never their
/// texts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum Replies {
    /// Off.
    Disabled,
    /// On until the owner turns them off.
    AlwaysEnabled,
    /// On from `start` until `end`.
    Scheduled { start: i64, end: i64 },
}

impl Replies {
    /// Whether they are on at `now`: always, or within their schedule.
    pub fn on_at(self, now: i64) -> bool {
        match self {
            Self::Disabled => false,
            Self::AlwaysEnabled => true,
            Self::Scheduled { start, end } => start <= now && now < end,
        }
    }

    /// What they mean at `now`, after "your Outlook automatic replies", with times in `tz`.
    fn meaning<Tz: TimeZone>(self, now: i64, tz: &Tz) -> String {
        match self {
            Self::Disabled => "are off, so you are not away".to_owned(),
            Self::AlwaysEnabled => "are on, so you are away".to_owned(),
            Self::Scheduled { start, end } if now < start => format!(
                "are scheduled from {} to {}, so you are not away yet",
                time_in(start, tz),
                time_in(end, tz)
            ),
            Self::Scheduled { end, .. } if now < end => format!(
                "are on until {}, so you are away until then",
                time_in(end, tz)
            ),
            Self::Scheduled { end, .. } => {
                format!("ended {}, so you are not away", time_in(end, tz))
            }
        }
    }
}

/// Why reading the automatic replies failed, without what Work IQ said, which could quote
/// them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Failure {
    /// Proofkin couldn't connect to Work IQ for the profile.
    Connect,
    /// Work IQ needs the owner to sign in again.
    SignIn,
    /// Work IQ needs an admin's consent.
    Consent,
    /// A policy denies the call.
    Policy,
    /// Work IQ's billing stops the call.
    Billing,
    /// Work IQ is throttling calls.
    Throttled,
    /// The stand-in's daily Work IQ budget is used up.
    Budget,
    /// Work IQ couldn't be reached, or kept failing for a moment.
    Unreachable,
    /// Work IQ, or Microsoft Graph behind it, answered this status.
    Status(u16),
    /// The answer has no status and schedule Proofkin can read.
    Unreadable,
    /// The call failed some other way.
    Failed,
}

impl Failure {
    /// The failure of `error`, from its class and kind only.
    pub(super) fn of(error: &anyhow::Error) -> Self {
        let Some(failure) = error.downcast_ref::<WorkIqError>() else {
            return Self::Failed;
        };
        match (&failure.class, &failure.kind) {
            (Class::SignInAgain, _) => Self::SignIn,
            (Class::Consent, _) => Self::Consent,
            (Class::DeniedByPolicy, _) => Self::Policy,
            (Class::Billing, _) => Self::Billing,
            (Class::Throttled(_), _) => Self::Throttled,
            (Class::OverBudget, _) => Self::Budget,
            (Class::Transient, _) => Self::Unreachable,
            (_, WorkIqErrorKind::Http(status) | WorkIqErrorKind::ToolStatus(status)) => {
                Self::Status(*status)
            }
            _ => Self::Failed,
        }
    }

    /// The failure in words.
    pub fn describe(self) -> String {
        let text = match self {
            Self::Connect => {
                "Proofkin can't use Work IQ for this profile; proofkin workiq doctor says why"
            }
            Self::SignIn => "Work IQ needs you to sign in again",
            Self::Consent => "Work IQ needs an admin's consent",
            Self::Policy => "a policy denies the call",
            Self::Billing => "Work IQ's billing stops the call",
            Self::Throttled => "Work IQ is throttling calls",
            Self::Budget => "the stand-in's daily Work IQ budget is used up",
            Self::Unreachable => "Work IQ couldn't be reached",
            Self::Status(status) => return format!("Work IQ answered {status}"),
            Self::Unreadable => {
                "Proofkin couldn't read the status and schedule in Work IQ's answer"
            }
            Self::Failed => "the Work IQ call failed",
        };
        text.to_owned()
    }
}

/// The automatic replies in Work IQ's answer to a `fetch` of [`MAILBOX_SETTINGS`]: only their
/// status and schedule. A failed status, or an answer without a status and schedule Proofkin
/// can read, is a [`Failure`]. The schedule's times must be in UTC, as Microsoft Graph gives
/// them, or carry their offset.
fn parse(result: &ToolResult) -> Result<Replies, Failure> {
    let (answer, _) = result.answer_with_status();
    let entity = answer.pointer("/results/0").ok_or(Failure::Unreadable)?;
    let status = number(entity.get("statusCode")).ok_or(Failure::Unreadable)?;
    if status != 200 {
        return Err(Failure::Status(u16::try_from(status).unwrap_or(u16::MAX)));
    }
    let setting = entity
        .pointer("/data/automaticRepliesSetting")
        .ok_or(Failure::Unreadable)?;
    let time = |key: &str| {
        setting
            .get(key)
            .and_then(utc_seconds)
            .ok_or(Failure::Unreadable)
    };
    match setting.get("status").and_then(Value::as_str) {
        Some("disabled") => Ok(Replies::Disabled),
        Some("alwaysEnabled") => Ok(Replies::AlwaysEnabled),
        Some("scheduled") => Ok(Replies::Scheduled {
            start: time("scheduledStartDateTime")?,
            end: time("scheduledEndDateTime")?,
        }),
        _ => Err(Failure::Unreadable),
    }
}

/// A Microsoft Graph `dateTimeTimeZone` in seconds since the Unix epoch: a time with its
/// offset, or one in UTC.
fn utc_seconds(value: &Value) -> Option<i64> {
    let text = value.get("dateTime")?.as_str()?.trim();
    if let Ok(time) = DateTime::parse_from_rfc3339(text) {
        return Some(time.timestamp());
    }
    let zone = value["timeZone"].as_str().unwrap_or_default().trim();
    if !matches!(zone.to_ascii_lowercase().as_str(), "" | "utc" | "etc/utc") {
        return None;
    }
    let time = NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f").ok()?;
    Some(time.and_utc().timestamp())
}

/// What was last read of the automatic replies, and since when reading them fails, if it does,
/// as [`FILE`] keeps it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    /// The last read that succeeded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read: Option<LastRead>,
    /// The reads failing since then, if they do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failing: Option<Failing>,
}

/// A read of the automatic replies that succeeded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastRead {
    /// When, in seconds since the Unix epoch.
    pub at: i64,
    /// What it read.
    pub replies: Replies,
}

/// Reads of the automatic replies failing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failing {
    /// When the first of them failed, in seconds since the Unix epoch.
    pub since: i64,
    /// Why the last of them failed.
    pub why: Failure,
}

/// What the reads leave known at a time.
enum Known {
    /// The last read that succeeded is less than an hour old, so it holds, even if the reads
    /// after it failed.
    Holds(LastRead, Option<Failing>),
    /// No read succeeded in the last hour: the owner counts as not away.
    Lapsed(Option<LastRead>, Option<Failing>),
}

impl State {
    /// The state at `path`, or nothing read yet when there is no file.
    pub fn load(path: &Path) -> Result<Self> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    /// Writes the state to `path` atomically, readable by the owner only.
    pub fn save(&self, path: &Path) -> Result<()> {
        let mut text = serde_json::to_string_pretty(self)?;
        text.push('\n');
        crate::store::write_atomic_private(path, text.as_bytes())
    }

    /// Records a read at `now`: what it read, or why it failed.
    pub fn record(&mut self, now: i64, read: Result<Replies, Failure>) {
        match read {
            Ok(replies) => {
                self.read = Some(LastRead { at: now, replies });
                self.failing = None;
            }
            Err(why) => {
                let since = self.failing.map_or(now, |failing| failing.since);
                self.failing = Some(Failing { since, why });
            }
        }
    }

    fn known(&self, now: i64) -> Known {
        match self.read {
            Some(read) if now - read.at < HOLD_SECS => Known::Holds(read, self.failing),
            read => Known::Lapsed(read, self.failing),
        }
    }
}

/// Whether the owner counts as away, until when, and why, as `proofkin standin show` says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Absence {
    /// Whether the owner counts as away.
    pub away: bool,
    /// The day the absence ends, in the owner's time zone ("Dec 16", or "Jan 4, 2027" in
    /// another year), when it is known: only the automatic replies' schedule gives one.
    pub until: Option<String>,
    /// The away setting and what it gives, in words.
    pub shown: String,
}

impl Absence {
    /// The absence `setting` gives at `now`, with times in `tz`: `on` and `off` say it
    /// themselves; `auto` follows the automatic replies in `state`, for up to an hour after
    /// their last read (see [`HOLD_SECS`]).
    pub fn at<Tz: TimeZone>(setting: Away, state: &State, now: i64, tz: &Tz) -> Self {
        if setting != Away::Auto {
            return Self {
                away: setting.is_away(),
                until: None,
                shown: setting.describe().to_owned(),
            };
        }
        let auto = Away::Auto.describe();
        let not_away = |shown: String| Self {
            away: false,
            until: None,
            shown,
        };
        match state.known(now) {
            Known::Holds(read, failing) => {
                let replies = read.replies;
                let away = replies.on_at(now);
                let until = match replies {
                    Replies::Scheduled { end, .. } if away => day_in(end, now, tz),
                    _ => None,
                };
                let failed = failing
                    .map(|failing| {
                        format!(
                            "; reading them has failed since {}: {}; this holds until {}",
                            time_in(failing.since, tz),
                            failing.why.describe(),
                            time_in(read.at + HOLD_SECS, tz)
                        )
                    })
                    .unwrap_or_default();
                let shown = format!(
                    "{auto}, which {} (read {}{failed})",
                    replies.meaning(now, tz),
                    time_in(read.at, tz)
                );
                Self { away, until, shown }
            }
            Known::Lapsed(_, Some(failing)) => not_away(format!(
                "{auto}, but reading them has failed since {} ({}), and no read succeeded in the \
                 last hour, so you count as not away",
                time_in(failing.since, tz),
                failing.why.describe()
            )),
            Known::Lapsed(Some(read), None) => not_away(format!(
                "{auto}, but they were last read {}, over an hour ago, so you count as not away \
                 ({READS})",
                time_in(read.at, tz)
            )),
            Known::Lapsed(None, None) => not_away(format!(
                "{auto}, which haven't been read yet, so you count as not away ({READS})"
            )),
        }
    }

    /// The absence `setting` gives now for `profile`'s owner, in the machine's time zone, from
    /// what the agent last read of the automatic replies (see [`Watcher`]).
    pub fn now(setting: Away, profile: &Profile) -> Self {
        let now = Local::now().timestamp();
        if setting != Away::Auto {
            return Self::at(setting, &State::default(), now, &Local);
        }
        match State::load(&path(profile)) {
            Ok(state) => Self::at(setting, &state, now, &Local),
            Err(e) => Self {
                away: false,
                until: None,
                shown: format!(
                    "{}, but {e:#}, so you count as not away",
                    Away::Auto.describe()
                ),
            },
        }
    }
}

/// `unix`, in seconds since the Unix epoch, as a time in `tz`.
pub(super) fn local<Tz: TimeZone>(unix: i64, tz: &Tz) -> Option<NaiveDateTime> {
    Some(
        DateTime::from_timestamp(unix, 0)?
            .with_timezone(tz)
            .naive_local(),
    )
}

/// `unix` as a day and time in `tz`: "Wed 2026-12-16 18:00".
pub(super) fn time_in<Tz: TimeZone>(unix: i64, tz: &Tz) -> String {
    match local(unix, tz) {
        Some(time) => time.format(TIME).to_string(),
        None => unix.to_string(),
    }
}

/// `unix` as a day in `tz`, for the take-a-message reply: "Dec 16", with the year when it
/// isn't the year of `now` ("Jan 4, 2027").
fn day_in<Tz: TimeZone>(unix: i64, now: i64, tz: &Tz) -> Option<String> {
    let day = local(unix, tz)?;
    let this_year = local(now, tz).map(|today| today.year());
    let format = if this_year == Some(day.year()) {
        "%b %-d"
    } else {
        "%b %-d, %Y"
    };
    Some(day.format(format).to_string())
}

impl StandIn {
    /// This configuration with the owner away or not, as `absence` says.
    fn as_in(&self, absence: &Absence) -> Self {
        let away = if absence.away { Away::On } else { Away::Off };
        Self {
            away,
            ..self.clone()
        }
    }

    /// Why the stand-in would not answer (see [`StandIn::inactive`]), with the owner away or
    /// not as `absence` says.
    pub fn inactive_when(&self, absence: &Absence) -> Vec<Inactive> {
        self.as_in(absence).inactive()
    }

    /// Whether the stand-in would answer now, and if not, why (see [`StandIn::activity`]),
    /// with the owner away or not as [`Absence::now`] says for `profile`.
    pub fn activity_in(&self, profile: &Profile) -> String {
        self.as_in(&Absence::now(self.away, profile)).activity()
    }

    /// The fixed answer rules (see [`StandIn::judge`]), with the owner away or not as
    /// `absence` says, and the end of the absence, when it is known, in the take-a-message
    /// reply (see [`StandIn::dated`]).
    pub fn judge_when(
        &self,
        owner: &Owner,
        question: &Question,
        posted: &[Posted],
        kb: &KnowledgeBase,
        absence: &Absence,
    ) -> Judgment {
        let judgment = self.as_in(absence).judge(owner, question, posted, kb);
        self.dated(owner, judgment, absence)
    }

    /// `judgment`, for an owner `owner`, with the end of the absence, when `absence` knows it,
    /// in its take-a-message reply: "*owner* is out until Dec 16. …". The fixed rules and the
    /// model leave the date out (see [`StandIn::judge`] and [`StandIn::respond`]); any other
    /// judgment stays as it is.
    pub fn dated(&self, owner: &Owner, mut judgment: Judgment, absence: &Absence) -> Judgment {
        if judgment.decision == Decision::TakeMessage {
            let until = absence.until.as_deref();
            judgment.reply = Some(self.take_message_reply(&owner.name, until));
        }
        judgment
    }

    /// Decides `question`, for an owner `owner`, as the stand-in decides every question it is
    /// asked (see docs/stand-in.md, "A question arrives"), with the owner away or not as
    /// `absence` says: the fixed rules (see [`StandIn::judge_when`]), counting the replies in
    /// `posted` toward the limits; then, for an answer candidate, the model (see
    /// [`StandIn::respond`]), run by `running` when it runs the stand-in's provider, or else
    /// started with the Node bridge `bridge` (see [`StandIn::respond_with_model`]); and a
    /// take-a-message reply has the end of the absence when it is known (see
    /// [`StandIn::dated`]). Logs and posts nothing.
    #[allow(clippy::too_many_arguments)]
    pub async fn decide_when(
        &self,
        profile: &Profile,
        owner: &Owner,
        question: &Question,
        posted: &[Posted],
        absence: &Absence,
        running: Option<&dyn Executor>,
        bridge: PathBuf,
    ) -> Judgment {
        let judged = self.judge_when(owner, question, posted, &profile.knowledge(), absence);
        if judged.decision != Decision::AnswerCandidate {
            return judged;
        }
        // What answers for the stand-in, as for every other question: a stand-in agent
        // release's instructions and model, or the built-in instructions on the profile's
        // model (see [`StandIn::answerer`]).
        let judged = match (running, self.answerer(profile).ok()) {
            (Some(executor), Some(answerer))
                if executor.providers().contains(&answerer.provider) =>
            {
                let asking = answerer.asking(executor);
                self.respond(profile, owner, question, judged, &asking)
                    .await
            }
            _ => {
                self.respond_with_model(profile, owner, question, judged, bridge)
                    .await
            }
        };
        self.dated(owner, judged, absence)
    }
}

/// Makes the Work IQ client the watcher reads with.
pub type Connect = Box<dyn Fn() -> Result<Client> + Send + Sync>;
/// Where the watcher logs, a line at a time.
pub type Log = Arc<dyn Fn(&str) + Send + Sync>;

/// Reads the owner's automatic replies while the stand-in is on with `away auto`: at once
/// (when the agent starts, the stand-in is turned on, or `away` is set to `auto`), then every
/// [`READ_EVERY_SECS`], keeping what it read in [`FILE`] and logging each change of state. It
/// keeps its Work IQ client while reads succeed; after a failure, the next read connects again.
pub struct Watcher<Tz: TimeZone> {
    standin_path: PathBuf,
    state_path: PathBuf,
    connect: Connect,
    clock: Arc<dyn Clock>,
    tz: Tz,
    log: Log,
    state: State,
    client: Option<Client>,
    /// When it last read, whether that succeeded or not.
    last_read: Option<i64>,
    /// The last line it logged about the automatic replies.
    last_line: Option<String>,
}

impl<Tz: TimeZone> Watcher<Tz> {
    /// A watcher for `profile`'s owner that connects with `connect`, goes by `clock`, shows
    /// times in `tz` and logs to `log`.
    pub fn new(
        profile: &Profile,
        connect: Connect,
        clock: Arc<dyn Clock>,
        tz: Tz,
        log: Log,
    ) -> Self {
        let state_path = path(profile);
        let state = State::load(&state_path).unwrap_or_else(|e| {
            log(&format!(
                "stand-in: {e:#}; reading your Outlook automatic replies starts over"
            ));
            State::default()
        });
        Self {
            standin_path: profile.standin_path(),
            state_path,
            connect,
            clock,
            tz,
            log,
            state,
            client: None,
            last_read: None,
            last_line: None,
        }
    }

    /// Reads the automatic replies if a read is due, and logs what they mean when that
    /// changed. Nothing is read while the stand-in is off or `away` isn't `auto`.
    pub async fn tick(&mut self) {
        let now = self.clock.now().timestamp();
        let standin = match StandIn::load(&self.standin_path) {
            Ok(standin) => standin,
            Err(e) => {
                self.say(format!(
                    "stand-in: {e:#}, so your Outlook automatic replies aren't read"
                ));
                return;
            }
        };
        if !standin.enabled || standin.away != Away::Auto {
            self.last_read = None;
            self.last_line = None;
            return;
        }
        let due = self
            .last_read
            .is_none_or(|at| now < at || now - at >= READ_EVERY_SECS);
        if due {
            self.last_read = Some(now);
            let read = self.read().await;
            self.state.record(now, read);
            if let Err(e) = self.state.save(&self.state_path) {
                (self.log)(&format!("stand-in: {e:#}"));
            }
        }
        let line = self.line(now);
        self.say(line);
    }

    /// Reads the automatic replies once: what they are, or why that failed.
    async fn read(&mut self) -> Result<Replies, Failure> {
        let client = match self.client.take() {
            Some(client) => client,
            None => (self.connect)().map_err(|_| Failure::Connect)?,
        };
        let context = CallContext::local(Purpose::StandIn);
        let read = match client.fetch_in(&context, &[MAILBOX_SETTINGS]).await {
            Ok(result) => parse(&result),
            Err(e) => Err(Failure::of(&e)),
        };
        if read.is_ok() {
            self.client = Some(client);
        }
        read
    }

    /// What the automatic replies mean at `now`, as the watcher logs it.
    fn line(&self, now: i64) -> String {
        let tz = &self.tz;
        let text = match self.state.known(now) {
            Known::Holds(read, None) => format!(
                "your Outlook automatic replies {}",
                read.replies.meaning(now, tz)
            ),
            Known::Holds(read, Some(failing)) => format!(
                "couldn't read your Outlook automatic replies since {} ({}); what was read {} \
                 holds until {}: they {}",
                time_in(failing.since, tz),
                failing.why.describe(),
                time_in(read.at, tz),
                time_in(read.at + HOLD_SECS, tz),
                read.replies.meaning(now, tz)
            ),
            Known::Lapsed(_, Some(failing)) => format!(
                "couldn't read your Outlook automatic replies since {} ({}), and no read \
                 succeeded in the last hour, so you count as not away",
                time_in(failing.since, tz),
                failing.why.describe()
            ),
            Known::Lapsed(_, None) => UNREAD.to_owned(),
        };
        format!("stand-in: {text}")
    }

    /// Logs `line`, unless it is the last line logged.
    fn say(&mut self, line: String) {
        if self.last_line.as_deref() != Some(line.as_str()) {
            (self.log)(&line);
            self.last_line = Some(line);
        }
    }
}

/// Connects to Work IQ with `profile` as saved at the time, recording the calls in the
/// profile's audit file, where the stand-in's own budget counts them.
pub(super) fn connect(profile: &Profile) -> Connect {
    let saved = profile.clone();
    Box::new(move || {
        let current = saved.reload()?;
        let audit = Arc::new(Audit::for_profile(&current));
        Ok(crate::workiq::connect(&current)?.with_audit(audit))
    })
}

/// Watches the automatic replies of `profile`'s owner in the background (see [`Watcher`]),
/// by the machine's clock and in its time zone, logging to `log`. Each connection to Work IQ
/// uses the profile as saved then, and records its calls in the profile's audit file, where
/// the stand-in's own budget counts them.
pub fn spawn(profile: &Profile, log: Log) {
    let mut watcher = Watcher::new(profile, connect(profile), Arc::new(SystemClock), Local, log);
    tokio::spawn(async move {
        loop {
            watcher.tick().await;
            tokio::time::sleep(LOOK_EVERY).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

    use chrono::FixedOffset;
    use serde_json::json;

    use super::*;
    use crate::llm::{Executor, LlmTask, Provider, Ran, TaskContext};
    use crate::profile::{WorkIqAccount, WorkIqConnection};
    use crate::standin::{Asking, INSTRUCTIONS, MODEL_TIMEOUT, Topic, TopicMode, parse_asker};
    use crate::workiq::client::{FixedToken, Incoming, Outgoing, RequestIds, Sleeper, Transport};

    /// The automatic replies' texts, which Work IQ sends with their status: nothing may keep
    /// or log them.
    const INTERNAL: &str = "INTERNAL-TEXT I'm away, ask Megan about the payments release";
    const EXTERNAL: &str = "EXTERNAL-TEXT Thanks for your message, I'm out of office";
    const START: &str = "2026-12-14T08:00:00.0000000";
    const END: &str = "2026-12-16T17:00:00.0000000";

    /// "2026-12-14 08:00" or "2026-12-14 08:00:59", in UTC, in seconds since the Unix epoch.
    fn utc(time: &str) -> i64 {
        let time = if time.len() == 16 {
            format!("{time}:00")
        } else {
            time.to_owned()
        };
        NaiveDateTime::parse_from_str(&time, "%Y-%m-%d %H:%M:%S")
            .unwrap()
            .and_utc()
            .timestamp()
    }

    /// The owner's time zone in these tests: UTC+1.
    fn plus_one() -> FixedOffset {
        FixedOffset::east_opt(3_600).unwrap()
    }

    /// Microsoft Graph's mailbox settings with automatic replies `status`, scheduled from
    /// `start` to `end` in UTC, as Work IQ's `fetch` gives them: with the reply texts.
    fn settings(status: &str, start: &str, end: &str) -> Value {
        json!({ "results": [{
            "statusCode": 200,
            "data": {
                "timeZone": "W. Europe Standard Time",
                "automaticRepliesSetting": {
                    "status": status,
                    "externalAudience": "all",
                    "internalReplyMessage": INTERNAL,
                    "externalReplyMessage": EXTERNAL,
                    "scheduledStartDateTime": { "dateTime": start, "timeZone": "UTC" },
                    "scheduledEndDateTime": { "dateTime": end, "timeZone": "UTC" },
                },
                "workingHours": {
                    "daysOfWeek": ["monday", "tuesday", "wednesday", "thursday", "friday"],
                    "startTime": "08:00:00.0000000",
                    "endTime": "17:00:00.0000000",
                    "timeZone": { "name": "W. Europe Standard Time" },
                },
            },
        }]})
    }

    /// Work IQ's answer to the `fetch`: `answer` as structured content and as text.
    fn answer_of(answer: Value) -> Value {
        json!({
            "content": [{ "type": "text", "text": answer.to_string() }],
            "structuredContent": answer,
            "isError": false,
        })
    }

    fn mailbox(status: &str, start: &str, end: &str) -> Value {
        answer_of(settings(status, start, end))
    }

    fn tool_result(answer: Value) -> ToolResult {
        ToolResult {
            content: Vec::new(),
            structured_content: Some(answer),
            is_error: false,
            ids: RequestIds::default(),
        }
    }

    /// Work IQ refusing the call by policy, quoting `text`.
    fn policy_error(text: &str) -> WorkIqError {
        WorkIqError::new(
            WorkIqErrorKind::Http(403),
            Class::DeniedByPolicy,
            format!("the server answered 403 Forbidden: {text}"),
            RequestIds::default(),
        )
    }

    fn alice_smith() -> Owner {
        Owner {
            name: "Alice Smith".to_owned(),
            ids: vec!["alice@contoso.com".to_owned()],
            organization: Some("contoso.com".to_owned()),
        }
    }

    /// A question that mentions a never-answer subject, so the stand-in takes a message.
    fn health_question(at: i64) -> Question {
        Question {
            id: "1".to_owned(),
            text: "How is Alice's health?".to_owned(),
            asker: parse_asker("Adele Vance <adele@contoso.com>").unwrap(),
            chat: "chat".to_owned(),
            at: at as u64,
        }
    }

    /// Work IQ that answers each `fetch` of the mailbox settings with `answer`, counting them.
    struct FakeWorkIq {
        answer: Mutex<Result<Value, WorkIqError>>,
        fetches: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl Transport for FakeWorkIq {
        async fn send(&self, outgoing: Outgoing) -> Result<Incoming, WorkIqError> {
            let message = &outgoing.message;
            let result = match message["method"].as_str().unwrap() {
                "initialize" | "notifications/initialized" => json!({}),
                "tools/list" => json!({ "tools": [{ "name": "fetch" }] }),
                "tools/call" => {
                    assert_eq!(message["params"]["name"], "fetch");
                    let urls = &message["params"]["arguments"]["entityUrls"];
                    assert_eq!(*urls, json!([MAILBOX_SETTINGS]));
                    self.fetches.fetch_add(1, Ordering::SeqCst);
                    let answer = self.answer.lock().unwrap().clone();
                    answer?
                }
                method => panic!("unexpected method: {method}"),
            };
            let body = outgoing
                .expect_id
                .map(|id| json!({ "jsonrpc": "2.0", "id": id, "result": result }));
            Ok(Incoming {
                body,
                session_id: None,
                ids: RequestIds::default(),
            })
        }
    }

    struct NoWait;

    #[async_trait::async_trait]
    impl Sleeper for NoWait {
        async fn sleep(&self, _: Duration) {}
    }

    struct FakeClock(AtomicI64);

    impl Clock for FakeClock {
        fn now(&self) -> DateTime<Local> {
            let now = self.0.load(Ordering::SeqCst);
            DateTime::from_timestamp(now, 0)
                .unwrap()
                .with_timezone(&Local)
        }
    }

    /// Alice's profile, with her stand-in on and `away` set, and a watcher that reads her
    /// automatic replies from fake Work IQ by a fake clock, showing times in UTC+1.
    struct Alice {
        _root: tempfile::TempDir,
        profile: Profile,
        work_iq: Arc<FakeWorkIq>,
        clock: Arc<FakeClock>,
        lines: Arc<Mutex<Vec<String>>>,
        watcher: Watcher<FixedOffset>,
    }

    impl Alice {
        fn new(away: Away, answer: Result<Value, WorkIqError>) -> Self {
            let root = tempfile::tempdir().unwrap();
            let profile = Profile::open_in(root.path(), "alice").unwrap();
            let work_iq = Arc::new(FakeWorkIq {
                answer: Mutex::new(answer),
                fetches: AtomicUsize::new(0),
            });
            let clock = Arc::new(FakeClock(AtomicI64::new(0)));
            let lines = Arc::new(Mutex::new(Vec::new()));
            let connect: Connect = {
                let profile = profile.clone();
                let work_iq = work_iq.clone();
                let clock = clock.clone();
                Box::new(move || {
                    let audit = Audit::for_profile(&profile).with_clock(clock.clone());
                    let tokens = Arc::new(FixedToken("token".to_owned()));
                    let client = Client::with_transport(work_iq.clone(), tokens)
                        .with_audit(Arc::new(audit))
                        .with_sleeper(Arc::new(NoWait));
                    Ok(client)
                })
            };
            let log: Log = {
                let lines = lines.clone();
                Arc::new(move |line: &str| lines.lock().unwrap().push(line.to_owned()))
            };
            let watcher = Watcher::new(&profile, connect, clock.clone(), plus_one(), log);
            let alice = Self {
                _root: root,
                profile,
                work_iq,
                clock,
                lines,
                watcher,
            };
            alice.set(true, away);
            alice
        }

        fn set(&self, enabled: bool, away: Away) {
            let standin = StandIn {
                enabled,
                away,
                ..StandIn::default()
            };
            standin.save(&self.profile.standin_path()).unwrap();
        }

        fn answers(&self, answer: Result<Value, WorkIqError>) {
            *self.work_iq.answer.lock().unwrap() = answer;
        }

        /// The watcher's tick at `time` (see [`utc`]), then the absence the files give then,
        /// as `proofkin standin show` would show it.
        async fn at(&mut self, time: &str) -> Absence {
            let now = utc(time);
            self.clock.0.store(now, Ordering::SeqCst);
            self.watcher.tick().await;
            let standin = StandIn::load(&self.profile.standin_path()).unwrap();
            let state = State::load(&path(&self.profile)).unwrap();
            Absence::at(standin.away, &state, now, &plus_one())
        }

        fn fetches(&self) -> usize {
            self.work_iq.fetches.load(Ordering::SeqCst)
        }

        /// The lines logged since the last call.
        fn logged(&self) -> Vec<String> {
            std::mem::take(&mut *self.lines.lock().unwrap())
        }
    }

    #[tokio::test]
    async fn each_status_and_schedule_gives_the_away_state() {
        let mut alice = Alice::new(Away::Auto, Ok(mailbox("disabled", START, END)));
        assert_eq!(
            alice.at("2026-12-13 09:00").await,
            Absence {
                away: false,
                until: None,
                shown: "auto: it follows your Outlook automatic replies, which are off, so you \
                        are not away (read Sun 2026-12-13 10:00)"
                    .to_owned(),
            }
        );

        alice.answers(Ok(mailbox("alwaysEnabled", START, END)));
        assert_eq!(
            alice.at("2026-12-13 09:15").await,
            Absence {
                away: true,
                until: None,
                shown: "auto: it follows your Outlook automatic replies, which are on, so you \
                        are away (read Sun 2026-12-13 10:15)"
                    .to_owned(),
            }
        );

        alice.answers(Ok(mailbox("scheduled", START, END)));
        assert_eq!(
            alice.at("2026-12-14 07:00").await,
            Absence {
                away: false,
                until: None,
                shown: "auto: it follows your Outlook automatic replies, which are scheduled \
                        from Mon 2026-12-14 09:00 to Wed 2026-12-16 18:00, so you are not away \
                        yet (read Mon 2026-12-14 08:00)"
                    .to_owned(),
            }
        );
        let during = Absence {
            away: true,
            until: Some("Dec 16".to_owned()),
            shown: "auto: it follows your Outlook automatic replies, which are on until Wed \
                    2026-12-16 18:00, so you are away until then (read Mon 2026-12-14 09:00)"
                .to_owned(),
        };
        assert_eq!(alice.at("2026-12-14 08:00").await, during);
        let last_minute = alice.at("2026-12-16 16:59").await;
        assert!(last_minute.away);
        assert_eq!(last_minute.until.as_deref(), Some("Dec 16"));
        // A minute later, the schedule has ended, though the last read is from 16:59.
        assert_eq!(
            alice.at("2026-12-16 17:00").await,
            Absence {
                away: false,
                until: None,
                shown: "auto: it follows your Outlook automatic replies, which ended Wed \
                        2026-12-16 18:00, so you are not away (read Wed 2026-12-16 17:59)"
                    .to_owned(),
            }
        );

        assert_eq!(alice.fetches(), 5);
        assert_eq!(
            alice.logged(),
            [
                "stand-in: your Outlook automatic replies are off, so you are not away",
                "stand-in: your Outlook automatic replies are on, so you are away",
                "stand-in: your Outlook automatic replies are scheduled from Mon 2026-12-14 \
                 09:00 to Wed 2026-12-16 18:00, so you are not away yet",
                "stand-in: your Outlook automatic replies are on until Wed 2026-12-16 18:00, so \
                 you are away until then",
                "stand-in: your Outlook automatic replies ended Wed 2026-12-16 18:00, so you are \
                 not away",
            ]
        );
    }

    #[tokio::test]
    async fn an_answer_it_cannot_read_is_a_failed_read() {
        let read = |answer: Value| parse(&tool_result(answer));
        assert_eq!(
            read(settings("disabled", START, END)),
            Ok(Replies::Disabled)
        );
        assert_eq!(
            read(settings("sometimes", START, END)),
            Err(Failure::Unreadable)
        );
        let mut pacific = settings("scheduled", START, END);
        let setting = &mut pacific["results"][0]["data"]["automaticRepliesSetting"];
        setting["scheduledStartDateTime"]["timeZone"] = json!("Pacific Standard Time");
        assert_eq!(read(pacific), Err(Failure::Unreadable));
        let mut offset = settings("scheduled", START, END);
        let setting = &mut offset["results"][0]["data"]["automaticRepliesSetting"];
        setting["scheduledStartDateTime"] = json!({
            "dateTime": "2026-12-14T09:00:00+01:00",
            "timeZone": "W. Europe Standard Time",
        });
        assert_eq!(
            read(offset),
            Ok(Replies::Scheduled {
                start: utc("2026-12-14 08:00"),
                end: utc("2026-12-16 17:00"),
            })
        );
        let missing = json!({ "results": [{
            "statusCode": 404,
            "data": { "error": { "code": "ErrorItemNotFound", "message": INTERNAL } },
        }]});
        assert_eq!(read(missing), Err(Failure::Status(404)));
        assert_eq!(read(json!({ "results": [] })), Err(Failure::Unreadable));
        let empty = json!({ "results": [{ "statusCode": 200, "data": {} }] });
        assert_eq!(read(empty), Err(Failure::Unreadable));

        let mut alice = Alice::new(Away::Auto, Ok(mailbox("alwaysEnabled", START, END)));
        assert!(alice.at("2026-12-14 08:00").await.away);
        alice.answers(Ok(mailbox("sometimes", START, END)));
        let held = alice.at("2026-12-14 08:15").await;
        assert!(held.away);
        assert!(
            held.shown.ends_with(
                "; reading them has failed since Mon 2026-12-14 09:15: Proofkin couldn't read \
                 the status and schedule in Work IQ's answer; this holds until Mon 2026-12-14 \
                 10:00)"
            ),
            "{}",
            held.shown
        );
    }

    #[test]
    fn the_end_of_the_absence_is_in_the_take_a_message_reply() {
        let root = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(root.path().join("knowledge"));
        let standin = StandIn {
            enabled: true,
            ..StandIn::default()
        };
        let now = utc("2026-12-15 09:00");
        let reply = |away: Away, replies: Replies, tz: FixedOffset| {
            let read = Some(LastRead {
                at: now - 60,
                replies,
            });
            let absence = Absence::at(
                away,
                &State {
                    read,
                    failing: None,
                },
                now,
                &tz,
            );
            let judgment =
                standin.judge_when(&alice_smith(), &health_question(now), &[], &kb, &absence);
            assert_eq!(
                (judgment.decision, judgment.rule),
                (Decision::TakeMessage, 5)
            );
            judgment.reply.unwrap().text().to_owned()
        };
        let until = |end: &str| Replies::Scheduled {
            start: utc("2026-12-14 08:00"),
            end: utc(end),
        };

        assert_eq!(
            reply(Away::Auto, until("2026-12-16 17:00"), plus_one()),
            "Alice Smith's stand-in (AI): Alice Smith is out until Dec 16. I've saved your \
             question for them."
        );
        // The day is the owner's: 23:30 in UTC is the next day in UTC+1.
        let late = until("2026-12-16 23:30");
        assert!(reply(Away::Auto, late, plus_one()).contains(" is out until Dec 17. "));
        let utc_zone = FixedOffset::east_opt(0).unwrap();
        assert!(reply(Away::Auto, late, utc_zone).contains(" is out until Dec 16. "));
        let next_year = reply(Away::Auto, until("2027-01-04 08:00"), plus_one());
        assert!(
            next_year.contains(" is out until Jan 4, 2027. "),
            "{next_year}"
        );

        // Without a known end, the reply has no date.
        let undated =
            "Alice Smith's stand-in (AI): Alice Smith is out. I've saved your question for them.";
        assert_eq!(
            reply(Away::Auto, Replies::AlwaysEnabled, plus_one()),
            undated
        );
        assert_eq!(
            reply(Away::On, until("2026-12-16 17:00"), plus_one()),
            undated
        );
    }

    /// A model that routes every question to no topic, so the stand-in takes a message,
    /// counting the times it is asked.
    struct RoutesToNone(AtomicUsize);

    #[async_trait::async_trait]
    impl Executor for RoutesToNone {
        fn providers(&self) -> Vec<Provider> {
            vec![Provider::Copilot]
        }

        async fn execute(&self, _: &LlmTask, _: &TaskContext) -> Result<Ran> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(Ran::new("```json\n{\"topic\": \"none\"}\n```", None))
        }
    }

    #[tokio::test]
    async fn standin_ask_puts_the_end_of_the_absence_in_its_take_a_message_replies() {
        let root = tempfile::tempdir().unwrap();
        let mut profile = Profile::open_in(root.path(), "alice").unwrap();
        profile.config.workiq = Some(WorkIqAccount {
            connection: WorkIqConnection::Hosted {
                tenant: "contoso.onmicrosoft.com".into(),
                client_id: "client".into(),
            },
            upn: "alice@contoso.com".into(),
            display_name: "Alice Smith".into(),
            tenant_id: "tenant".into(),
            added: 0,
        });
        let name = "payments-release";
        let knowledge = [name.to_owned()];
        let about = "The payments release";
        let topic = Topic::new(name, about, &knowledge, &[], &[], TopicMode::Answer);
        let standin = StandIn {
            away: Away::Auto,
            topics: vec![topic.unwrap()],
            ..StandIn::default()
        };
        let now = Local::now().timestamp();
        let read = Some(LastRead {
            at: now - 60,
            replies: Replies::Scheduled {
                start: now - 3_600,
                end: now + 3 * 86_400,
            },
        });
        let state = State {
            read,
            failing: None,
        };
        state.save(&path(&profile)).unwrap();
        let until = Absence::now(Away::Auto, &profile).until.unwrap();
        let dated = format!(
            "Alice Smith's stand-in (AI): Alice Smith is out until {until}. I've saved your \
             question for them."
        );
        let model = RoutesToNone(AtomicUsize::new(0));
        let asking = Asking {
            executor: &model,
            provider: Provider::Copilot,
            model: None,
            effort: None,
            instructions: &INSTRUCTIONS,
            agent: None,
            timeout: MODEL_TIMEOUT,
        };
        let adele = || parse_asker("Adele Vance <adele@contoso.com>").unwrap();
        let release = "When does the payments release ship?";

        // The model takes a message: it routes the question to no topic.
        let trial = standin.ask(&profile, adele(), release, &asking).await;
        let judgment = trial.judgment;
        assert_eq!(
            (judgment.decision, judgment.rule),
            (Decision::TakeMessage, 8)
        );
        assert_eq!(judgment.reply.unwrap().text(), dated);
        assert_eq!(model.0.load(Ordering::SeqCst), 1);

        // The fixed rules take a message: the question mentions a never-answer subject.
        let health = "How is Alice's health?";
        let trial = standin.ask(&profile, adele(), health, &asking).await;
        let judgment = trial.judgment;
        assert_eq!(
            (judgment.decision, judgment.rule),
            (Decision::TakeMessage, 5)
        );
        assert_eq!(judgment.reply.unwrap().text(), dated);
        assert_eq!(model.0.load(Ordering::SeqCst), 1);

        // With `away on`, the automatic replies don't count, so the reply has no date.
        let on = StandIn {
            away: Away::On,
            ..standin
        };
        let trial = on.ask(&profile, adele(), release, &asking).await;
        assert_eq!(trial.judgment.decision, Decision::TakeMessage);
        assert_eq!(
            trial.judgment.reply.unwrap().text(),
            "Alice Smith's stand-in (AI): Alice Smith is out. I've saved your question for them."
        );
    }

    #[tokio::test]
    async fn the_reply_texts_are_never_kept_or_logged() {
        let mut alice = Alice::new(Away::Auto, Ok(mailbox("scheduled", START, END)));
        assert!(alice.at("2026-12-15 09:00").await.away);
        let file = path(&alice.profile);
        let kept: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(
            kept,
            json!({ "read": {
                "at": utc("2026-12-15 09:00"),
                "replies": {
                    "status": "scheduled",
                    "start": utc("2026-12-14 08:00"),
                    "end": utc("2026-12-16 17:00"),
                },
            }})
        );

        // Errors that quote the texts: Work IQ refusing the call, and the tool failing.
        let refused = policy_error(INTERNAL);
        assert!(refused.message.contains("INTERNAL-TEXT"));
        alice.answers(Err(refused));
        alice.at("2026-12-15 09:15").await;
        let failed = format!("The mailbox can't be read: {EXTERNAL}");
        alice.answers(Ok(json!({
            "content": [{ "type": "text", "text": failed }],
            "isError": true,
        })));
        let absence = alice.at("2026-12-15 09:30").await;
        assert_eq!(alice.fetches(), 3);

        let kept = std::fs::read_to_string(&file).unwrap();
        let audit = alice.profile.dir.join(crate::workiq::audit::FILE);
        let audit = std::fs::read_to_string(audit).unwrap();
        assert_eq!(audit.lines().count(), 3, "{audit}");
        let logged = alice.logged().join("\n");
        assert!(
            logged.contains("couldn't read your Outlook automatic replies since"),
            "{logged}"
        );
        for text in [&kept, &audit, &logged, &absence.shown] {
            for marker in ["INTERNAL-TEXT", "EXTERNAL-TEXT", "Megan", "out of office"] {
                assert!(!text.contains(marker), "{marker:?} in {text}");
            }
        }
    }

    #[tokio::test]
    async fn a_failed_read_holds_the_last_state_for_an_hour_then_counts_as_not_away() {
        let mut alice = Alice::new(Away::Auto, Ok(mailbox("alwaysEnabled", START, END)));
        assert!(alice.at("2026-12-14 08:00").await.away);

        alice.answers(Err(policy_error("access to the mailbox is denied")));
        let held = Absence {
            away: true,
            until: None,
            shown: "auto: it follows your Outlook automatic replies, which are on, so you are \
                    away (read Mon 2026-12-14 09:00; reading them has failed since Mon \
                    2026-12-14 09:15: a policy denies the call; this holds until Mon 2026-12-14 \
                    10:00)"
                .to_owned(),
        };
        assert_eq!(alice.at("2026-12-14 08:15").await, held);
        assert_eq!(alice.at("2026-12-14 08:30").await, held);
        assert_eq!(alice.at("2026-12-14 08:45").await, held);
        assert_eq!(alice.at("2026-12-14 08:59").await, held);
        assert_eq!(
            alice.at("2026-12-14 09:00").await,
            Absence {
                away: false,
                until: None,
                shown: "auto: it follows your Outlook automatic replies, but reading them has \
                        failed since Mon 2026-12-14 09:15 (a policy denies the call), and no \
                        read succeeded in the last hour, so you count as not away"
                    .to_owned(),
            }
        );

        alice.answers(Ok(mailbox("alwaysEnabled", START, END)));
        assert!(alice.at("2026-12-14 09:15").await.away);
        assert_eq!(State::load(&path(&alice.profile)).unwrap().failing, None);
        assert_eq!(alice.fetches(), 6);
        assert_eq!(
            alice.logged(),
            [
                "stand-in: your Outlook automatic replies are on, so you are away",
                "stand-in: couldn't read your Outlook automatic replies since Mon 2026-12-14 \
                 09:15 (a policy denies the call); what was read Mon 2026-12-14 09:00 holds \
                 until Mon 2026-12-14 10:00: they are on, so you are away",
                "stand-in: couldn't read your Outlook automatic replies since Mon 2026-12-14 \
                 09:15 (a policy denies the call), and no read succeeded in the last hour, so \
                 you count as not away",
                "stand-in: your Outlook automatic replies are on, so you are away",
            ]
        );
    }

    #[test]
    fn standin_show_says_where_the_away_state_comes_from_and_until_when() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "alice").unwrap();
        let standin = StandIn {
            enabled: true,
            ..StandIn::default()
        };
        let now = Local::now().timestamp();
        let shown = |state: State| {
            state.save(&path(&profile)).unwrap();
            standin.describe(&profile)
        };
        let auto = "\n  away        auto: it follows your Outlook automatic replies";
        let reads = "(the agent reads them every 15 minutes while the stand-in is on)\n";
        let not_away =
            "\n  - you are not away; to say you are: proofkin standin away on --profile alice\n";

        let text = standin.describe(&profile);
        let unread = format!("{auto}, which haven't been read yet, so you count as not away");
        assert!(text.contains(&format!("{unread} {reads}")), "{text}");
        assert!(text.contains(not_away), "{text}");

        let read = Some(LastRead {
            at: now - 60,
            replies: Replies::Scheduled {
                start: now - 3_600,
                end: now + 3 * 86_400,
            },
        });
        let text = shown(State {
            read,
            failing: None,
        });
        assert!(
            text.contains(&format!("{auto}, which are on until ")),
            "{text}"
        );
        assert!(
            text.contains(", so you are away until then (read "),
            "{text}"
        );
        assert!(!text.contains("you are not away"), "{text}");

        // A failed read: what was read holds, and show says until when.
        let read = Some(LastRead {
            at: now - 1_800,
            replies: Replies::AlwaysEnabled,
        });
        let failing = Some(Failing {
            since: now - 900,
            why: Failure::Policy,
        });
        let text = shown(State { read, failing });
        let held = format!("{auto}, which are on, so you are away (read ");
        assert!(text.contains(&held), "{text}");
        assert!(text.contains("; reading them has failed since "), "{text}");
        let until = ": a policy denies the call; this holds until ";
        assert!(text.contains(until), "{text}");
        assert!(!text.contains("you are not away"), "{text}");

        // An hour after the last read that succeeded, you count as not away.
        let read = Some(LastRead {
            at: now - 7_200,
            replies: Replies::AlwaysEnabled,
        });
        let failing = Some(Failing {
            since: now - 6_300,
            why: Failure::Policy,
        });
        let text = shown(State { read, failing });
        let failed = format!("{auto}, but reading them has failed since ");
        assert!(text.contains(&failed), "{text}");
        let lapsed = " (a policy denies the call), and no read succeeded in the last hour, so \
                      you count as not away\n";
        assert!(text.contains(lapsed), "{text}");
        assert!(text.contains(not_away), "{text}");

        let text = shown(State {
            read,
            failing: None,
        });
        let old = format!("{auto}, but they were last read ");
        assert!(text.contains(&old), "{text}");
        let lapsed = format!(", over an hour ago, so you count as not away {reads}");
        assert!(text.contains(&lapsed), "{text}");
        assert!(text.contains(not_away), "{text}");

        let on = StandIn {
            away: Away::On,
            ..standin.clone()
        };
        let text = on.describe(&profile);
        assert!(
            text.contains("\n  away        on: you are away\n"),
            "{text}"
        );
        assert!(!text.contains("you are not away"), "{text}");
    }

    #[tokio::test]
    async fn away_on_and_off_override_the_automatic_replies() {
        let mut alice = Alice::new(Away::On, Ok(mailbox("alwaysEnabled", START, END)));
        let file = path(&alice.profile);
        let kept = |at: &str, replies: Replies| State {
            read: Some(LastRead {
                at: utc(at),
                replies,
            }),
            failing: None,
        };
        // What was read says she isn't away, but she says she is.
        kept("2026-12-15 08:55", Replies::Disabled)
            .save(&file)
            .unwrap();
        let on = alice.at("2026-12-15 09:00").await;
        assert_eq!(
            on,
            Absence {
                away: true,
                until: None,
                shown: "on: you are away".to_owned(),
            }
        );
        // What was read says she is away, but she says she isn't.
        alice.set(true, Away::Off);
        kept("2026-12-15 09:55", Replies::AlwaysEnabled)
            .save(&file)
            .unwrap();
        let off = alice.at("2026-12-15 10:00").await;
        assert_eq!(
            off,
            Absence {
                away: false,
                until: None,
                shown: "off: you are not away".to_owned(),
            }
        );
        assert_eq!(alice.fetches(), 0);
        assert!(alice.logged().is_empty());

        let root = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(root.path().join("knowledge"));
        let question = health_question(utc("2026-12-15 10:00"));
        let standin = StandIn {
            enabled: true,
            away: Away::Off,
            ..StandIn::default()
        };
        let not_away = [Inactive::NotAway, Inactive::NoTopics];
        assert_eq!(standin.inactive_when(&off), not_away);
        let judgment = standin.judge_when(&alice_smith(), &question, &[], &kb, &off);
        let skipped = (judgment.decision, judgment.rule, judgment.reason.as_str());
        assert_eq!(skipped, (Decision::Skip, 1, "you are not away"));
        assert_eq!(judgment.reply, None);
        let standin = StandIn {
            away: Away::On,
            ..standin
        };
        assert_eq!(standin.inactive_when(&on), [Inactive::NoTopics]);
        let judgment = standin.judge_when(&alice_smith(), &question, &[], &kb, &on);
        assert_eq!(
            (judgment.decision, judgment.rule),
            (Decision::TakeMessage, 5)
        );

        // Back to auto, it reads them at once.
        alice.set(true, Away::Auto);
        assert!(alice.at("2026-12-15 10:01").await.away);
        assert_eq!(alice.fetches(), 1);
    }

    #[tokio::test]
    async fn the_replies_are_read_at_start_and_every_15_minutes_while_the_stand_in_is_on() {
        let mut alice = Alice::new(Away::Auto, Ok(mailbox("alwaysEnabled", START, END)));
        alice.at("2026-12-15 09:00").await;
        assert_eq!(alice.fetches(), 1);
        alice.at("2026-12-15 09:14:59").await;
        assert_eq!(alice.fetches(), 1);
        alice.at("2026-12-15 09:15").await;
        assert_eq!(alice.fetches(), 2);

        alice.set(false, Away::Auto);
        alice.at("2026-12-15 09:30").await;
        alice.at("2026-12-15 09:45").await;
        assert_eq!(alice.fetches(), 2);

        alice.set(true, Away::Auto);
        alice.at("2026-12-15 09:46").await;
        assert_eq!(alice.fetches(), 3);
        alice.at("2026-12-15 10:00:59").await;
        assert_eq!(alice.fetches(), 3);
        alice.at("2026-12-15 10:01").await;
        assert_eq!(alice.fetches(), 4);

        // Recorded in the audit file, on the stand-in's own budget.
        let audit = alice.profile.dir.join(crate::workiq::audit::FILE);
        let entries = crate::workiq::audit::read(&audit).unwrap();
        assert_eq!(entries.len(), 4);
        for entry in &entries {
            let call = (entry.tool.as_str(), entry.purpose.as_str());
            assert_eq!(
                (call, entry.outcome.as_str()),
                (("fetch", "stand-in"), "ok")
            );
        }
        let audit = Audit::for_profile(&alice.profile).with_clock(alice.clock.clone());
        assert_eq!(audit.usage(None).today, 0);
    }
}
