//! When a message that asks code owners for an approval goes out (#4783). Pull request steps
//! report what waits for someone else's approval on each poll ([`Outbox::report`]), and a timer
//! calls [`Outbox::send_due`]. The clock and the [`Sender`] are given to it: nothing here knows
//! Work IQ or the settings.
//!
//! - **One message for a repository**, by its host, owner and name, with all that was reported
//!   in the 5 minutes after the first report, across plans. More than one message holds
//!   ([`MAX_PULLS`]) go in the next.
//! - **Once each time an approval is needed**: once for a head, until the need is over
//!   ([`Outbox::over`]). A new head is asked for once its checks passed. A pull request is asked
//!   for at most every 4 hours, and a repository gets at most [`MAX_A_DAY`] messages a day (the
//!   local date).
//! - **Only while it is still needed**: just before a message is saved as about to be sent, its
//!   sender looks at each of its pull requests again ([`Sender::still`]). The message says what
//!   that look found, never what the step reported.
//! - **Never twice**: that a message is about to be sent is on disk before the call. While no
//!   outcome follows it there, as after a crash, it may have been sent, and it counts as sent.
//!   One that was certainly not posted ([`Outcome::NotSent`]) is tried again, an hour later. A
//!   refusal is a decision: that head isn't asked for again while the same channel is chosen,
//!   or, when the tenant's policy refused it, while that refusal is on record. A policy's
//!   refusal that couldn't be put on record counts as any other.
//! - **The owner may ask at any time** ([`Outbox::send_by_hand`], for [`super::ask`]), also within
//!   those 4 hours and for a head that was asked for. All else here holds for that message too: it
//!   is saved before the call, counts as one of the day's, and keeps the queue from asking for the
//!   same head again, also when it wasn't posted or was refused, whatever is changed after that:
//!   only the owner asks again then.
//! - **At most one reminder each time an approval is needed** ([`Kind::Reminder`]), for a head
//!   that a posted message asked for, once its repository's [`Reminder`] says so and only within
//!   those working hours. It waits in the same queue, so all else here holds for it too: what
//!   cancels a message cancels it, it is looked at again, saved before the call and counts as one
//!   of the day's. The owner can stop it alone ([`Outbox::dont_remind`]).
//! - **What is left out stays out**: an approval, a merge or a close drops a pull request that
//!   isn't sent yet, as does the owner ([`Outbox::leave_out`]). A message on its way can't be
//!   taken back. One that lacks a detail waits until its step reports other facts, or an hour.
//!   The others in its message still go.
//! - **The channel and mail don't wait for each other**: each has an outbox with a log of its own,
//!   so all of this holds for each on its own, also the day's limit and the reminder, which goes
//!   the way its message went, and one that fails doesn't send the other's again. A mail goes only
//!   to those [`super::mail`] found, and not at all while there is no one: then it waits, and its
//!   card says why.
//!
//! What waits is only in memory, as it holds the pull requests' text: after a restart, the next
//! report of each starts its 5 minutes anew, and its reminder is counted from what the log has.
//! The logs ([`FILE`] and [`MAILS_FILE`] in the profile's folder, owner-only) keep each message's
//! pull requests, recipients by name and directory ID, time and outcome, never its text or an
//! address. Like the audit logs they are append-only, and nothing removes their lines. A release
//! refuses a log with a kind of line it doesn't know, so what the owner wants no reminder of is
//! kept apart ([`UNREMINDED_FILE`] and [`UNREMINDED_MAILS_FILE`]): one from before reminders
//! still reads the logs.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use chrono::{DateTime, Local, NaiveDate, NaiveTime, TimeZone};
use serde::{Deserialize, Serialize};

use super::mail::{self, Whom};
use super::message::{Checks, MAX_PULLS, Message, PullRequest, Refused, Rendered, render};
use super::reminder::Reminder;
use crate::chats::receipts::{append_line, read_lines};
use crate::inbox::repos::ChannelRef;
use crate::repo_account::RepoRef;
use crate::repo_settings::same_repo;
use crate::store::FileLock;
use crate::workiq::audit::Clock;
use crate::workiq::notice::{clean_to, without_addresses};
use crate::workiq::write_check::Answer;

/// The log's file in the profile's folder, of messages in channels.
pub const FILE: &str = "approval-messages-sent.jsonl";
/// The same of mails.
pub const MAILS_FILE: &str = "approval-mails-sent.jsonl";
/// The file beside [`FILE`] of the pull requests the owner wants no reminder of.
pub const UNREMINDED_FILE: &str = "approval-messages-unreminded.jsonl";
/// The same beside [`MAILS_FILE`].
pub const UNREMINDED_MAILS_FILE: &str = "approval-mails-unreminded.jsonl";
/// The most messages a day for a repository, and the most mails.
pub const MAX_A_DAY: usize = 20;

const MINUTE_MS: i64 = 60_000;
/// How long reports are collected for one message.
const COLLECT_MS: i64 = 5 * MINUTE_MS;
/// How long after a message another may ask for the same pull request.
const APART_MS: i64 = 4 * 60 * MINUTE_MS;
/// How long after a message that certainly wasn't posted it is tried again, and after one that
/// lacked a detail, or whose people couldn't be checked, its pull request is looked at again.
pub(super) const RETRY_MS: i64 = 60 * MINUTE_MS;
/// How long the last look at a pull request may take.
const LOOK_TIMEOUT: Duration = Duration::from_secs(2 * 60);
/// How long a send may take: longer than the Work IQ client waits for an answer.
const SEND_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// The most characters kept of why a message failed.
const WHY_CHARS: usize = 300;

/// Where a message goes: all of an outbox's go the same way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum To {
    Channel(ChannelRef),
    Mail(Whom),
}

impl To {
    pub fn describe(&self) -> String {
        match self {
            Self::Channel(channel) => channel.describe(),
            Self::Mail(whom) => whom.describe(),
        }
    }

    fn channel_id(&self) -> Option<String> {
        match self {
            Self::Channel(channel) => channel.channel_id.clone(),
            Self::Mail(_) => None,
        }
    }

    fn mailed(&self) -> Option<Mailed> {
        self.whom().map(|whom| Mailed {
            people: whom.names(),
            ids: whom.ids(),
            left_out: whom.left_out.clone(),
        })
    }

    /// Why nothing can go there, when it is a mail to no one.
    fn no_one(&self) -> Option<String> {
        let whom = self.whom().filter(|whom| whom.people.is_empty());
        whom.map(Whom::why_no_one)
    }

    fn whom(&self) -> Option<&Whom> {
        match self {
            Self::Channel(_) => None,
            Self::Mail(whom) => Some(whom),
        }
    }

    /// See [`Whom::remind_only`]. A channel's reminder names whoever can approve.
    fn remind_only(&mut self, asked: Vec<String>) {
        if let Self::Mail(whom) = self {
            whom.remind_only(asked);
        }
    }
}

/// A pull request that waits only for someone else's approval, as its step reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub repo: RepoRef,
    /// The commit that needs the approval.
    pub head: String,
    pub pull: PullRequest,
    /// The channel the settings choose for its repository now, or who can approve it by mail.
    pub to: To,
    /// When they say people are reminded, if at all.
    pub remind: Option<Reminder>,
}

/// What a pull request waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// The message that asks for its approval.
    Ask,
    /// The reminder of one that asked for it.
    Reminder,
}

/// Why a pull request needs no approval any more.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Over {
    Approved,
    Merged,
    Closed,
}

/// What a [`Sender`] adds to a repository's message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    /// The channel. A mail's people are those its pull requests were found to have instead.
    pub to: To,
    /// Who asks, what the pull requests hold up and whether the channel is mentioned. The
    /// outbox sets its repository and pull requests.
    pub message: Message,
}

/// What the last look at a pull request before its message found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Still {
    /// It still waits only for the approval at the same head, with what the message says of it.
    Needed(Box<Report>),
    /// It needs no approval any more.
    Over(Over),
    /// Something else is missing too, or it has another head: its step's next report counts.
    NotNow,
    /// It couldn't be told, and why: it is looked at again in 5 minutes.
    Unknown(String),
}

/// Where messages go.
#[async_trait]
pub trait Sender: Send + Sync {
    /// Whether `report` still holds, asked just before a message about it.
    async fn still(&self, report: &Report) -> Still;

    /// What the message that asks for `pulls` of `repo` needs besides them, as the settings say
    /// now, or why none can be sent there now, such as that they are off. It sends nothing, and
    /// is asked again on each [`Outbox::send_due`] until one can.
    fn draft(&self, repo: &RepoRef, pulls: &[PullRequest]) -> Result<Draft, String>;

    /// The last check of whom a mail may go to, of all that [`Sender::still`] found for it: takes
    /// those out who may not get it. An error says why that isn't known, and then none is sent.
    async fn checked(&self, _reports: &mut [Report]) -> Result<(), String> {
        Ok(())
    }

    /// Sends `message`, of `repo`, to `to`, in one call that is never made again, unless the
    /// settings changed since [`Sender::draft`] gave `to`, or who a mail's people are.
    async fn send(&self, repo: &RepoRef, to: &To, message: &Rendered) -> Answer;
}

/// How a message ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum Outcome {
    /// Posted, with the message's link when it is known.
    Sent { link: Option<String> },
    /// Refused: why, who can change that, and how.
    Refused {
        why: String,
        who: String,
        fix: String,
        /// The tenant's policy refused it, and that was put on record: it holds while it is there
        /// (see [`crate::workiq::channel_refusals`]).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        policy: bool,
    },
    /// It wasn't posted, for a reason that passes or that the owner changes: it is tried again,
    /// unless the owner sent it with Ask for approval.
    NotSent { why: String, fix: String },
    /// No clear answer, and why; none when Proofkin stopped before it had one.
    MayHaveBeenSent { why: Option<String> },
}

impl Default for Outcome {
    fn default() -> Self {
        Self::MayHaveBeenSent { why: None }
    }
}

impl From<Answer> for Outcome {
    fn from(answer: Answer) -> Self {
        let clean = |text: String| clean_to(&text, WHY_CHARS);
        let said = |why: String| clean(without_addresses(&why));
        match answer {
            Answer::Posted { link, .. } => Self::Sent { link },
            Answer::Refused {
                why,
                who,
                fix,
                policy,
            } => Self::Refused {
                why: said(why),
                who,
                fix: clean(fix),
                policy,
            },
            Answer::NotSent { why, fix } => Self::NotSent {
                why: said(why),
                fix: clean(fix),
            },
            Answer::NoAnswer { why } => Self::MayHaveBeenSent {
                why: Some(said(why)),
            },
        }
    }
}

/// A message, as the log keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asked {
    pub id: String,
    /// Unix time in milliseconds just before the call.
    pub at_ms: i64,
    pub repo: RepoRef,
    /// The channel, or whom it was mailed to, in words.
    pub to: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<String>,
    /// Whom it was mailed to; none when it went to a channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mail: Option<Mailed>,
    pub pulls: Vec<AskedPull>,
    /// The owner sent it with Ask for approval, not the queue.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_hand: bool,
    /// It reminds of a message before it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reminder: bool,
    /// The log has it on a line of its own, once it is known.
    #[serde(skip)]
    pub outcome: Outcome,
}

/// Whom a mail went to, by name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mailed {
    pub people: Vec<String>,
    /// Their directory entries, by which its reminder finds them again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left_out: Vec<mail::LeftOut>,
}

/// A pull request a message asked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskedPull {
    pub number: u64,
    pub url: String,
    pub head: String,
    /// The people the message named who can approve it.
    pub people: Vec<String>,
    /// Why it needed no approval any more after the message, once it didn't.
    #[serde(skip)]
    pub over: Option<Over>,
}

impl Asked {
    fn pull(&self, repo: &RepoRef, number: u64) -> Option<&AskedPull> {
        same_repo(&self.repo, repo)
            .then(|| self.pulls.iter().find(|pull| pull.number == number))
            .flatten()
    }

    /// Whether it was posted, may have been, or was refused.
    fn left(&self) -> bool {
        !matches!(self.outcome, Outcome::NotSent { .. })
    }

    /// Whether it went out, or may have.
    fn may_be_posted(&self) -> bool {
        matches!(
            self.outcome,
            Outcome::Sent { .. } | Outcome::MayHaveBeenSent { .. }
        )
    }

    /// Whether it keeps another message to `to` from asking for the same head. The desk reports
    /// nothing while a policy's refusal is on record, so one never counts here.
    fn settles(&self, to: &To) -> bool {
        match &self.outcome {
            // Only the owner asks again after theirs, also once what refused it is gone.
            Outcome::NotSent { .. } | Outcome::Refused { .. } if self.by_hand => true,
            Outcome::NotSent { .. } => false,
            Outcome::Refused { policy, .. } => !policy && self.went_to(to),
            Outcome::Sent { .. } | Outcome::MayHaveBeenSent { .. } => true,
        }
    }

    fn went_to(&self, to: &To) -> bool {
        let To::Channel(to) = to else {
            return self.mail.is_some();
        };
        match (&self.channel_id, &to.channel_id) {
            (Some(went), Some(id)) => went == id,
            _ => self.to == to.describe(),
        }
    }
}

/// What the log has of the pull requests the owner asks for, before a message of their own.
#[derive(Debug, Default)]
pub(super) struct Before {
    /// Those the owner left out.
    pub left_out: Vec<u64>,
    /// The messages that went out, or may have, that asked for any of them, oldest first.
    pub messages: Vec<Asked>,
    /// Whether the repository has all of today's messages.
    pub full: bool,
}

impl Before {
    /// The IDs of its messages.
    pub fn ids(&self) -> Vec<String> {
        self.messages.iter().map(|asked| asked.id.clone()).collect()
    }
}

/// How the last messages for some pull requests ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ended {
    /// None asked for one of them at its head yet, or that need is over.
    New,
    /// Each went out, or may have.
    Went,
    /// One didn't.
    Failed,
}

/// A message the owner looked at and sends with Ask for approval.
pub(super) struct ByHand<'a> {
    pub repo: &'a RepoRef,
    pub to: &'a To,
    pub rendered: &'a Rendered,
    /// The head of each of its pull requests, by its number.
    pub heads: &'a [(u64, String)],
    /// The IDs of the earlier messages that the owner was shown, also those that asked only for
    /// pull requests this one leaves out.
    pub before: &'a [String],
}

/// What the outbox has of a pull request's message, for its card. The message's reminder has a
/// [`ReminderState`] of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// It waits for no message, and none asks for it.
    NotAsked,
    /// The owner left it out before a message asked for it.
    LeftOut,
    /// A message will ask for it at this time (Unix milliseconds), unless something changes.
    Waiting { at_ms: i64 },
    /// No message can ask for it now: why.
    Stopped { why: String },
    /// Its message is being sent.
    Sending,
    /// The last message that asked for it, and how that ended.
    Asked(Box<Asked>),
}

/// What the outbox has of the reminder of a pull request's message, for its card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReminderState {
    /// It goes at this time (Unix milliseconds), unless something changes.
    Waiting { at_ms: i64 },
    /// It can't go now: why.
    Stopped { why: String },
    /// The owner stopped it with Don't remind.
    Off,
    /// It is being sent.
    Sending,
    /// It was sent, and how that ended.
    Ended(Box<Asked>),
}

/// A line of the log. Releases from before reminders know these kinds only.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Line {
    /// A message is about to be sent.
    Sending(Box<Asked>),
    Ended {
        id: String,
        outcome: Outcome,
    },
    Over {
        at_ms: i64,
        repo: RepoRef,
        number: u64,
        why: Over,
        /// The only head it says so of, when another one waited for its message by then.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        head: Option<String>,
    },
    LeftOut {
        at_ms: i64,
        repo: RepoRef,
        number: u64,
        /// The ID of the message that had asked for it already, or was on its way.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        asked: Option<String>,
    },
}

/// A pull request the owner wants no reminder of: a line of [`UNREMINDED_FILE`].
#[derive(Debug, Serialize, Deserialize)]
struct Unreminded {
    at_ms: i64,
    repo: RepoRef,
    number: u64,
}

/// A pull request the owner left out, and the message that couldn't be stopped any more (see
/// [`Line::LeftOut`]).
struct LeftOut {
    repo: RepoRef,
    number: u64,
    asked: Option<String>,
}

/// The log, read, with the owner's Don't remind (see [`Outbox::log`]).
#[derive(Default)]
struct Log {
    messages: Vec<Asked>,
    left_out: Vec<LeftOut>,
    unreminded: Vec<Unreminded>,
}

impl Log {
    fn read(path: &Path) -> Result<Self> {
        let mut log = Self::default();
        for line in read_lines(path)? {
            match line {
                Line::Sending(asked) => log.messages.push(*asked),
                Line::Ended { id, outcome } => {
                    if let Some(asked) = log.messages.iter_mut().rfind(|asked| asked.id == id) {
                        asked.outcome = outcome;
                    }
                }
                Line::Over {
                    repo,
                    number,
                    why,
                    head,
                    ..
                } => {
                    let asked = log.messages.iter_mut();
                    for asked in asked.filter(|asked| same_repo(&asked.repo, &repo)) {
                        let pulls = asked.pulls.iter_mut();
                        for pull in pulls.filter(|pull| {
                            pull.number == number && head.as_ref().is_none_or(|h| *h == pull.head)
                        }) {
                            pull.over.get_or_insert(why);
                        }
                    }
                }
                Line::LeftOut {
                    repo,
                    number,
                    asked,
                    ..
                } => log.left_out.push(LeftOut {
                    repo,
                    number,
                    asked,
                }),
            }
        }
        Ok(log)
    }

    fn unreminded(&self, repo: &RepoRef, number: u64) -> bool {
        (self.unreminded.iter()).any(|known| known.number == number && same_repo(&known.repo, repo))
    }

    fn left_out(&self, repo: &RepoRef, number: u64) -> Option<&LeftOut> {
        self.left_out
            .iter()
            .find(|left| left.number == number && same_repo(&left.repo, repo))
    }

    /// The messages that asked for a pull request, with what each says of it, oldest first.
    fn of(&self, repo: &RepoRef, number: u64) -> impl Iterator<Item = (&Asked, &AskedPull)> {
        self.messages
            .iter()
            .filter_map(move |asked| Some((asked, asked.pull(repo, number)?)))
    }

    /// See [`Before`].
    fn before(&self, repo: &RepoRef, numbers: &[u64], now: DateTime<Local>) -> Before {
        let asked_any = |asked: &&Asked| {
            let mut numbers = numbers.iter();
            asked.may_be_posted() && numbers.any(|number| asked.pull(repo, *number).is_some())
        };
        let mut left_out = numbers.to_vec();
        left_out.retain(|number| self.left_out(repo, *number).is_some());
        Before {
            left_out,
            messages: self.messages.iter().filter(asked_any).cloned().collect(),
            full: self.full_until(repo, now).is_some(),
        }
    }

    /// The messages that asked for the head of `waiting`, which still needs that approval.
    fn of_head(&self, waiting: &Waiting) -> impl Iterator<Item = &Asked> {
        self.of(&waiting.repo, waiting.pull.number)
            .filter(|(_, pull)| pull.over.is_none() && pull.head == waiting.head)
            .map(|(asked, _)| asked)
    }

    /// The messages that asked for the head of `waiting` and were surely posted.
    fn posted(&self, waiting: &Waiting) -> impl Iterator<Item = &Asked> {
        self.of_head(waiting)
            .filter(|asked| !asked.reminder && matches!(asked.outcome, Outcome::Sent { .. }))
    }

    /// The directory entries of those who were mailed for the head of `waiting`.
    fn mailed_ids(&self, waiting: &Waiting) -> Vec<String> {
        let mails = self.posted(waiting).filter_map(|asked| asked.mail.as_ref());
        mails.flat_map(|mail| mail.ids.iter().cloned()).collect()
    }

    /// What may be sent for `waiting`: nothing for one left out, and nothing of a kind that a
    /// message which [settles](Asked::settles) it was of. Only a message that was surely posted
    /// is reminded of, and only where it went.
    fn wants(&self, waiting: &Waiting) -> Option<Kind> {
        let (repo, number) = (&waiting.repo, waiting.pull.number);
        if self.left_out(repo, number).is_some() {
            return None;
        }
        let settled = |reminder: bool| {
            let mut asked = self.of_head(waiting);
            asked.any(|asked| asked.reminder == reminder && asked.settles(&waiting.to))
        };
        if !settled(false) {
            return Some(Kind::Ask);
        }
        let posted = self.posted(waiting).any(|asked| asked.went_to(&waiting.to));
        let remind =
            waiting.remind.is_some() && posted && !settled(true) && !self.unreminded(repo, number);
        remind.then_some(Kind::Reminder)
    }

    /// Whether what `waiting` waits for may not be sent any more.
    fn is_done(&self, waiting: &Waiting) -> bool {
        self.wants(waiting) != Some(waiting.kind)
    }

    /// From when a message may ask for `waiting`, as of `now_ms`.
    fn ready_ms(&self, waiting: &Waiting, now_ms: i64) -> i64 {
        let since = waiting.since_ms.max(waiting.again_ms);
        match waiting.kind {
            Kind::Ask => self
                .of(&waiting.repo, waiting.pull.number)
                .map(|(asked, _)| {
                    let not_posted = matches!(
                        asked.outcome,
                        Outcome::NotSent { .. } | Outcome::Refused { .. }
                    );
                    asked.at_ms + if not_posted { RETRY_MS } else { APART_MS }
                })
                .fold(since, i64::max),
            Kind::Reminder => self
                .reminds_ms(waiting, (since + COLLECT_MS).max(now_ms))
                .unwrap_or(i64::MAX),
        }
    }

    /// When the delay of `waiting`'s reminder is over, counted from the last message that asked
    /// for it.
    fn delayed_ms(&self, waiting: &Waiting) -> Option<i64> {
        let asked = self.of_head(waiting);
        let last = asked
            .filter(|asked| !asked.reminder && asked.may_be_posted())
            .last()?;
        waiting.remind.as_ref()?.due_ms(last.at_ms)
    }

    /// When the reminder of `waiting` may go, not before `from_ms` and only within the working
    /// hours: once its [delay](Self::delayed_ms) is over, and an hour after a try that wasn't
    /// posted.
    fn reminds_ms(&self, waiting: &Waiting, from_ms: i64) -> Option<i64> {
        let again = (self.of_head(waiting))
            .filter(|asked| asked.reminder)
            .map(|asked| asked.at_ms + RETRY_MS)
            .fold(from_ms, i64::max);
        let due = self.delayed_ms(waiting)?.max(again);
        waiting.remind.as_ref()?.within_ms(due)
    }

    /// When `repo`'s next message of `kind` is due with what is in `queue`, as of `now`.
    fn due_ms(
        &self,
        queue: &[Waiting],
        repo: &RepoRef,
        kind: Kind,
        now: DateTime<Local>,
    ) -> Option<i64> {
        let now_ms = now.timestamp_millis();
        let full = self.full_until(repo, now);
        queue
            .iter()
            .filter(|waiting| {
                let of = waiting.kind == kind && same_repo(&waiting.repo, repo);
                of && waiting.to.no_one().is_none()
            })
            .map(|waiting| {
                let ready = self.ready_ms(waiting, now_ms);
                match (kind, full) {
                    (Kind::Ask, None) => ready + COLLECT_MS,
                    (Kind::Ask, Some(tomorrow)) => (ready + COLLECT_MS).max(tomorrow),
                    (Kind::Reminder, None) => ready,
                    // Tomorrow may have no working hours.
                    (Kind::Reminder, Some(tomorrow)) => (waiting.remind.as_ref())
                        .and_then(|remind| remind.within_ms(ready.max(tomorrow)))
                        .unwrap_or(i64::MAX),
                }
            })
            .min()
    }

    /// Where in `queue` the pull requests of `repo`'s next message of `kind` are that `may` be in
    /// it, if one is due `now`: those that wait longest first, and at most [`MAX_PULLS`]. A
    /// reminder takes those with it that were reported within minutes, once their own delay is
    /// over too, and the time to wait after a try or a look that failed.
    fn next(
        &self,
        queue: &[Waiting],
        repo: &RepoRef,
        kind: Kind,
        now: DateTime<Local>,
        may: impl Fn(&Waiting) -> bool,
    ) -> Vec<usize> {
        let now_ms = now.timestamp_millis();
        let due = self.due_ms(queue, repo, kind, now);
        if due.is_none_or(|due| due > now_ms) {
            return Vec::new();
        }
        let is_ready = |waiting: &Waiting| {
            let ready = self.ready_ms(waiting, now_ms);
            match kind {
                Kind::Ask => ready <= now_ms,
                Kind::Reminder => {
                    let own = self.reminds_ms(waiting, waiting.again_ms + COLLECT_MS);
                    ready < now_ms + COLLECT_MS && own.is_some_and(|own| own <= now_ms)
                }
            }
        };
        let mut chosen: Vec<usize> = (0..queue.len())
            .filter(|&at| {
                let waiting = &queue[at];
                let of = waiting.kind == kind && same_repo(&waiting.repo, repo);
                of && waiting.to.no_one().is_none() && is_ready(waiting) && may(waiting)
            })
            .collect();
        chosen.sort_by_key(|&at| queue[at].since_ms);
        chosen.truncate(MAX_PULLS);
        chosen
    }

    /// When the next day begins, if `repo` has all of today's messages.
    fn full_until(&self, repo: &RepoRef, now: DateTime<Local>) -> Option<i64> {
        let today = now.date_naive();
        let sent = self.messages.iter().filter(|asked| {
            asked.left() && same_repo(&asked.repo, repo) && day_of(asked.at_ms) == Some(today)
        });
        (sent.count() >= MAX_A_DAY).then(|| {
            today
                .succ_opt()
                .and_then(|day| {
                    day.and_time(NaiveTime::MIN)
                        .and_local_timezone(Local)
                        .earliest()
                })
                .map_or(now.timestamp_millis() + RETRY_MS, |day| {
                    day.timestamp_millis()
                })
        })
    }
}

/// The IDs of the channels whose last message with a clear answer was posted, by the log of the
/// profile in folder `dir`. While that can't be read, none is known.
pub(super) fn posted_in(dir: &Path) -> Vec<String> {
    let mut posted: Vec<String> = Vec::new();
    for asked in Log::read(&dir.join(FILE)).unwrap_or_default().messages {
        let Some(id) = asked.channel_id else { continue };
        match asked.outcome {
            Outcome::Sent { .. } if !posted.contains(&id) => posted.push(id),
            Outcome::Refused { .. } => posted.retain(|known| *known != id),
            _ => {}
        }
    }
    posted
}

/// The local date of `at_ms`, as Work IQ's budgets count days.
fn day_of(at_ms: i64) -> Option<NaiveDate> {
    let at = Local.timestamp_millis_opt(at_ms).single()?;
    Some(at.date_naive())
}

/// A pull request that waits for its message, as its step said it: the message says what the last
/// look finds instead (see [`Outbox::confirm`]).
struct Waiting {
    kind: Kind,
    repo: RepoRef,
    head: String,
    pull: PullRequest,
    to: To,
    remind: Option<Reminder>,
    /// When it was first reported (Unix milliseconds).
    since_ms: i64,
    /// From when it may be looked at again, after a look that couldn't tell whether it is still
    /// needed, or found that no message can hold it, or a check of its people that failed.
    again_ms: i64,
    /// Why no message can hold it, until then or until its step reports other facts.
    lacks: Option<String>,
    /// Why its repository's message couldn't be sent when it was last due.
    blocked: Option<String>,
}

impl Waiting {
    fn report(&self) -> Report {
        Report {
            repo: self.repo.clone(),
            head: self.head.clone(),
            pull: self.pull.clone(),
            to: self.to.clone(),
            remind: self.remind.clone(),
        }
    }

    fn is(&self, repo: &RepoRef, number: u64) -> bool {
        self.pull.number == number && same_repo(&self.repo, repo)
    }

    /// Why nothing can be sent for it now, if that is known.
    fn stopped(&self) -> Option<String> {
        (self.to.no_one())
            .or_else(|| self.lacks.clone())
            .or_else(|| self.blocked.clone())
    }
}

/// A profile's messages to code owners: what waits, and the log of what was sent.
pub struct Outbox {
    path: PathBuf,
    /// What the owner wants no reminder of.
    unreminded: PathBuf,
    clock: Arc<dyn Clock>,
    queue: Mutex<Vec<Waiting>>,
    /// Held while messages are sent, one after the other.
    turn: tokio::sync::Mutex<()>,
    /// The ID of the message being sent.
    in_flight: Mutex<Option<String>>,
}

/// The turn to send, one message after the other.
pub(super) struct Turn<'a> {
    _guard: tokio::sync::MutexGuard<'a, ()>,
}

/// A message on its way: on disk, and nowhere sent yet.
struct Reserved<'a> {
    asked: Asked,
    to: To,
    rendered: Rendered,
    _in_flight: InFlight<'a>,
}

/// Marks a message as being sent until it is dropped, also with a send that is given up.
struct InFlight<'a>(&'a Mutex<Option<String>>);

impl<'a> InFlight<'a> {
    fn of(slot: &'a Mutex<Option<String>>, id: &str) -> Self {
        *lock(slot) = Some(id.to_owned());
        Self(slot)
    }
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        *lock(self.0) = None;
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Outbox {
    /// The outbox of the profile in folder `dir` for channels, with nothing waiting.
    pub fn new(dir: &Path, clock: Arc<dyn Clock>) -> Self {
        Self::at(dir.join(FILE), dir.join(UNREMINDED_FILE), clock)
    }

    /// The same for mails.
    pub fn mails(dir: &Path, clock: Arc<dyn Clock>) -> Self {
        Self::at(dir.join(MAILS_FILE), dir.join(UNREMINDED_MAILS_FILE), clock)
    }

    fn at(path: PathBuf, unreminded: PathBuf, clock: Arc<dyn Clock>) -> Self {
        Self {
            path,
            unreminded,
            clock,
            queue: Mutex::default(),
            turn: tokio::sync::Mutex::default(),
            in_flight: Mutex::default(),
        }
    }

    fn log(&self) -> Result<Log> {
        let mut log = Log::read(&self.path)?;
        log.unreminded = read_lines(&self.unreminded)?;
        Ok(log)
    }

    /// Takes what a pull request's step reports on a poll. It waits for its repository's next
    /// message, or for the reminder once its head was asked for. While its checks run or failed,
    /// when it is left out, or when nothing is left to send, what waited of it is dropped.
    pub fn report(&self, report: Report) -> Result<()> {
        let Report {
            repo,
            head,
            pull,
            to,
            remind,
        } = report;
        ensure!(pull.number > 0, "a report names no pull request of {repo}");
        let mut waiting = Waiting {
            kind: Kind::Ask,
            repo,
            head,
            pull,
            to,
            remind,
            since_ms: self.now_ms(),
            again_ms: 0,
            lacks: None,
            blocked: None,
        };
        // Held while the log is read, so that a message that is being reserved isn't missed.
        let mut queue = lock(&self.queue);
        let checks = waiting.pull.checks;
        let unready = matches!(checks, Some(Checks::Running(_) | Checks::Failed(_)));
        let wants = if unready {
            None
        } else {
            let log = self.log()?;
            let wants = log.wants(&waiting);
            if wants == Some(Kind::Reminder) {
                let asked = log.mailed_ids(&waiting);
                waiting.to.remind_only(asked);
            }
            wants
        };
        waiting.kind = wants.unwrap_or(Kind::Ask);
        let at = queue
            .iter()
            .position(|known| known.is(&waiting.repo, waiting.pull.number));
        match (at, wants.is_none()) {
            (Some(at), true) => drop(queue.remove(at)),
            (None, true) => {}
            (Some(at), false) => {
                let known = &queue[at];
                let same = known.head == waiting.head
                    && known.pull == waiting.pull
                    && known.to == waiting.to;
                if known.kind == waiting.kind && (known.lacks.is_none() || same) {
                    waiting.since_ms = known.since_ms;
                    waiting.again_ms = known.again_ms;
                    waiting.lacks = known.lacks.clone();
                    waiting.blocked = known.blocked.clone();
                }
                queue[at] = waiting;
            }
            (None, false) => queue.push(waiting),
        }
        Ok(())
    }

    /// Takes that a pull request needs no approval any more: what isn't sent yet is cancelled,
    /// and if it needs one again, that is a new need, also on the same head.
    pub fn over(&self, repo: &RepoRef, number: u64, why: Over) -> Result<()> {
        self.unqueue(repo, number);
        let log = self.log()?;
        if log.of(repo, number).all(|(_, pull)| pull.over.is_some()) {
            return Ok(());
        }
        self.append(&Line::Over {
            at_ms: self.now_ms(),
            repo: repo.clone(),
            number,
            why,
            head: None,
        })
    }

    /// Takes that a look found the approval at `head`. Another head its step reported during
    /// that look still waits, as the approval may not hold for it.
    fn approved_at(&self, repo: &RepoRef, number: u64, head: &str) -> Result<()> {
        let newer = {
            let mut queue = lock(&self.queue);
            queue.retain(|waiting| !waiting.is(repo, number) || waiting.head != head);
            queue.iter().any(|waiting| waiting.is(repo, number))
        };
        if !newer {
            return self.over(repo, number, Over::Approved);
        }
        let log = self.log()?;
        let mut asked = log.of(repo, number);
        if asked.all(|(_, pull)| pull.over.is_some() || pull.head != head) {
            return Ok(());
        }
        self.append(&Line::Over {
            at_ms: self.now_ms(),
            repo: repo.clone(),
            number,
            why: Over::Approved,
            head: Some(head.to_owned()),
        })
    }

    /// Leaves a pull request out of every message from now on, for the owner. The others that
    /// wait with it aren't changed. A message on its way can't be taken back: [`Outbox::state`]
    /// still says how it ends. The log's lock is held throughout, as while a message is
    /// reserved, so that none is reserved in between.
    pub fn leave_out(&self, repo: &RepoRef, number: u64) -> Result<()> {
        let _lock = FileLock::acquire(&self.path)?;
        let mut queue = lock(&self.queue);
        let log = self.log()?;
        if log.left_out(repo, number).is_none() {
            let on_its_way = lock(&self.in_flight).clone();
            let first = log.of(repo, number).filter(|(asked, _)| !asked.reminder);
            let last = first.last().filter(|(asked, pull)| {
                let mut queued = queue.iter().filter(|waiting| waiting.is(repo, number));
                pull.over.is_none()
                    && asked.may_be_posted()
                    && (on_its_way.as_ref() == Some(&asked.id)
                        || queued.all(|waiting| waiting.head == pull.head))
            });
            let line = Line::LeftOut {
                at_ms: self.now_ms(),
                repo: repo.clone(),
                number,
                asked: last.map(|(asked, _)| asked.id.clone()),
            };
            append_line(&self.path, &line)?;
        }
        queue.retain(|waiting| !waiting.is(repo, number));
        Ok(())
    }

    /// Keeps reminders of a pull request from being sent from now on, for the owner. The
    /// messages that ask for its approval aren't changed, and a reminder on its way can't be
    /// taken back. The log's lock is held throughout, as in [`Outbox::leave_out`].
    pub fn dont_remind(&self, repo: &RepoRef, number: u64) -> Result<()> {
        let _lock = FileLock::acquire(&self.path)?;
        let mut queue = lock(&self.queue);
        if !self.log()?.unreminded(repo, number) {
            let line = Unreminded {
                at_ms: self.now_ms(),
                repo: repo.clone(),
                number,
            };
            append_line(&self.unreminded, &line)?;
        }
        queue.retain(|waiting| waiting.kind != Kind::Reminder || !waiting.is(repo, number));
        Ok(())
    }

    /// What a pull request's card says of the reminder of its message. None when there is
    /// nothing to say: no message waits for the approval, reminders are off, or its step hasn't
    /// reported since the message or since a restart.
    pub fn reminder(&self, repo: &RepoRef, number: u64) -> Result<Option<ReminderState>> {
        let queue = lock(&self.queue);
        let log = self.log()?;
        let first = log.of(repo, number).filter(|(asked, _)| !asked.reminder);
        let Some((_, pull)) = first.last().filter(|(_, pull)| pull.over.is_none()) else {
            return Ok(None);
        };
        let sent = log
            .of(repo, number)
            .filter(|(asked, of)| asked.reminder && of.over.is_none() && of.head == pull.head)
            .last()
            .map(|(asked, _)| asked);
        if let Some(sent) = sent
            && lock(&self.in_flight).as_ref() == Some(&sent.id)
        {
            return Ok(Some(ReminderState::Sending));
        }
        let mut queued = queue.iter().filter(|waiting| waiting.is(repo, number));
        if let Some(waiting) = queued.find(|waiting| waiting.kind == Kind::Reminder) {
            if let Some(why) = waiting.stopped() {
                return Ok(Some(ReminderState::Stopped { why }));
            }
            let now = self.clock.now();
            let ready = log.ready_ms(waiting, now.timestamp_millis());
            let due = log.due_ms(&queue, repo, Kind::Reminder, now);
            let at_ms = ready.max(due.unwrap_or(ready));
            return Ok((at_ms < i64::MAX).then_some(ReminderState::Waiting { at_ms }));
        }
        if let Some(sent) = sent.filter(|sent| sent.left()) {
            return Ok(Some(ReminderState::Ended(Box::new(sent.clone()))));
        }
        let off = log.unreminded(repo, number) && log.left_out(repo, number).is_none();
        Ok(off.then_some(ReminderState::Off))
    }

    /// What a pull request's card says of its message.
    pub fn state(&self, repo: &RepoRef, number: u64) -> Result<State> {
        let queue = lock(&self.queue);
        let log = self.log()?;
        let asked = |message: &Asked| {
            if lock(&self.in_flight).as_ref() == Some(&message.id) {
                State::Sending
            } else {
                State::Asked(Box::new(message.clone()))
            }
        };
        if let Some(left) = log.left_out(repo, number) {
            let too_late = log.of(repo, number).find(|(message, pull)| {
                left.asked.as_ref() == Some(&message.id)
                    && pull.over.is_none()
                    && message.may_be_posted()
            });
            return Ok(too_late.map_or(State::LeftOut, |(message, _)| asked(message)));
        }
        let first = log.of(repo, number).filter(|(asked, _)| !asked.reminder);
        let last = first.last().filter(|(_, pull)| pull.over.is_none());
        let mut queued = queue.iter().filter(|waiting| waiting.is(repo, number));
        let waiting = queued.find(|waiting| waiting.kind == Kind::Ask);
        if let Some(waiting) = waiting {
            if let Some(why) = waiting.stopped() {
                return Ok(State::Stopped { why });
            }
            let failed =
                last.is_some_and(|(asked, pull)| !asked.left() && pull.head == waiting.head);
            if !failed {
                let now = self.clock.now();
                let ready = log.ready_ms(waiting, now.timestamp_millis());
                let due = log.due_ms(&queue, repo, Kind::Ask, now);
                // One that isn't ready when the next message goes waits for a later one.
                let at_ms = due.filter(|due| ready <= *due);
                return Ok(State::Waiting {
                    at_ms: at_ms.unwrap_or(ready + COLLECT_MS),
                });
            }
        }
        Ok(last.map_or(State::NotAsked, |(message, _)| asked(message)))
    }

    /// Where the message goes that a pull request waits for, as its step reported it.
    pub(super) fn waits_for(&self, repo: &RepoRef, number: u64) -> Option<To> {
        let queue = lock(&self.queue);
        let waiting = queue.iter().find(|waiting| waiting.is(repo, number));
        waiting.map(|waiting| waiting.to.clone())
    }

    /// How the last messages ended that asked for the pull requests of `repo` in `heads`, by
    /// their number, at that head. How their reminders ended changes nothing of that.
    pub(super) fn ended(&self, repo: &RepoRef, heads: &[(u64, String)]) -> Result<Ended> {
        let log = self.log()?;
        let mut all = Ended::Went;
        for (number, head) in heads {
            let first = log.of(repo, *number).filter(|(asked, _)| !asked.reminder);
            match first
                .last()
                .filter(|(_, pull)| pull.over.is_none() && pull.head == *head)
            {
                Some((asked, _)) if asked.may_be_posted() => {}
                Some(_) => return Ok(Ended::Failed),
                None => all = Ended::New,
            }
        }
        Ok(all)
    }

    /// Whether it ever had a message.
    pub(super) fn used(&self) -> bool {
        self.path.exists()
    }

    /// Every message, oldest first.
    pub fn messages(&self) -> Result<Vec<Asked>> {
        Ok(self.log()?.messages)
    }

    /// The ID of the message this process is sending now, whose outcome isn't known yet.
    pub(super) fn sending(&self) -> Option<String> {
        lock(&self.in_flight).clone()
    }

    /// Sends the messages that are due with `sender`, one after the other, and gives how each
    /// ended. That one failed isn't an error. An error is the log's: a message that can't be
    /// saved first isn't sent.
    pub async fn send_due(&self, sender: &dyn Sender) -> Result<Vec<Asked>> {
        let _turn = self.turn.lock().await;
        let mut repos: Vec<RepoRef> = Vec::new();
        for waiting in lock(&self.queue).iter() {
            if !repos.iter().any(|repo| same_repo(repo, &waiting.repo)) {
                repos.push(waiting.repo.clone());
            }
        }
        let mut sent = Vec::new();
        for repo in &repos {
            // What was never asked for goes first, while the day has messages left.
            for kind in [Kind::Ask, Kind::Reminder] {
                loop {
                    let confirmed = self.confirm(repo, kind, sender).await?;
                    let Some(mut reserved) = self.reserve(repo, kind, sender, &confirmed)? else {
                        break;
                    };
                    let call = sender.send(repo, &reserved.to, &reserved.rendered);
                    self.ends(&mut reserved.asked, call).await?;
                    sent.push(reserved.asked);
                }
            }
        }
        Ok(sent)
    }

    /// Makes the `call` that posts `asked`, which is saved as about to be sent, and saves how it
    /// ended.
    async fn ends(&self, asked: &mut Asked, call: impl Future<Output = Answer>) -> Result<()> {
        let answer = tokio::time::timeout(SEND_TIMEOUT, call)
            .await
            .unwrap_or_else(|_| Answer::NoAnswer {
                why: format!("no answer came in {} minutes", SEND_TIMEOUT.as_secs() / 60),
            });
        let outcome = Outcome::from(answer);
        self.append(&Line::Ended {
            id: asked.id.clone(),
            outcome: outcome.clone(),
        })?;
        asked.outcome = outcome;
        Ok(())
    }

    /// Waits until no other message is being sent, and keeps others from it until it is dropped.
    pub(super) async fn turn(&self) -> Turn<'_> {
        Turn {
            _guard: self.turn.lock().await,
        }
    }

    /// What the log has of pull requests `numbers` of `repo` now.
    pub(super) fn before(&self, repo: &RepoRef, numbers: &[u64]) -> Result<Before> {
        Ok(self.log()?.before(repo, numbers, self.clock.now()))
    }

    /// Sends `message`, which the owner confirmed, with `call`, and gives how it ended. None,
    /// without making the call, when it can't be [reserved](Outbox::reserve_by_hand) as the owner
    /// was shown it. On an error, nothing was sent. When how it ended can't be saved, it may have
    /// been sent, as the log says then too.
    pub(super) async fn send_by_hand(
        &self,
        _turn: &Turn<'_>,
        message: ByHand<'_>,
        call: impl Future<Output = Answer>,
    ) -> Result<Option<Asked>> {
        let reserved = self.reserve_by_hand(message);
        let Some((mut asked, _in_flight)) = reserved.context("nothing was sent")? else {
            return Ok(None);
        };
        if let Err(error) = self.ends(&mut asked, call).await {
            let why = format!("how the message ended can't be saved: {error:#}");
            asked.outcome = Outcome::MayHaveBeenSent {
                why: Some(clean_to(&why, WHY_CHARS)),
            };
        }
        Ok(Some(asked))
    }

    /// Saves that `message` is about to be sent, and drops what waits of its pull requests. None
    /// when the log has a message for one of them that the owner wasn't shown, one of them is
    /// left out, or the day's messages are used up. All of it is under the log's lock, as the
    /// queue's messages are (see [`Outbox::reserve`]).
    fn reserve_by_hand(&self, message: ByHand<'_>) -> Result<Option<(Asked, InFlight<'_>)>> {
        let ByHand {
            repo,
            to,
            rendered,
            heads,
            before,
        } = message;
        let mut pulls = Vec::with_capacity(rendered.pulls.len());
        for pull in &rendered.pulls {
            let head = heads.iter().find(|(number, _)| *number == pull.number);
            let (_, head) = head.with_context(|| format!("#{} has no head", pull.number))?;
            pulls.push(AskedPull {
                number: pull.number,
                url: pull.url.clone(),
                head: head.clone(),
                people: pull.people.clone(),
                over: None,
            });
        }
        let now = self.clock.now();
        let _lock = FileLock::acquire(&self.path)?;
        let mut queue = lock(&self.queue);
        let numbers: Vec<u64> = pulls.iter().map(|pull| pull.number).collect();
        let known = self.log()?.before(repo, &numbers, now);
        let unseen = known.ids().iter().any(|id| !before.contains(id));
        if known.full || !known.left_out.is_empty() || unseen {
            return Ok(None);
        }
        let asked = Asked {
            id: crate::shelves::new_id(),
            at_ms: now.timestamp_millis(),
            repo: repo.clone(),
            to: to.describe(),
            channel_id: to.channel_id(),
            mail: to.mailed(),
            pulls,
            by_hand: true,
            reminder: false,
            outcome: Outcome::default(),
        };
        append_line(&self.path, &Line::Sending(Box::new(asked.clone())))?;
        queue.retain(|waiting| asked.pull(&waiting.repo, waiting.pull.number).is_none());
        let in_flight = InFlight::of(&self.in_flight, &asked.id);
        Ok(Some((asked, in_flight)))
    }

    /// The pull requests of `repo`'s next message of `kind`, if one is due and can be sent now,
    /// which `sender` finds still wait only for the approval, as it found them. A step's report
    /// that comes meanwhile changes what waits, not these: the message is made of them alone.
    /// While nothing can be sent, none is looked at.
    async fn confirm(
        &self,
        repo: &RepoRef,
        kind: Kind,
        sender: &dyn Sender,
    ) -> Result<Vec<Report>> {
        let due: Vec<Report> = {
            let queue = lock(&self.queue);
            let log = self.log()?;
            log.next(&queue, repo, kind, self.clock.now(), |waiting| {
                !log.is_done(waiting)
            })
            .into_iter()
            .map(|at| queue[at].report())
            .collect()
        };
        if due.is_empty() {
            return Ok(Vec::new());
        }
        let pulls: Vec<PullRequest> = due.iter().map(|report| report.pull.clone()).collect();
        let stopped = sender.draft(repo, &pulls).err();
        let mut confirmed = Vec::new();
        for report in due {
            let number = report.pull.number;
            let still = match &stopped {
                Some(_) => None,
                None => Some(
                    tokio::time::timeout(LOOK_TIMEOUT, sender.still(&report))
                        .await
                        .unwrap_or_else(|_| {
                            Still::Unknown("looking at the pull request took too long".to_owned())
                        }),
                ),
            };
            if let Some(Still::Over(why)) = still {
                match why {
                    Over::Approved => self.approved_at(repo, number, &report.head)?,
                    Over::Merged | Over::Closed => self.over(repo, number, why)?,
                }
                continue;
            }
            let mut queue = lock(&self.queue);
            // Left out, approved or pushed to meanwhile: that counts, not this look.
            let Some(at) = queue.iter().position(|waiting| {
                waiting.kind == kind && waiting.is(repo, number) && waiting.head == report.head
            }) else {
                continue;
            };
            match still {
                None => queue[at].blocked = stopped.clone(),
                // Reminders were turned off since the last report.
                Some(Still::Needed(found)) if kind == Kind::Reminder && found.remind.is_none() => {
                    drop(queue.remove(at));
                }
                Some(Still::Needed(mut found)) if found.head == report.head => {
                    if kind == Kind::Reminder {
                        let asked = self.log()?.mailed_ids(&queue[at]);
                        found.to.remind_only(asked);
                    }
                    queue[at].remind = found.remind.clone();
                    queue[at].lacks = None;
                    queue[at].blocked = None;
                    confirmed.push(*found);
                }
                Some(Still::Unknown(why)) => {
                    queue[at].again_ms = self.now_ms();
                    queue[at].lacks = None;
                    queue[at].blocked = Some(clean_to(&why, WHY_CHARS));
                }
                Some(_) => drop(queue.remove(at)),
            }
        }
        if confirmed.is_empty() {
            return Ok(confirmed);
        }
        let checked = sender.checked(&mut confirmed).await;
        let mut queue = lock(&self.queue);
        confirmed.retain(|report| {
            let number = report.pull.number;
            let waiting = (queue.iter_mut()).find(|waiting| {
                waiting.kind == kind && waiting.is(repo, number) && waiting.head == report.head
            });
            let Some(waiting) = waiting else {
                return false;
            };
            if let Err(why) = &checked {
                // Each try calls Work IQ, and what fails it, as a sign-in that ended, can last.
                waiting.again_ms = self.now_ms() + RETRY_MS - COLLECT_MS;
                waiting.blocked = Some(clean_to(why, WHY_CHARS));
                return false;
            }
            let no_one = report.to.no_one();
            if no_one.is_some() {
                waiting.again_ms = self.now_ms() + RETRY_MS - COLLECT_MS;
                waiting.lacks.clone_from(&no_one);
            }
            no_one.is_none()
        });
        Ok(confirmed)
    }

    /// Takes `repo`'s next message of `kind` from what waits and is `confirmed`, with what the
    /// look found of each, if one is due and can be sent, and saves that it is about to be sent.
    /// Everything is checked again under the log's lock, so that another process that sends can't
    /// have asked for the same.
    fn reserve(
        &self,
        repo: &RepoRef,
        kind: Kind,
        sender: &dyn Sender,
        confirmed: &[Report],
    ) -> Result<Option<Reserved<'_>>> {
        if confirmed.is_empty() {
            return Ok(None);
        }
        let now = self.clock.now();
        let now_ms = now.timestamp_millis();
        let _lock = FileLock::acquire(&self.path)?;
        let mut queue = lock(&self.queue);
        let log = self.log()?;
        queue.retain(|waiting| !same_repo(&waiting.repo, repo) || !log.is_done(waiting));
        let found = |waiting: &Waiting| {
            (confirmed.iter()).find(|found| {
                found.pull.number == waiting.pull.number && found.head == waiting.head
            })
        };
        let mut chosen = log.next(&queue, repo, kind, now, |waiting| found(waiting).is_some());
        let whom = |at: usize| found(&queue[at])?.to.whom();
        let whoms: Vec<&Whom> = chosen.iter().filter_map(|&at| whom(at)).collect();
        if !whoms.is_empty() {
            // The others go in the next mail.
            let together = Whom::together(&whoms).into_iter();
            chosen = together.map(|place| chosen[place]).collect();
        }
        let (to, rendered) = loop {
            if chosen.is_empty() {
                return Ok(None);
            }
            let pulls: Vec<PullRequest> = (chosen.iter())
                .filter_map(|&at| Some(found(&queue[at])?.pull.clone()))
                .collect();
            let stopped = match sender.draft(repo, &pulls) {
                Err(why) => why,
                Ok(Draft { to, message }) => {
                    // The channel was changed since they were reported: their reminders are
                    // cancelled, and the others go in the next one.
                    let gone: Vec<u64> = (chosen.iter().map(|&at| &queue[at]))
                        .filter(|waiting| !log.posted(waiting).any(|asked| asked.went_to(&to)))
                        .map(|waiting| waiting.pull.number)
                        .collect();
                    if kind == Kind::Reminder && !gone.is_empty() {
                        queue.retain(|waiting| !gone.iter().any(|at| waiting.is(repo, *at)));
                        return Ok(None);
                    }
                    let message = Message {
                        host: repo.host.clone(),
                        repository: repo.slug.clone(),
                        pulls,
                        reminder: kind == Kind::Reminder,
                        ..message
                    };
                    match render(&message) {
                        Ok(rendered) => {
                            let whoms =
                                chosen.iter().filter_map(|&at| found(&queue[at])?.to.whom());
                            let to = match to {
                                To::Channel(_) => to,
                                To::Mail(_) => To::Mail(Whom::all(whoms)),
                            };
                            break (to, rendered);
                        }
                        Err(refused) => {
                            let lacking = match &refused {
                                Refused::Missing { pull, .. } => chosen
                                    .iter()
                                    .position(|&at| Some(queue[at].pull.number) == *pull),
                                // The last waits for the next message, unless it is alone.
                                Refused::TooLong(_) if chosen.len() > 1 => {
                                    chosen.pop();
                                    continue;
                                }
                                Refused::TooLong(_) => Some(0),
                                Refused::TooManyPulls(_) => None,
                            };
                            if let Some(at) = lacking {
                                let waiting = &mut queue[chosen.remove(at)];
                                waiting.lacks = Some(refused.why_and_fix(&repo.host));
                                waiting.again_ms = now_ms + RETRY_MS - COLLECT_MS;
                                continue;
                            }
                            refused.to_string()
                        }
                    }
                }
            };
            for at in chosen {
                queue[at].blocked = Some(stopped.clone());
            }
            return Ok(None);
        };
        let pulls = rendered.pulls.iter().filter_map(|pull| {
            let waiting = queue.iter().find(|w| w.is(repo, pull.number))?;
            Some(AskedPull {
                number: pull.number,
                url: pull.url.clone(),
                head: waiting.head.clone(),
                people: pull.people.clone(),
                over: None,
            })
        });
        let asked = Asked {
            id: crate::shelves::new_id(),
            at_ms: now_ms,
            repo: repo.clone(),
            to: to.describe(),
            channel_id: to.channel_id(),
            mail: to.mailed(),
            pulls: pulls.collect(),
            by_hand: false,
            reminder: kind == Kind::Reminder,
            outcome: Outcome::default(),
        };
        append_line(&self.path, &Line::Sending(Box::new(asked.clone())))?;
        queue.retain(|waiting| asked.pull(&waiting.repo, waiting.pull.number).is_none());
        Ok(Some(Reserved {
            _in_flight: InFlight::of(&self.in_flight, &asked.id),
            asked,
            to,
            rendered,
        }))
    }

    /// Drops a pull request that waits for its message, as it needs something else too or its
    /// step ended. A later report queues it again.
    pub(super) fn unqueue(&self, repo: &RepoRef, number: u64) {
        lock(&self.queue).retain(|waiting| !waiting.is(repo, number));
    }

    fn append(&self, line: &Line) -> Result<()> {
        let _lock = FileLock::acquire(&self.path)?;
        append_line(&self.path, line)
    }

    pub(super) fn now_ms(&self) -> i64 {
        self.clock.now().timestamp_millis()
    }

    /// Whether the delay of `reminder` is over for each of `numbers` of `repo`, counted from the
    /// last message that asked for it.
    pub(super) fn delay_is_over(
        &self,
        repo: &RepoRef,
        mut numbers: impl Iterator<Item = u64>,
        reminder: &Reminder,
    ) -> Result<bool> {
        let log = self.log()?;
        let now_ms = self.now_ms();
        Ok(numbers.all(|number| {
            log.of(repo, number)
                .filter(|(asked, _)| !asked.reminder && asked.may_be_posted())
                .last()
                .and_then(|(asked, _)| reminder.due_ms(asked.at_ms))
                .is_some_and(|due| due <= now_ms)
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::super::message::{Person, sample};
    use super::super::reminder::WorkingHours;
    use super::*;

    struct TestClock(Mutex<DateTime<Local>>);

    impl Clock for TestClock {
        fn now(&self) -> DateTime<Local> {
            *lock(&self.0)
        }
    }

    /// Posts nowhere: keeps what it is given and gives the answers it is told, else that it was
    /// posted.
    #[derive(Default)]
    struct Fake {
        posts: Mutex<Vec<Rendered>>,
        /// Whether it mails, not posts.
        mails: bool,
        /// The channel it posts in now, when not in Reviews.
        channel: Mutex<Option<To>>,
        /// Where each went.
        went: Mutex<Vec<To>>,
        /// Who isn't a member any more in the next last check of a mail's people.
        gone: Mutex<Vec<String>>,
        /// Why that check fails, once.
        unchecked: Mutex<Option<String>>,
        /// How often that check was made.
        checks: Mutex<usize>,
        answers: Mutex<VecDeque<Answer>>,
        /// Why nothing can be sent now.
        off: Mutex<Option<String>>,
        /// Whether a call never gets an answer.
        hangs: bool,
        /// The log, which can't be written once a message is drafted.
        breaks: Option<PathBuf>,
        /// What the last look at a pull request finds, by its number, else that it is needed.
        still: Mutex<Vec<(u64, Still)>>,
        looks: Mutex<Vec<u64>>,
    }

    #[async_trait]
    impl Sender for Fake {
        async fn still(&self, report: &Report) -> Still {
            let number = report.pull.number;
            lock(&self.looks).push(number);
            let still = lock(&self.still);
            let told = still.iter().find(|(at, _)| *at == number);
            told.map_or_else(
                || Still::Needed(Box::new(report.clone())),
                |(_, still)| still.clone(),
            )
        }

        fn draft(&self, _repo: &RepoRef, _pulls: &[PullRequest]) -> Result<Draft, String> {
            if let Some(why) = lock(&self.off).clone() {
                return Err(why);
            }
            // Drafted once before the last look, and again for the message itself.
            if let Some(log) = self
                .breaks
                .as_ref()
                .filter(|_| !lock(&self.looks).is_empty())
            {
                std::fs::create_dir(log).unwrap();
            }
            Ok(Draft {
                to: if self.mails {
                    To::Mail(Whom::default())
                } else {
                    let now = lock(&self.channel).clone();
                    now.unwrap_or_else(|| channel("Reviews"))
                },
                message: Message {
                    holding_up: None,
                    ..sample()
                },
            })
        }

        async fn checked(&self, reports: &mut [Report]) -> Result<(), String> {
            *lock(&self.checks) += 1;
            let mut gone = lock(&self.gone);
            for report in reports {
                if let To::Mail(whom) = &mut report.to {
                    whom.people.retain(|person| !gone.contains(&person.name));
                }
            }
            gone.clear();
            lock(&self.unchecked).take().map_or(Ok(()), Err)
        }

        async fn send(&self, _repo: &RepoRef, to: &To, message: &Rendered) -> Answer {
            lock(&self.went).push(to.clone());
            lock(&self.posts).push(message.clone());
            if self.hangs {
                std::future::pending::<()>().await;
            }
            lock(&self.answers).pop_front().unwrap_or(Answer::Posted {
                message_id: Some("1".into()),
                link: Some("https://teams.microsoft.com/l/message/1".into()),
            })
        }
    }

    impl Fake {
        fn answering(answer: Answer) -> Self {
            Self {
                answers: Mutex::new([answer].into()),
                ..Self::default()
            }
        }

        fn hanging() -> Self {
            Self {
                hangs: true,
                ..Self::default()
            }
        }

        /// The pull requests of each message posted.
        fn asked(&self) -> Vec<Vec<u64>> {
            lock(&self.posts)
                .iter()
                .map(|post| post.pulls.iter().map(|pull| pull.number).collect())
                .collect()
        }
    }

    /// An outbox in a folder of its own, at 8:00.
    struct Boss {
        dir: tempfile::TempDir,
        clock: Arc<TestClock>,
        outbox: Outbox,
    }

    impl Boss {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let start = Local.with_ymd_and_hms(2026, 6, 10, 8, 0, 0).unwrap();
            let clock = Arc::new(TestClock(Mutex::new(start)));
            let outbox = Outbox::new(dir.path(), clock.clone());
            Self { dir, clock, outbox }
        }

        fn restart(&mut self) {
            self.outbox = Outbox::new(self.dir.path(), self.clock.clone());
        }

        fn wait(&self, minutes: i64) {
            *lock(&self.clock.0) += chrono::Duration::minutes(minutes);
        }

        fn now_ms(&self) -> i64 {
            self.clock.now().timestamp_millis()
        }

        /// Sets the clock to a time in June 2026, whose 10th is a Wednesday.
        fn at(&self, day: u32, hour: u32, minute: u32) {
            *lock(&self.clock.0) = june(day, hour, minute);
        }

        fn report(&self, number: u64, head: &str) {
            self.outbox.report(report(&shop(), number, head)).unwrap();
        }

        /// Reports `number`, whose people are reminded after `remind` of Monday to Friday, 9 to
        /// 17.
        fn reminds(&self, number: u64, head: &str, remind: &str) {
            let remind = Reminder::of(remind.parse().unwrap(), &WorkingHours::default());
            let report = Report {
                remind: remind.unwrap(),
                ..report(&shop(), number, head)
            };
            self.outbox.report(report).unwrap();
        }

        fn reminder(&self, number: u64) -> Option<ReminderState> {
            self.outbox.reminder(&shop(), number).unwrap()
        }

        fn state(&self, number: u64) -> State {
            self.outbox.state(&shop(), number).unwrap()
        }

        /// How the last message that asked for `number` ended.
        fn outcome(&self, number: u64) -> Outcome {
            match self.state(number) {
                State::Asked(asked) => asked.outcome,
                other => panic!("{other:?}"),
            }
        }

        async fn send(&self, sender: &Fake) -> usize {
            self.outbox.send_due(sender).await.unwrap().len()
        }

        fn log(&self) -> String {
            std::fs::read_to_string(self.dir.path().join(FILE)).unwrap_or_default()
        }
    }

    fn june(day: u32, hour: u32, minute: u32) -> DateTime<Local> {
        Local
            .with_ymd_and_hms(2026, 6, day, hour, minute, 0)
            .unwrap()
    }

    /// A reminder that waits for that time in June.
    fn waits_for(day: u32, hour: u32, minute: u32) -> Option<ReminderState> {
        let at_ms = june(day, hour, minute).timestamp_millis();
        Some(ReminderState::Waiting { at_ms })
    }

    fn shop() -> RepoRef {
        repo("github.com")
    }

    fn repo(host: &str) -> RepoRef {
        RepoRef {
            host: host.into(),
            slug: "acme/shop".into(),
        }
    }

    fn channel(name: &str) -> To {
        To::Channel(ChannelRef {
            team: "Shop".into(),
            channel: name.into(),
            ..ChannelRef::default()
        })
    }

    fn report(repo: &RepoRef, number: u64, head: &str) -> Report {
        Report {
            repo: repo.clone(),
            head: head.into(),
            pull: PullRequest {
                number,
                url: format!("https://{}/{}/pull/{number}", repo.host, repo.slug),
                builds_on: None,
                ..sample().pulls.remove(0)
            },
            to: channel("Reviews"),
            remind: None,
        }
    }

    fn with_checks(number: u64, head: &str, checks: Checks) -> Report {
        let mut report = report(&shop(), number, head);
        report.pull.checks = Some(checks);
        report
    }

    /// Just before a message, each of its pull requests is looked at again: one that is
    /// approved, needs more than the approval or can't be read isn't asked for, and the message
    /// says what the look found of the others. While messages are off, nothing is looked at.
    #[tokio::test]
    async fn a_message_asks_only_for_what_still_needs_the_approval() {
        let boss = Boss::new();
        let teams = Fake::default();
        for number in 1..=4 {
            boss.report(number, "a");
        }
        let mut fresh = report(&shop(), 1, "a");
        fresh.pull.title = "As the boss read it".into();
        *lock(&teams.still) = vec![
            (1, Still::Needed(Box::new(fresh))),
            (2, Still::Over(Over::Approved)),
            (3, Still::NotNow),
            (4, Still::Unknown("GitHub didn't answer".into())),
        ];
        *lock(&teams.off) = Some("messages are off".into());
        boss.wait(5);
        assert_eq!(boss.send(&teams).await, 0);
        assert!(lock(&teams.looks).is_empty());

        *lock(&teams.off) = None;
        assert_eq!(boss.send(&teams).await, 1);
        assert_eq!(teams.asked(), [[1]]);
        assert!(lock(&teams.posts)[0].text.contains("As the boss read it"));
        assert_eq!(boss.state(2), State::NotAsked);
        assert_eq!(boss.state(3), State::NotAsked);
        let why = "GitHub didn't answer".to_owned();
        assert_eq!(boss.state(4), State::Stopped { why });

        // Looked at again 5 minutes later, not on each turn of the timer.
        lock(&teams.looks).clear();
        boss.wait(4);
        assert_eq!(boss.send(&teams).await, 0);
        assert!(lock(&teams.looks).is_empty());
        lock(&teams.still).clear();
        boss.wait(1);
        assert_eq!(boss.send(&teams).await, 1);
        assert_eq!(teams.asked(), [[1], [4]]);
    }

    /// While the last look at one pull request takes its time, a step's report of another that was
    /// looked at already doesn't put a worker's words in the message in place of what was found.
    #[tokio::test]
    async fn a_report_during_the_last_look_never_replaces_what_the_look_found() {
        let boss = Boss::new();
        let mut found = report(&shop(), 1, "a");
        found.pull.title = "As the boss read it".into();
        let mut told = report(&shop(), 1, "a");
        told.pull.title = "As its worker says".into();
        boss.outbox.report(told.clone()).unwrap();
        boss.report(2, "a");
        let teams = Fake {
            still: Mutex::new(vec![(1, Still::Needed(Box::new(found)))]),
            ..Fake::default()
        };
        let looking = Looking {
            teams: &teams,
            meanwhile: |report: &Report| {
                if report.pull.number == 2 {
                    boss.outbox.report(told.clone()).unwrap();
                }
            },
        };
        boss.wait(5);
        assert_eq!(boss.outbox.send_due(&looking).await.unwrap().len(), 1);
        assert_eq!(teams.asked(), [[1, 2]]);
        let text = lock(&teams.posts)[0].text.clone();
        assert!(text.contains("As the boss read it"), "{text}");
        assert!(!text.contains("As its worker says"), "{text}");
    }

    /// Another process of the profile, such as a plan run from a terminal, has a queue of its
    /// own, but the same log: what both looked at at once, only one asks for.
    #[tokio::test]
    async fn two_processes_that_wait_for_the_same_approval_send_one_message() {
        let boss = Boss::new();
        let other = Outbox::new(boss.dir.path(), boss.clock.clone());
        boss.report(1, "a");
        other.report(report(&shop(), 1, "a")).unwrap();
        boss.wait(5);
        let teams = Fake::default();
        let looking = Looking {
            teams: &teams,
            meanwhile: |_: &Report| {},
        };
        let (one, two) = tokio::join!(boss.outbox.send_due(&looking), other.send_due(&looking));
        assert_eq!(one.unwrap().len() + two.unwrap().len(), 1);
        assert_eq!(
            *lock(&teams.looks),
            [1, 1],
            "both looked before either sent"
        );
        assert_eq!(teams.asked(), [[1]]);
        assert!(matches!(boss.outcome(1), Outcome::Sent { .. }));
    }

    /// Posts as `teams` does, but `meanwhile` happens during each last look, and others go on.
    struct Looking<'a, F> {
        teams: &'a Fake,
        meanwhile: F,
    }

    #[async_trait]
    impl<F: Fn(&Report) + Send + Sync> Sender for Looking<'_, F> {
        async fn still(&self, report: &Report) -> Still {
            let still = self.teams.still(report).await;
            (self.meanwhile)(report);
            tokio::task::yield_now().await;
            still
        }

        fn draft(&self, repo: &RepoRef, pulls: &[PullRequest]) -> Result<Draft, String> {
            self.teams.draft(repo, pulls)
        }

        async fn send(&self, repo: &RepoRef, to: &To, message: &Rendered) -> Answer {
            self.teams.send(repo, to, message).await
        }
    }

    #[tokio::test]
    async fn two_polls_of_a_pull_request_send_one_message() {
        let boss = Boss::new();
        let teams = Fake::default();
        assert_eq!(boss.state(1), State::NotAsked);
        let due = boss.now_ms() + COLLECT_MS;
        boss.report(1, "a");
        boss.wait(3);
        boss.report(1, "a");
        assert_eq!(boss.state(1), State::Waiting { at_ms: due });
        boss.wait(1);
        assert_eq!(boss.send(&teams).await, 0);
        boss.wait(1);
        assert_eq!(boss.send(&teams).await, 1);
        assert!(matches!(boss.outcome(1), Outcome::Sent { link: Some(_) }));

        // Polls after it, also once 4 hours are over, need nothing more.
        for _ in 0..3 {
            boss.report(1, "a");
            boss.wait(5 * 60);
            assert_eq!(boss.send(&teams).await, 0);
        }
        assert_eq!(teams.asked(), [[1]]);
    }

    #[tokio::test]
    async fn pull_requests_of_two_plans_in_a_repository_make_one_message() {
        let boss = Boss::new();
        let teams = Fake::default();
        boss.report(1, "a");
        boss.wait(4);
        // Another plan's, as its worker writes the repository's name.
        let mut other = report(&shop(), 2, "b");
        other.repo.slug = "Acme/Shop".into();
        boss.outbox.report(other).unwrap();
        boss.wait(1);
        assert_eq!(boss.send(&teams).await, 1);
        assert_eq!(teams.asked(), [[1, 2]]);
    }

    #[tokio::test]
    async fn repositories_of_one_name_on_two_hosts_get_a_message_each() {
        let boss = Boss::new();
        let teams = Fake::default();
        let ghe = repo("corp.ghe.com");
        boss.report(1, "a");
        boss.outbox.report(report(&ghe, 1, "a")).unwrap();
        boss.wait(5);
        assert_eq!(boss.send(&teams).await, 2);
        let messages = boss.outbox.messages().unwrap();
        let of: Vec<&RepoRef> = messages.iter().map(|asked| &asked.repo).collect();
        assert_eq!(of, [&shop(), &ghe]);

        // What ends one's need leaves the other's.
        boss.outbox.over(&ghe, 1, Over::Merged).unwrap();
        assert_eq!(boss.outbox.state(&ghe, 1).unwrap(), State::NotAsked);
        assert!(matches!(boss.state(1), State::Asked(_)));
    }

    #[tokio::test]
    async fn more_pull_requests_than_a_message_holds_go_in_the_next() {
        let boss = Boss::new();
        let teams = Fake::default();
        for number in 1..=11 {
            boss.report(number, "a");
        }
        boss.wait(5);
        assert_eq!(boss.send(&teams).await, 2);
        assert_eq!(teams.asked(), [(1..=10).collect::<Vec<_>>(), vec![11]]);
    }

    #[tokio::test]
    async fn a_restart_between_saving_and_sending_never_sends_again() {
        let mut boss = Boss::new();
        let lost = Fake::hanging();
        boss.report(1, "a");
        boss.wait(5);
        {
            // Proofkin stops while the call is under way: its future is dropped.
            let sending = boss.outbox.send_due(&lost);
            tokio::pin!(sending);
            assert!(futures_util::poll!(sending.as_mut()).is_pending());
            assert_eq!(lost.asked(), [[1]]);
            assert!(boss.log().contains(r#""event":"sending""#));
            assert_eq!(boss.state(1), State::Sending);
        }
        assert_eq!(boss.outcome(1), Outcome::MayHaveBeenSent { why: None });

        boss.restart();
        assert_eq!(boss.outcome(1), Outcome::MayHaveBeenSent { why: None });
        let teams = Fake::default();
        for _ in 0..3 {
            boss.report(1, "a");
            boss.wait(5 * 60);
            assert_eq!(boss.send(&teams).await, 0);
        }
        assert_eq!(boss.outcome(1), Outcome::MayHaveBeenSent { why: None });
    }

    #[tokio::test]
    async fn a_restart_before_saving_sends_one_message_after_the_next_report() {
        let mut boss = Boss::new();
        let teams = Fake::default();
        boss.report(1, "a");
        boss.wait(4);
        boss.restart();
        assert_eq!(boss.log(), "");
        boss.report(1, "a");
        boss.wait(4);
        assert_eq!(boss.send(&teams).await, 0);
        boss.wait(1);
        assert_eq!(boss.send(&teams).await, 1);
        boss.restart();
        boss.report(1, "a");
        boss.wait(5 * 60);
        assert_eq!(boss.send(&teams).await, 0);
        assert_eq!(teams.asked(), [[1]]);
    }

    #[tokio::test]
    async fn a_message_that_cant_be_saved_first_isnt_sent() {
        let boss = Boss::new();
        let log = boss.dir.path().join(FILE);
        let breaking = Fake {
            breaks: Some(log.clone()),
            ..Fake::default()
        };
        boss.report(1, "a");
        boss.wait(5);
        assert!(boss.outbox.send_due(&breaking).await.is_err());
        assert!(breaking.asked().is_empty());

        // It still waits, and goes once it can be saved.
        std::fs::remove_dir(&log).unwrap();
        let teams = Fake::default();
        assert_eq!(boss.send(&teams).await, 1);
        assert_eq!(teams.asked(), [[1]]);
    }

    /// A message the owner confirmed says whether it was sent when the log can't be written: it
    /// wasn't when that it is about to be sent can't be saved, and may have been when how it
    /// ended can't.
    #[tokio::test]
    async fn the_owners_message_says_whether_it_was_sent_when_the_log_cant_be_written() {
        for posts in [false, true] {
            let boss = Boss::new();
            let log = boss.dir.path().join(FILE);
            if !posts {
                std::fs::create_dir(&log).unwrap();
            }
            let (repo, to) = (shop(), channel("Reviews"));
            let rendered = render(&sample()).unwrap();
            let message = ByHand {
                repo: &repo,
                to: &to,
                rendered: &rendered,
                heads: &[(101, "a".to_owned()), (102, "b".to_owned())],
                before: &[],
            };
            let mut posted = false;
            let call = async {
                posted = true;
                std::fs::remove_file(&log).unwrap();
                std::fs::create_dir(&log).unwrap();
                Answer::Posted {
                    message_id: None,
                    link: None,
                }
            };
            let turn = boss.outbox.turn().await;
            let sent = boss.outbox.send_by_hand(&turn, message, call).await;
            assert_eq!(posted, posts);
            if !posts {
                let error = format!("{:#}", sent.unwrap_err());
                assert!(error.starts_with("nothing was sent: "), "{error}");
                continue;
            }
            let outcome = sent.unwrap().unwrap().outcome;
            let Outcome::MayHaveBeenSent { why: Some(why) } = outcome else {
                panic!("{outcome:?}");
            };
            let said = "how the message ended can't be saved: ";
            assert!(why.starts_with(said), "{why}");
        }
    }

    /// One the owner sent that certainly wasn't posted isn't tried again by the queue, as they
    /// were told. They may ask again, and the queue asks for a new head.
    #[tokio::test]
    async fn the_owners_message_that_wasnt_posted_is_only_sent_again_by_the_owner() {
        let boss = Boss::new();
        let teams = Fake::default();
        let (repo, to) = (shop(), channel("Reviews"));
        let rendered = render(&sample()).unwrap();
        let by_hand = async |answer: Answer| {
            let message = ByHand {
                repo: &repo,
                to: &to,
                rendered: &rendered,
                heads: &[(101, "a".to_owned()), (102, "b".to_owned())],
                before: &[],
            };
            let turn = boss.outbox.turn().await;
            let call = async { answer };
            let sent = boss.outbox.send_by_hand(&turn, message, call).await;
            sent.unwrap().unwrap().outcome
        };
        let busy = Answer::NotSent {
            why: "Work IQ has too many requests".into(),
            fix: "wait".into(),
        };
        assert!(matches!(by_hand(busy).await, Outcome::NotSent { .. }));
        for _ in 0..2 {
            boss.report(101, "a");
            boss.wait(65);
            assert_eq!(boss.send(&teams).await, 0);
        }
        assert!(matches!(boss.outcome(101), Outcome::NotSent { .. }));

        let posted = Answer::Posted {
            message_id: None,
            link: None,
        };
        assert!(matches!(by_hand(posted).await, Outcome::Sent { .. }));
        boss.report(101, "c");
        boss.wait(4 * 60 + 5);
        assert_eq!(boss.send(&teams).await, 1);
        assert_eq!(teams.asked(), [[101]]);
    }

    /// One the owner sent that was refused isn't asked for again by the queue once its cause is
    /// gone, as the queue's own are: a policy's refusal that is off the record, so that its step
    /// is reported again, or another channel. A new head is asked for.
    #[tokio::test]
    async fn the_owners_refused_message_is_only_sent_again_by_the_owner() {
        for policy in [false, true] {
            let boss = Boss::new();
            let teams = Fake::default();
            let (repo, to) = (shop(), channel("Reviews"));
            let rendered = render(&sample()).unwrap();
            let message = ByHand {
                repo: &repo,
                to: &to,
                rendered: &rendered,
                heads: &[(101, "a".to_owned()), (102, "b".to_owned())],
                before: &[],
            };
            let call = async {
                Answer::Refused {
                    why: "no".into(),
                    who: "you".into(),
                    fix: "allow it".into(),
                    policy,
                }
            };
            let turn = boss.outbox.turn().await;
            let sent = boss.outbox.send_by_hand(&turn, message, call).await;
            let outcome = sent.unwrap().unwrap().outcome;
            assert!(matches!(outcome, Outcome::Refused { .. }), "{outcome:?}");
            drop(turn);

            let mut fixed = report(&shop(), 101, "a");
            if !policy {
                fixed.to = channel("Approvals");
            }
            for _ in 0..2 {
                boss.outbox.report(fixed.clone()).unwrap();
                boss.wait(65);
                assert_eq!(boss.send(&teams).await, 0, "{policy}");
            }
            assert!(matches!(boss.outcome(101), Outcome::Refused { .. }));

            fixed.head = "c".into();
            boss.outbox.report(fixed).unwrap();
            boss.wait(5);
            assert_eq!(boss.send(&teams).await, 1, "{policy}");
            assert_eq!(teams.asked(), [[101]]);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_send_that_times_out_may_have_been_sent_and_is_never_sent_again() {
        let boss = Boss::new();
        let unclear = Fake::answering(Answer::NoAnswer {
            why: "Work IQ answered 504".into(),
        });
        for (number, teams) in [(1, Fake::hanging()), (2, unclear)] {
            boss.report(number, "a");
            boss.wait(5);
            assert_eq!(boss.send(&teams).await, 1);
            let outcome = boss.outcome(number);
            assert!(
                matches!(outcome, Outcome::MayHaveBeenSent { why: Some(_) }),
                "{outcome:?}"
            );
            // It counts for the 4 hours too.
            boss.report(number, "b");
            boss.wait(5);
            assert_eq!(boss.send(&teams).await, 0);
            boss.report(number, "a");
            boss.wait(5 * 60);
            assert_eq!(boss.send(&teams).await, 0);
            assert_eq!(teams.asked(), [[number]]);
        }
    }

    fn mail_report(number: u64, head: &str, names: &[&str]) -> Report {
        Report {
            to: To::Mail(Whom::named(names)),
            ..report(&shop(), number, head)
        }
    }

    /// `report`, whose people are reminded after an hour.
    fn reminded(report: Report) -> Report {
        let remind = Reminder::of("1h".parse().unwrap(), &WorkingHours::default());
        Report {
            remind: remind.unwrap(),
            ..report
        }
    }

    /// #4783: a mail has a log of its own. Each case fails one of the two: later reports send
    /// neither that one again nor the other, which went out.
    #[tokio::test]
    async fn one_of_a_message_and_its_mail_failing_never_sends_the_other_again() {
        let refused = || Answer::Refused {
            why: "no".into(),
            who: "you".into(),
            fix: "allow it".into(),
            policy: false,
        };
        for mail_fails in [true, false] {
            let boss = Boss::new();
            let mails = Outbox::mails(boss.dir.path(), boss.clock.clone());
            let (good, bad) = (Fake::default(), Fake::answering(refused()));
            let (teams, mut mailer) = if mail_fails { (good, bad) } else { (bad, good) };
            mailer.mails = true;
            for _ in 0..3 {
                boss.report(1, "a");
                mails.report(mail_report(1, "a", &["ana"])).unwrap();
                boss.wait(5 * 60);
                boss.send(&teams).await;
                mails.send_due(&mailer).await.unwrap();
            }
            assert_eq!(teams.asked(), [[1]], "{mail_fails}");
            assert_eq!(mailer.asked(), [[1]], "{mail_fails}");
            let State::Asked(mailed) = mails.state(&shop(), 1).unwrap() else {
                panic!("nothing was mailed");
            };
            let sent = |outcome: &Outcome| matches!(outcome, Outcome::Sent { .. });
            assert_eq!(sent(&mailed.outcome), !mail_fails);
            assert_eq!(sent(&boss.outcome(1)), mail_fails);
            assert_eq!(mailed.mail.unwrap().people, ["ana"]);
        }
    }

    /// #4783: a mail whose send never gets an answer may have been sent, and isn't sent again,
    /// also by another process.
    #[tokio::test(start_paused = true)]
    async fn a_mail_that_times_out_may_have_been_sent_and_is_never_sent_again() {
        let boss = Boss::new();
        let hanging = Fake {
            mails: true,
            ..Fake::hanging()
        };
        for _ in 0..3 {
            let mails = Outbox::mails(boss.dir.path(), boss.clock.clone());
            mails.report(mail_report(1, "a", &["ana"])).unwrap();
            boss.wait(5);
            mails.send_due(&hanging).await.unwrap();
            let State::Asked(asked) = mails.state(&shop(), 1).unwrap() else {
                panic!("nothing was mailed");
            };
            let Outcome::MayHaveBeenSent { why: Some(why) } = asked.outcome else {
                panic!("{:?}", asked.outcome);
            };
            assert!(why.contains("no answer came"), "{why}");
        }
        assert_eq!(hanging.asked(), [[1]]);
        assert_eq!(boss.log(), "", "the channel's log has nothing of it");
    }

    /// #4783: what Work IQ says of a mail it refused or didn't answer can name whom it was for.
    /// The log and the state keep the reason without the address.
    #[tokio::test]
    async fn a_failed_mails_reason_is_kept_without_the_address_it_names() {
        let named = "the recipient Ana.Silva@contoso.example (ana.silva%40contoso.example) failed";
        let (why, fix) = (named.to_owned(), "fix it".to_owned());
        let refused = Answer::Refused {
            why: why.clone(),
            who: "you".into(),
            fix: fix.clone(),
            policy: false,
        };
        let not_sent = Answer::NotSent {
            why: why.clone(),
            fix,
        };
        for answer in [refused, not_sent, Answer::NoAnswer { why }] {
            let boss = Boss::new();
            let mails = Outbox::mails(boss.dir.path(), boss.clock.clone());
            mails.report(mail_report(1, "a", &["ana"])).unwrap();
            boss.wait(5);
            let mailer = Fake {
                mails: true,
                ..Fake::answering(answer)
            };
            assert_eq!(mails.send_due(&mailer).await.unwrap().len(), 1);
            let log = std::fs::read_to_string(boss.dir.path().join(MAILS_FILE)).unwrap();
            let kept = "the recipient (an address) ((an address)) failed";
            assert!(log.contains(kept), "{log}");
            assert!(!log.contains("contoso"), "{log}");
        }
    }

    /// #4783: a mail goes to those the last check leaves. While that check fails, or leaves no
    /// one, nothing is sent and the state says why.
    #[tokio::test]
    async fn a_mail_goes_only_to_those_the_last_check_just_before_it_leaves() {
        let boss = Boss::new();
        let mails = Outbox::mails(boss.dir.path(), boss.clock.clone());
        let mailer = Fake {
            mails: true,
            ..Fake::default()
        };
        let stopped = |number: u64| match mails.state(&shop(), number).unwrap() {
            State::Stopped { why } => why,
            other => panic!("{other:?}"),
        };
        mails.report(mail_report(1, "a", &["ana", "ben"])).unwrap();
        boss.wait(5);
        *lock(&mailer.unchecked) = Some("the directory didn't answer".into());
        assert!(mails.send_due(&mailer).await.unwrap().is_empty());
        assert!(stopped(1).contains("the directory didn't answer"));

        *lock(&mailer.gone) = vec!["ana".into()];
        boss.wait(60);
        assert_eq!(mails.send_due(&mailer).await.unwrap().len(), 1);
        let To::Mail(whom) = lock(&mailer.went)[0].clone() else {
            panic!("it went to a channel");
        };
        assert_eq!(whom.names(), ["ben"]);

        mails.report(mail_report(2, "a", &["ana"])).unwrap();
        *lock(&mailer.gone) = vec!["ana".into()];
        boss.wait(5);
        assert!(mails.send_due(&mailer).await.unwrap().is_empty());
        assert!(stopped(2).contains("no one who can approve it"));
        assert_eq!(mailer.asked(), [[1]]);
    }

    /// #4783: while a mail's people can't be checked, as with a sign-in that ended overnight, it
    /// is tried once an hour, not at every look, and goes at the next try once that works.
    #[tokio::test]
    async fn a_mail_whose_people_cant_be_checked_for_10_hours_goes_at_the_next_hourly_try() {
        let boss = Boss::new();
        let mails = Outbox::mails(boss.dir.path(), boss.clock.clone());
        let mailer = Fake {
            mails: true,
            ..Fake::default()
        };
        let report = || mails.report(mail_report(1, "a", &["ana"])).unwrap();
        report();
        for _ in 0..10 * 12 {
            boss.wait(5);
            report();
            *lock(&mailer.unchecked) = Some("sign in again".into());
            assert!(mails.send_due(&mailer).await.unwrap().is_empty());
        }
        assert_eq!(*lock(&mailer.checks), 10);

        *lock(&mailer.unchecked) = None;
        boss.wait(5);
        report();
        assert_eq!(mails.send_due(&mailer).await.unwrap().len(), 1);
        assert_eq!(mailer.asked(), [[1]]);
    }

    /// #4783: the release before reminders still reads the log, whatever the owner chose since:
    /// it has only the kinds of lines that release knows. Don't remind holds from beside it.
    #[tokio::test]
    async fn the_log_has_only_lines_that_the_release_before_reminders_knows() {
        /// The log's lines as that release tells them apart.
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(tag = "event", rename_all = "snake_case")]
        enum Known {
            Sending {},
            Ended {},
            Over {},
            LeftOut {},
        }
        let mut boss = Boss::new();
        let teams = Fake::default();
        for number in 1..=3 {
            boss.reminds(number, "a", "1h");
        }
        boss.wait(5);
        assert_eq!(boss.send(&teams).await, 1);
        boss.outbox.dont_remind(&shop(), 1).unwrap();
        boss.outbox.leave_out(&shop(), 2).unwrap();
        boss.outbox.over(&shop(), 3, Over::Merged).unwrap();

        let log = boss.log();
        let known: Vec<Known> = (log.lines())
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let expected = [
            Known::Sending {},
            Known::Ended {},
            Known::LeftOut {},
            Known::Over {},
        ];
        assert_eq!(known, expected, "{log}");
        boss.restart();
        boss.reminds(1, "a", "1h");
        assert_eq!(boss.reminder(1), Some(ReminderState::Off));
    }

    /// #4783: a reminder goes to the channel its message went to or nowhere, whether the step
    /// reports the new channel or it is only found when the reminder is made.
    #[tokio::test]
    async fn a_changed_channel_cancels_the_reminder() {
        for reported in [true, false] {
            let boss = Boss::new();
            let teams = Fake::default();
            boss.reminds(1, "a", "1h");
            boss.wait(5);
            assert_eq!(boss.send(&teams).await, 1);
            boss.reminds(1, "a", "1h");
            assert_eq!(boss.reminder(1), waits_for(10, 10, 0));

            *lock(&teams.channel) = Some(channel("Releases"));
            if reported {
                let moved = Report {
                    to: channel("Releases"),
                    ..reminded(report(&shop(), 1, "a"))
                };
                boss.outbox.report(moved).unwrap();
                assert_eq!(boss.reminder(1), None);
            }
            boss.at(10, 10, 0);
            assert_eq!(boss.send(&teams).await, 0, "{reported}");
            assert_eq!(boss.reminder(1), None, "{reported}");
            assert_eq!(teams.asked(), [[1]]);
        }
    }

    /// #4783: someone confirmed after the mail isn't reminded of it, also when only the last
    /// look finds them, and no one is reminded of a pull request whose mail went to others.
    #[tokio::test]
    async fn a_mails_reminder_goes_only_to_those_its_mail_went_to() {
        let boss = Boss::new();
        let mails = Outbox::mails(boss.dir.path(), boss.clock.clone());
        let mailer = Fake {
            mails: true,
            ..Fake::default()
        };
        for (number, name) in [(1, "ana"), (2, "ben")] {
            let asks = reminded(mail_report(number, "a", &[name]));
            mails.report(asks).unwrap();
            boss.wait(5);
            assert_eq!(mails.send_due(&mailer).await.unwrap().len(), 1);
        }
        for number in [1, 2] {
            let both = reminded(mail_report(number, "a", &["ana", "ben"]));
            mails.report(both.clone()).unwrap();
            lock(&mailer.still).push((number, Still::Needed(Box::new(both))));
        }
        boss.at(10, 10, 0);
        assert_eq!(mails.send_due(&mailer).await.unwrap().len(), 2);
        assert_eq!(mailer.asked(), [[1], [2], [1], [2]]);
        let went = lock(&mailer.went);
        for (to, name, other) in [(&went[2], "ana", "ben"), (&went[3], "ben", "ana")] {
            let whom = to.whom().unwrap();
            assert_eq!(whom.names(), [name]);
            assert_eq!(whom.left_out[0].name, other);
        }
    }

    /// #4783: a reminder that is due doesn't take one with it whose own hour isn't over, as of a
    /// mail that went 4 minutes later, once there was someone to mail.
    #[tokio::test]
    async fn a_reminder_takes_no_other_with_it_before_its_own_delay_is_over() {
        let boss = Boss::new();
        let mails = Outbox::mails(boss.dir.path(), boss.clock.clone());
        let mailer = Fake {
            mails: true,
            ..Fake::default()
        };
        let reports = |number: u64, names: &[&str]| {
            let asks = reminded(mail_report(number, "a", names));
            mails.report(asks).unwrap();
        };
        boss.at(10, 8, 55);
        reports(1, &["ana"]);
        reports(2, &[]);
        for (minute, number) in [(0, 1), (4, 2)] {
            boss.at(10, 9, minute);
            reports(number, &["ana"]);
            assert_eq!(mails.send_due(&mailer).await.unwrap().len(), 1);
            reports(number, &["ana"]);
        }
        for (minute, sent) in [(0, 1), (3, 0), (4, 1)] {
            boss.at(10, 10, minute);
            let now = mails.send_due(&mailer).await.unwrap();
            assert_eq!(now.len(), sent, "10:0{minute}");
        }
        assert_eq!(mailer.asked(), [[1], [2], [1], [2]]);
    }

    /// #4783: a reminder that wasn't posted waits its full hour, also when another one is due
    /// minutes before that.
    #[tokio::test]
    async fn a_reminder_that_failed_goes_with_no_other_before_its_hour_is_over() {
        let boss = Boss::new();
        let teams = Fake::default();
        for (minute, number) in [(0, 1), (58, 2)] {
            boss.at(10, 9, minute);
            boss.reminds(number, "a", "1h");
            boss.wait(5);
            assert_eq!(boss.send(&teams).await, 1);
            boss.reminds(number, "a", "1h");
        }
        // #1 was asked for at 9:05 and #2 at 10:03.
        lock(&teams.answers).push_back(Answer::NotSent {
            why: "busy".into(),
            fix: "wait".into(),
        });
        boss.at(10, 10, 5);
        assert_eq!(boss.send(&teams).await, 1);
        boss.reminds(1, "a", "1h");
        for (minute, sent) in [(2, 0), (3, 1), (4, 0), (5, 1)] {
            boss.at(10, 11, minute);
            assert_eq!(boss.send(&teams).await, sent, "11:0{minute}");
        }
        assert_eq!(teams.asked(), [[1], [2], [1], [2], [1]]);
    }

    #[tokio::test]
    async fn a_new_commit_is_asked_for_once_its_checks_pass_and_4_hours_after_the_last() {
        let boss = Boss::new();
        let teams = Fake::default();
        boss.report(1, "a");
        boss.wait(5);
        boss.send(&teams).await;
        let first = boss.now_ms();

        boss.wait(30);
        for checks in [Checks::Running(2), Checks::Failed(1)] {
            boss.outbox.report(with_checks(1, "b", checks)).unwrap();
            assert!(matches!(boss.state(1), State::Asked(_)));
        }
        boss.report(1, "b");
        let at_ms = first + APART_MS + COLLECT_MS;
        assert_eq!(boss.state(1), State::Waiting { at_ms });
        // Another pull request's message doesn't take it along before that.
        boss.report(2, "a");
        boss.wait(5);
        assert_eq!(boss.send(&teams).await, 1);
        boss.wait(3 * 60 + 25);
        assert_eq!(boss.send(&teams).await, 0);
        boss.wait(5);
        assert_eq!(boss.send(&teams).await, 1);
        assert_eq!(teams.asked(), [[1], [2], [1]]);

        // Once its checks fail, a head that waits isn't asked for, however long ago the last was.
        boss.wait(5 * 60);
        boss.report(1, "c");
        let failed = with_checks(1, "c", Checks::Failed(1));
        boss.outbox.report(failed).unwrap();
        boss.wait(5);
        assert_eq!(boss.send(&teams).await, 0);
    }

    #[tokio::test]
    async fn a_repository_gets_at_most_20_messages_a_day() {
        let boss = Boss::new();
        let teams = Fake::default();
        let limit = MAX_A_DAY as u64;
        for number in 1..=limit + 1 {
            boss.report(number, "a");
            boss.wait(5);
            boss.send(&teams).await;
        }
        assert_eq!(teams.asked().len(), MAX_A_DAY);
        let tomorrow = Local.with_ymd_and_hms(2026, 6, 11, 0, 0, 0).unwrap();
        let at_ms = tomorrow.timestamp_millis();
        assert_eq!(boss.state(limit + 1), State::Waiting { at_ms });
        // Another repository has its own.
        let other = report(&repo("corp.ghe.com"), 1, "a");
        boss.outbox.report(other).unwrap();
        boss.wait(5);
        assert_eq!(boss.send(&teams).await, 1);

        *lock(&boss.clock.0) = tomorrow;
        assert_eq!(boss.send(&teams).await, 1);
        assert_eq!(teams.asked().last(), Some(&vec![limit + 1]));
    }

    #[tokio::test]
    async fn an_approval_a_merge_or_a_close_cancels_what_isnt_sent_yet() {
        let boss = Boss::new();
        let teams = Fake::default();
        for (number, why) in [(1, Over::Approved), (2, Over::Merged), (3, Over::Closed)] {
            boss.report(number, "a");
            boss.outbox.over(&shop(), number, why).unwrap();
            assert_eq!(boss.state(number), State::NotAsked);
        }
        boss.report(4, "a");
        boss.wait(5);
        assert_eq!(boss.send(&teams).await, 1);
        assert_eq!(teams.asked(), [[4]]);
    }

    #[tokio::test]
    async fn one_reminder_follows_after_its_working_hours_and_none_at_the_weekend() {
        let boss = Boss::new();
        let teams = Fake::default();
        boss.at(12, 16, 0);
        boss.reminds(1, "a", "8h");
        boss.at(12, 16, 5);
        assert_eq!(boss.send(&teams).await, 1);

        // 55 minutes pass on Friday, the others on Monday.
        for (day, hour, minute) in [(12, 16, 59), (13, 12, 0), (14, 12, 0), (15, 16, 4)] {
            boss.at(day, hour, minute);
            boss.reminds(1, "a", "8h");
            assert_eq!(boss.reminder(1), waits_for(15, 16, 5));
            assert_eq!(boss.send(&teams).await, 0, "{day} {hour}:{minute}");
        }
        boss.at(15, 16, 5);
        assert_eq!(boss.send(&teams).await, 1);
        {
            let posts = lock(&teams.posts);
            assert_eq!((posts[0].reminder, posts[1].reminder), (false, true));
            let title = "Reminder: approval still needed for 1 pull request in acme/shop";
            assert!(posts[1].text.contains(title), "{}", posts[1].text);
        }
        assert!(matches!(boss.state(1), State::Asked(asked) if !asked.reminder));
        let Some(ReminderState::Ended(sent)) = boss.reminder(1) else {
            panic!("{:?}", boss.reminder(1));
        };
        assert!(matches!(sent.outcome, Outcome::Sent { .. }));
        for _ in 0..3 {
            boss.reminds(1, "a", "8h");
            boss.wait(24 * 60);
            assert_eq!(boss.send(&teams).await, 0);
        }

        // A new head needs an approval again: it is asked for, and reminded of once too.
        boss.reminds(1, "b", "8h");
        boss.wait(5);
        assert_eq!(boss.send(&teams).await, 1);
        boss.reminds(1, "b", "8h");
        assert!(matches!(
            boss.reminder(1),
            Some(ReminderState::Waiting { .. })
        ));
        assert_eq!(teams.asked(), [[1], [1], [1]]);
    }

    #[tokio::test]
    async fn a_reminder_outlives_a_restart_and_one_that_may_have_been_sent_isnt_repeated() {
        let mut boss = Boss::new();
        let teams = Fake::default();
        boss.reminds(1, "a", "1h");
        boss.wait(5);
        assert_eq!(boss.send(&teams).await, 1);
        boss.restart();
        boss.reminds(1, "a", "1h");
        assert_eq!(boss.reminder(1), waits_for(10, 10, 0));
        boss.at(10, 10, 0);
        // Proofkin stops while it is sent.
        let lost = Fake::hanging();
        {
            let sending = boss.outbox.send_due(&lost);
            tokio::pin!(sending);
            assert!(futures_util::poll!(sending.as_mut()).is_pending());
            assert_eq!(boss.reminder(1), Some(ReminderState::Sending));
        }
        assert_eq!(lost.asked(), [[1]]);
        boss.restart();
        for _ in 0..3 {
            boss.reminds(1, "a", "1h");
            boss.wait(24 * 60);
            assert_eq!(boss.send(&teams).await, 0);
        }
        let Some(ReminderState::Ended(asked)) = boss.reminder(1) else {
            panic!("{:?}", boss.reminder(1));
        };
        assert_eq!(asked.outcome, Outcome::MayHaveBeenSent { why: None });
        assert!(matches!(boss.outcome(1), Outcome::Sent { .. }));

        // Nor is a message that may not be there reminded of.
        let unclear = Fake::answering(Answer::NoAnswer {
            why: "Work IQ answered 504".into(),
        });
        boss.reminds(2, "a", "1h");
        boss.wait(5);
        assert_eq!(boss.send(&unclear).await, 1);
        boss.reminds(2, "a", "1h");
        assert_eq!(boss.reminder(2), None);
    }

    /// Each cancels a reminder that is due: what the step reports, what the last look finds,
    /// the owner, and the setting.
    #[tokio::test]
    async fn an_approval_a_merge_a_close_the_owner_or_the_setting_cancels_the_reminder() {
        type Cancel = fn(&Boss, &Fake);
        fn finds(teams: &Fake, still: Still) {
            *lock(&teams.still) = vec![(1, still)];
        }
        let cancels: [(&str, Cancel); 9] = [
            ("approved", |boss, _| {
                boss.outbox.over(&shop(), 1, Over::Approved).unwrap();
            }),
            ("merged", |boss, _| {
                boss.outbox.over(&shop(), 1, Over::Merged).unwrap();
            }),
            ("closed", |boss, _| {
                boss.outbox.over(&shop(), 1, Over::Closed).unwrap();
            }),
            ("found approved", |_, teams| {
                finds(teams, Still::Over(Over::Approved));
            }),
            ("found merged", |_, teams| {
                finds(teams, Still::Over(Over::Merged));
            }),
            ("found closed", |_, teams| {
                finds(teams, Still::Over(Over::Closed));
            }),
            ("left out", |boss, _| {
                boss.outbox.leave_out(&shop(), 1).unwrap();
            }),
            ("don't remind", |boss, _| {
                boss.outbox.dont_remind(&shop(), 1).unwrap();
            }),
            ("turned off", |_, teams| {
                finds(teams, Still::Needed(Box::new(report(&shop(), 1, "a"))));
            }),
        ];
        for (what, cancel) in cancels {
            let boss = Boss::new();
            let teams = Fake::default();
            boss.reminds(1, "a", "1h");
            boss.wait(5);
            assert_eq!(boss.send(&teams).await, 1, "{what}");
            boss.reminds(1, "a", "1h");
            boss.at(10, 10, 0);
            assert_eq!(boss.reminder(1), waits_for(10, 10, 0), "{what}");
            cancel(&boss, &teams);
            assert_eq!(boss.send(&teams).await, 0, "{what}");
            lock(&teams.still).clear();
            boss.wait(60);
            assert_eq!(boss.send(&teams).await, 0, "{what}");
            let off = (what == "don't remind").then_some(ReminderState::Off);
            assert_eq!(boss.reminder(1), off, "{what}");
        }
    }

    #[tokio::test]
    async fn dont_remind_holds_for_one_pull_request_and_its_later_heads_are_still_asked_for() {
        let mut boss = Boss::new();
        let teams = Fake::default();
        for number in [1, 2] {
            boss.reminds(number, "a", "1h");
        }
        boss.wait(5);
        assert_eq!(boss.send(&teams).await, 1);
        boss.outbox.dont_remind(&shop(), 1).unwrap();
        boss.restart();
        for number in [1, 2] {
            boss.reminds(number, "a", "1h");
        }
        boss.at(10, 10, 0);
        assert_eq!(boss.send(&teams).await, 1);

        boss.reminds(1, "b", "1h");
        boss.at(10, 12, 10);
        assert_eq!(boss.send(&teams).await, 1);
        boss.reminds(1, "b", "1h");
        boss.at(11, 12, 0);
        assert_eq!(boss.send(&teams).await, 0);
        assert_eq!(teams.asked(), [vec![1, 2], vec![2], vec![1]]);
    }

    #[tokio::test]
    async fn a_reminder_waits_for_a_working_hour_of_a_day_with_messages_left() {
        let boss = Boss::new();
        let teams = Fake::default();
        boss.reminds(1, "a", "1h");
        for number in 2..=MAX_A_DAY as u64 + 1 {
            boss.wait(5);
            assert_eq!(boss.send(&teams).await, 1);
            boss.reminds(1, "a", "1h");
            if number <= MAX_A_DAY as u64 {
                boss.report(number, "a");
            }
        }
        assert_eq!(teams.asked().len(), MAX_A_DAY);
        assert_eq!(boss.reminder(1), waits_for(11, 9, 0));
        boss.at(10, 10, 0);
        assert_eq!(boss.send(&teams).await, 0);
        boss.at(11, 9, 0);
        assert_eq!(boss.send(&teams).await, 1);
        assert!(lock(&teams.posts).last().unwrap().reminder);
    }

    #[tokio::test]
    async fn a_reminder_that_wasnt_posted_is_tried_again_an_hour_later() {
        let boss = Boss::new();
        let teams = Fake::default();
        boss.reminds(1, "a", "1h");
        boss.wait(5);
        assert_eq!(boss.send(&teams).await, 1);
        boss.reminds(1, "a", "1h");
        boss.at(10, 10, 0);
        lock(&teams.answers).push_back(Answer::NotSent {
            why: "the daily budget is used up".into(),
            fix: "raise it".into(),
        });
        assert_eq!(boss.send(&teams).await, 1);
        boss.reminds(1, "a", "1h");
        assert_eq!(boss.reminder(1), waits_for(10, 11, 0));
        boss.at(10, 10, 59);
        assert_eq!(boss.send(&teams).await, 0);
        boss.at(10, 11, 0);
        assert_eq!(boss.send(&teams).await, 1);
        boss.reminds(1, "a", "1h");
        boss.wait(60);
        assert_eq!(boss.send(&teams).await, 0);
    }

    #[tokio::test]
    async fn an_approval_needed_again_on_the_same_head_is_asked_for_again() {
        let mut boss = Boss::new();
        let teams = Fake::default();
        boss.report(1, "a");
        boss.wait(5);
        boss.send(&teams).await;
        // Each poll says so; the log has it once.
        for _ in 0..2 {
            boss.outbox.over(&shop(), 1, Over::Approved).unwrap();
        }
        assert_eq!(boss.log().matches(r#""event":"over""#).count(), 1);
        assert_eq!(boss.state(1), State::NotAsked);

        // The approval was dismissed.
        boss.restart();
        boss.report(1, "a");
        boss.wait(4 * 60);
        assert_eq!(boss.send(&teams).await, 0);
        boss.wait(5);
        assert_eq!(boss.send(&teams).await, 1);
    }

    #[tokio::test]
    async fn one_left_out_stays_out_and_the_others_still_go() {
        let mut boss = Boss::new();
        let teams = Fake::default();
        boss.report(1, "a");
        boss.report(2, "a");
        boss.outbox.leave_out(&shop(), 1).unwrap();
        boss.report(1, "a");
        boss.wait(5);
        assert_eq!(boss.send(&teams).await, 1);
        assert_eq!(boss.state(1), State::LeftOut);

        boss.restart();
        boss.report(1, "b");
        boss.wait(5);
        assert_eq!(boss.send(&teams).await, 0);
        assert_eq!(teams.asked(), [[2]]);
    }

    /// *Not this one* can come while its message is on its way. That can't be taken back, so the
    /// card says how it ends, and nothing asks for the pull request again.
    #[tokio::test]
    async fn one_left_out_while_its_message_is_sent_shows_how_that_ends() {
        let mut boss = Boss::new();
        let lost = Fake::hanging();
        boss.report(1, "a");
        boss.wait(5);
        {
            let sending = boss.outbox.send_due(&lost);
            tokio::pin!(sending);
            assert!(futures_util::poll!(sending.as_mut()).is_pending());
            boss.outbox.leave_out(&shop(), 1).unwrap();
            assert_eq!(boss.state(1), State::Sending);
        }
        boss.restart();
        assert_eq!(boss.outcome(1), Outcome::MayHaveBeenSent { why: None });
        let teams = Fake::default();
        boss.report(1, "b");
        boss.wait(5 * 60);
        assert_eq!(boss.send(&teams).await, 0);

        // One that turned out not to be posted was left out in time.
        let failing = Leaving {
            boss: &boss,
            answer: Answer::NotSent {
                why: "Work IQ didn't start".into(),
                fix: "start it".into(),
            },
        };
        boss.report(2, "a");
        boss.wait(5);
        assert_eq!(boss.outbox.send_due(&failing).await.unwrap().len(), 1);
        assert_eq!(boss.state(2), State::LeftOut);
        boss.report(2, "a");
        boss.wait(5 * 60);
        assert_eq!(boss.send(&teams).await, 0);
    }

    /// Gives `answer` to a message whose pull requests the owner leaves out meanwhile.
    struct Leaving<'a> {
        boss: &'a Boss,
        answer: Answer,
    }

    #[async_trait]
    impl Sender for Leaving<'_> {
        async fn still(&self, report: &Report) -> Still {
            Still::Needed(Box::new(report.clone()))
        }

        fn draft(&self, repo: &RepoRef, pulls: &[PullRequest]) -> Result<Draft, String> {
            Fake::default().draft(repo, pulls)
        }

        async fn send(&self, repo: &RepoRef, _to: &To, message: &Rendered) -> Answer {
            for pull in &message.pulls {
                self.boss.outbox.leave_out(repo, pull.number).unwrap();
            }
            self.answer.clone()
        }
    }

    /// A push can overtake the last look at a pull request: the approval that look finds at the
    /// old head says nothing of the new one, which its step reported meanwhile.
    #[tokio::test]
    async fn an_approval_found_at_an_old_head_leaves_the_new_one_waiting() {
        let boss = Boss::new();
        let teams = Fake {
            still: Mutex::new(vec![(1, Still::Over(Over::Approved))]),
            ..Fake::default()
        };
        let looking = Looking {
            teams: &teams,
            meanwhile: |_: &Report| boss.report(1, "b"),
        };
        boss.report(1, "a");
        boss.wait(5);
        assert!(boss.outbox.send_due(&looking).await.unwrap().is_empty());
        assert!(matches!(boss.state(1), State::Waiting { .. }));

        lock(&teams.still).clear();
        assert_eq!(boss.send(&teams).await, 1);
        let messages = boss.outbox.messages().unwrap();
        assert_eq!(messages[0].pulls[0].head, "b");
    }

    #[tokio::test]
    async fn one_that_lacks_a_detail_is_named_and_the_others_still_go() {
        let boss = Boss::new();
        let teams = Fake::default();
        let mut lacking = report(&shop(), 1, "a");
        lacking.pull.people.clear();
        boss.outbox.report(lacking.clone()).unwrap();
        boss.report(2, "a");
        boss.wait(5);
        assert_eq!(boss.send(&teams).await, 1);
        boss.outbox.report(lacking).unwrap();
        let State::Stopped { why } = boss.state(1) else {
            panic!("{:?}", boss.state(1));
        };
        assert!(why.contains("for PR 1, who can approve it"), "{why}");

        // With the detail, it waits its 5 minutes, for others to join it.
        boss.report(1, "a");
        assert_eq!(boss.send(&teams).await, 0);
        boss.wait(5);
        assert_eq!(boss.send(&teams).await, 1);
        assert_eq!(teams.asked(), [[2], [1]]);
    }

    /// The owner may fix what it lacked, such as CODEOWNERS, which its step doesn't read again:
    /// it is looked at again an hour later.
    #[tokio::test]
    async fn one_that_lacked_a_detail_is_looked_at_again_an_hour_later() {
        let boss = Boss::new();
        let teams = Fake::default();
        let mut lacking = report(&shop(), 1, "a");
        lacking.pull.people.clear();
        boss.outbox.report(lacking.clone()).unwrap();
        boss.wait(5);
        assert_eq!(boss.send(&teams).await, 0);

        let fixed = Still::Needed(Box::new(report(&shop(), 1, "a")));
        *lock(&teams.still) = vec![(1, fixed)];
        boss.outbox.report(lacking.clone()).unwrap();
        boss.wait(59);
        assert_eq!(boss.send(&teams).await, 0);
        assert_eq!(*lock(&teams.looks), [1]);
        boss.outbox.report(lacking).unwrap();
        boss.wait(1);
        assert_eq!(boss.send(&teams).await, 1);
        assert_eq!(teams.asked(), [[1]]);
    }

    #[tokio::test]
    async fn a_refusal_isnt_tried_again_and_one_never_sent_is_an_hour_later() {
        let boss = Boss::new();
        let refusing = Fake::answering(Answer::Refused {
            why: "the policy allows no changes".into(),
            who: "admin".into(),
            fix: "allow it".into(),
            policy: false,
        });
        boss.report(1, "a");
        boss.wait(5);
        assert_eq!(boss.send(&refusing).await, 1);
        boss.report(1, "a");
        boss.wait(5 * 60);
        assert_eq!(boss.send(&refusing).await, 0);
        assert!(matches!(boss.outcome(1), Outcome::Refused { .. }));

        let over_budget = Fake::answering(Answer::NotSent {
            why: "the daily budget is used up".into(),
            fix: "raise it".into(),
        });
        boss.report(2, "a");
        boss.wait(5);
        assert_eq!(boss.send(&over_budget).await, 1);
        boss.report(2, "a");
        assert!(matches!(boss.outcome(2), Outcome::NotSent { .. }));
        boss.wait(60);
        assert_eq!(boss.send(&over_budget).await, 0);
        boss.wait(5);
        assert_eq!(boss.send(&over_budget).await, 1);
        assert!(matches!(boss.outcome(2), Outcome::Sent { .. }));
    }

    /// A refusal ends with its cause: one of the channel's once another is chosen, and one of
    /// the tenant's policy once its step is reported again, as the desk reports none while such a
    /// refusal is on record. What was posted stays asked for, whatever channel is chosen.
    #[tokio::test]
    async fn a_refused_head_is_asked_for_again_once_the_owner_fixed_the_cause() {
        for policy in [false, true] {
            let boss = Boss::new();
            let teams = Fake::answering(Answer::Refused {
                why: "no".into(),
                who: "you".into(),
                fix: "allow it".into(),
                policy,
            });
            boss.report(1, "a");
            boss.wait(5);
            assert_eq!(boss.send(&teams).await, 1);

            let mut fixed = report(&shop(), 1, "a");
            if !policy {
                boss.report(1, "a");
                assert!(matches!(boss.outcome(1), Outcome::Refused { .. }));
                fixed.to = channel("Approvals");
            }
            boss.outbox.report(fixed.clone()).unwrap();
            assert!(matches!(boss.state(1), State::Waiting { .. }), "{policy}");
            boss.wait(60);
            assert_eq!(boss.send(&teams).await, 0, "an hour, then 5 minutes");
            boss.wait(5);
            assert_eq!(boss.send(&teams).await, 1, "{policy}");
            assert!(matches!(boss.outcome(1), Outcome::Sent { .. }));

            fixed.to = channel("Elsewhere");
            boss.outbox.report(fixed).unwrap();
            boss.wait(24 * 60);
            assert_eq!(boss.send(&teams).await, 0);
        }
    }

    #[tokio::test]
    async fn while_the_settings_send_nothing_it_waits_and_says_why() {
        let boss = Boss::new();
        let teams = Fake::default();
        *lock(&teams.off) = Some("messages are off".into());
        boss.report(1, "a");
        boss.wait(5);
        assert_eq!(boss.send(&teams).await, 0);
        let why = "messages are off".to_owned();
        assert_eq!(boss.state(1), State::Stopped { why });
        assert_eq!(boss.log(), "");
        *lock(&teams.off) = None;
        assert_eq!(boss.send(&teams).await, 1);
    }

    #[tokio::test]
    async fn the_log_keeps_who_was_asked_for_what_and_when_but_not_the_text() {
        let boss = Boss::new();
        let teams = Fake::default();
        let mut asked_for = report(&shop(), 1, "a");
        asked_for.pull.people.push(Person {
            name: "Dee Park".into(),
            user_id: Some("id-of-dee".into()),
            login: None,
        });
        let (title, description) = (
            asked_for.pull.title.clone(),
            asked_for.pull.description.clone(),
        );
        boss.outbox.report(asked_for).unwrap();
        boss.wait(5);
        boss.send(&teams).await;
        assert!(lock(&teams.posts)[0].text.contains(&title));

        let messages = boss.outbox.messages().unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].at_ms, boss.now_ms());
        assert_eq!(messages[0].to, "Shop/Reviews");
        assert_eq!(
            messages[0].pulls,
            [AskedPull {
                number: 1,
                url: "https://github.com/acme/shop/pull/1".into(),
                head: "a".into(),
                people: ["Dee Park", "Ana Silva", "Ben Okafor", "Chris Lee"]
                    .map(str::to_owned)
                    .to_vec(),
                over: None,
            }]
        );
        assert!(matches!(messages[0].outcome, Outcome::Sent { .. }));
        let log = boss.log();
        assert!(
            !log.contains(&title) && !log.contains(&description),
            "{log}"
        );
    }
}
