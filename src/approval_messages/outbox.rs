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
//!   Only one that was certainly not posted ([`Outcome::NotSent`]) is tried again, an hour
//!   later. A refusal is a decision: that head isn't asked for again.
//! - **What is left out stays out**: an approval, a merge or a close drops a pull request that
//!   isn't sent yet, as does the owner ([`Outbox::leave_out`]). One that lacks a detail waits
//!   until its step reports other facts, or an hour. The others in its message still go.
//!
//! What waits is only in memory, as it holds the pull requests' text: after a restart, the next
//! report of each starts its 5 minutes anew. The log ([`FILE`] in the profile's folder,
//! owner-only) keeps each message's pull requests, recipients, time and outcome, never its text.
//! Like the audit logs it is append-only, and nothing removes its lines.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anyhow::{Result, ensure};
use async_trait::async_trait;
use chrono::{DateTime, Local, NaiveDate, NaiveTime, TimeZone};
use serde::{Deserialize, Serialize};

use super::message::{Checks, MAX_PULLS, Message, PullRequest, Refused, Rendered, render};
use crate::chats::receipts::{append_line, read_lines};
use crate::inbox::repos::ChannelRef;
use crate::repo_account::RepoRef;
use crate::repo_settings::same_repo;
use crate::store::FileLock;
use crate::workiq::audit::Clock;
use crate::workiq::notice::clean_to;
use crate::workiq::write_check::Answer;

/// The log's file in the profile's folder.
pub const FILE: &str = "approval-messages-sent.jsonl";
/// The most messages a day for a repository.
pub const MAX_A_DAY: usize = 20;

const MINUTE_MS: i64 = 60_000;
/// How long reports are collected for one message.
const COLLECT_MS: i64 = 5 * MINUTE_MS;
/// How long after a message another may ask for the same pull request.
const APART_MS: i64 = 4 * 60 * MINUTE_MS;
/// How long after a message that certainly wasn't posted it is tried again, and after one that
/// lacked a detail its pull request is looked at again.
const RETRY_MS: i64 = 60 * MINUTE_MS;
/// How long the last look at a pull request may take.
const LOOK_TIMEOUT: Duration = Duration::from_secs(2 * 60);
/// How long a send may take: longer than the Work IQ client waits for an answer.
const SEND_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// The most characters kept of why a message failed.
const WHY_CHARS: usize = 300;

/// A pull request that waits only for someone else's approval, as its step reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub repo: RepoRef,
    /// The commit that needs the approval.
    pub head: String,
    pub pull: PullRequest,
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
    pub to: ChannelRef,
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

    /// Posts `message` in the channel `to`, in one call that is never made again.
    async fn send(&self, to: &ChannelRef, message: &Rendered) -> Answer;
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
    },
    /// It wasn't posted, for a reason that passes or that the owner changes: it is tried again.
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
        match answer {
            Answer::Posted { link, .. } => Self::Sent { link },
            Answer::Refused { why, who, fix } => Self::Refused {
                why: clean(why),
                who,
                fix: clean(fix),
            },
            Answer::NotSent { why, fix } => Self::NotSent {
                why: clean(why),
                fix: clean(fix),
            },
            Answer::NoAnswer { why } => Self::MayHaveBeenSent {
                why: Some(clean(why)),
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
    /// The channel, in words.
    pub to: String,
    pub pulls: Vec<AskedPull>,
    /// The log has it on a line of its own, once it is known.
    #[serde(skip)]
    pub outcome: Outcome,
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

    /// Whether it was posted, may have been, or was refused: it isn't tried again.
    fn left(&self) -> bool {
        !matches!(self.outcome, Outcome::NotSent { .. })
    }
}

/// What the outbox has of a pull request, for its card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// It waits for no message, and none asks for it.
    NotAsked,
    /// The owner left it out.
    LeftOut,
    /// A message will ask for it at this time (Unix milliseconds), unless something changes.
    Waiting { at_ms: i64 },
    /// No message can ask for it now: why.
    Stopped { why: String },
    /// Its message is being sent.
    Sending,
    /// The last message that asked for it, and how that ended.
    Asked(Asked),
}

/// A line of the log.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Line {
    /// A message is about to be sent.
    Sending(Asked),
    Ended {
        id: String,
        outcome: Outcome,
    },
    Over {
        at_ms: i64,
        repo: RepoRef,
        number: u64,
        why: Over,
    },
    LeftOut {
        at_ms: i64,
        repo: RepoRef,
        number: u64,
    },
}

/// The log, read.
#[derive(Default)]
struct Log {
    messages: Vec<Asked>,
    left_out: Vec<(RepoRef, u64)>,
}

impl Log {
    fn read(path: &Path) -> Result<Self> {
        let mut log = Self::default();
        for line in read_lines(path)? {
            match line {
                Line::Sending(asked) => log.messages.push(asked),
                Line::Ended { id, outcome } => {
                    if let Some(asked) = log.messages.iter_mut().rfind(|asked| asked.id == id) {
                        asked.outcome = outcome;
                    }
                }
                Line::Over {
                    repo, number, why, ..
                } => {
                    let asked = log.messages.iter_mut();
                    for asked in asked.filter(|asked| same_repo(&asked.repo, &repo)) {
                        let pulls = asked.pulls.iter_mut();
                        for pull in pulls.filter(|pull| pull.number == number) {
                            pull.over.get_or_insert(why);
                        }
                    }
                }
                Line::LeftOut { repo, number, .. } => log.left_out.push((repo, number)),
            }
        }
        Ok(log)
    }

    fn is_left_out(&self, repo: &RepoRef, number: u64) -> bool {
        self.left_out
            .iter()
            .any(|(other, left)| *left == number && same_repo(other, repo))
    }

    /// The messages that asked for a pull request, with what each says of it, oldest first.
    fn of(&self, repo: &RepoRef, number: u64) -> impl Iterator<Item = (&Asked, &AskedPull)> {
        self.messages
            .iter()
            .filter_map(move |asked| Some((asked, asked.pull(repo, number)?)))
    }

    /// Whether no message may ask for `waiting`: it is left out, or a message asked for its
    /// head and it still needs that approval.
    fn is_done(&self, waiting: &Waiting) -> bool {
        let (repo, number) = (&waiting.repo, waiting.pull.number);
        self.is_left_out(repo, number)
            || self.of(repo, number).any(|(asked, pull)| {
                asked.left() && pull.over.is_none() && pull.head == waiting.head
            })
    }

    /// From when a message may ask for `waiting`.
    fn ready_ms(&self, waiting: &Waiting) -> i64 {
        self.of(&waiting.repo, waiting.pull.number)
            .map(|(asked, _)| asked.at_ms + if asked.left() { APART_MS } else { RETRY_MS })
            .fold(waiting.since_ms.max(waiting.again_ms), i64::max)
    }

    /// When `repo`'s next message is due with what is in `queue`, as of `now`.
    fn due_ms(&self, queue: &[Waiting], repo: &RepoRef, now: DateTime<Local>) -> Option<i64> {
        let due = queue
            .iter()
            .filter(|waiting| same_repo(&waiting.repo, repo))
            .map(|waiting| self.ready_ms(waiting))
            .min()?
            + COLLECT_MS;
        Some(match self.full_until(repo, now) {
            Some(tomorrow) => due.max(tomorrow),
            None => due,
        })
    }

    /// Where in `queue` the pull requests of `repo`'s next message are that `may` be in it, if
    /// one is due `now`: those that wait longest first, and at most [`MAX_PULLS`].
    fn next(
        &self,
        queue: &[Waiting],
        repo: &RepoRef,
        now: DateTime<Local>,
        may: impl Fn(&Waiting) -> bool,
    ) -> Vec<usize> {
        let now_ms = now.timestamp_millis();
        if self.due_ms(queue, repo, now).is_none_or(|due| due > now_ms) {
            return Vec::new();
        }
        let mut chosen: Vec<usize> = (0..queue.len())
            .filter(|&at| {
                let waiting = &queue[at];
                same_repo(&waiting.repo, repo) && self.ready_ms(waiting) <= now_ms && may(waiting)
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

/// The local date of `at_ms`, as Work IQ's budgets count days.
fn day_of(at_ms: i64) -> Option<NaiveDate> {
    let at = Local.timestamp_millis_opt(at_ms).single()?;
    Some(at.date_naive())
}

/// A pull request that waits for its message, as its step said it: the message says what the last
/// look finds instead (see [`Outbox::confirm`]).
struct Waiting {
    repo: RepoRef,
    head: String,
    pull: PullRequest,
    /// When it was first reported (Unix milliseconds).
    since_ms: i64,
    /// From when it may be looked at again, after a look that couldn't tell whether it is still
    /// needed, or found that no message can hold it.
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
        }
    }

    fn is(&self, repo: &RepoRef, number: u64) -> bool {
        self.pull.number == number && same_repo(&self.repo, repo)
    }
}

/// A profile's messages to code owners: what waits, and the log of what was sent.
pub struct Outbox {
    path: PathBuf,
    clock: Arc<dyn Clock>,
    queue: Mutex<Vec<Waiting>>,
    /// Held while messages are sent, one after the other.
    turn: tokio::sync::Mutex<()>,
    /// The ID of the message being sent.
    in_flight: Mutex<Option<String>>,
}

/// A message on its way: on disk, and nowhere sent yet.
struct Reserved<'a> {
    asked: Asked,
    to: ChannelRef,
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
    /// The outbox of the profile in folder `dir`, with nothing waiting.
    pub fn new(dir: &Path, clock: Arc<dyn Clock>) -> Self {
        Self {
            path: dir.join(FILE),
            clock,
            queue: Mutex::default(),
            turn: tokio::sync::Mutex::default(),
            in_flight: Mutex::default(),
        }
    }

    /// Takes what a pull request's step reports on a poll. It waits for its repository's next
    /// message unless its checks run or failed, it is left out, or its head was asked for
    /// already: then what waited of it is dropped.
    pub fn report(&self, report: Report) -> Result<()> {
        let Report { repo, head, pull } = report;
        ensure!(pull.number > 0, "a report names no pull request of {repo}");
        let mut waiting = Waiting {
            repo,
            head,
            pull,
            since_ms: self.now_ms(),
            again_ms: 0,
            lacks: None,
            blocked: None,
        };
        // Held while the log is read, so that a message that is being reserved isn't missed.
        let mut queue = lock(&self.queue);
        let checks = waiting.pull.checks;
        let unready = matches!(checks, Some(Checks::Running(_) | Checks::Failed(_)));
        let drop_it = unready || Log::read(&self.path)?.is_done(&waiting);
        let at = queue
            .iter()
            .position(|known| known.is(&waiting.repo, waiting.pull.number));
        match (at, drop_it) {
            (Some(at), true) => drop(queue.remove(at)),
            (None, true) => {}
            (Some(at), false) => {
                let known = &queue[at];
                let same = known.head == waiting.head && known.pull == waiting.pull;
                if known.lacks.is_none() || same {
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
        let log = Log::read(&self.path)?;
        if log.of(repo, number).all(|(_, pull)| pull.over.is_some()) {
            return Ok(());
        }
        self.append(&Line::Over {
            at_ms: self.now_ms(),
            repo: repo.clone(),
            number,
            why,
        })
    }

    /// Leaves a pull request out of every message from now on, for the owner. The others that
    /// wait with it aren't changed.
    pub fn leave_out(&self, repo: &RepoRef, number: u64) -> Result<()> {
        self.unqueue(repo, number);
        if Log::read(&self.path)?.is_left_out(repo, number) {
            return Ok(());
        }
        self.append(&Line::LeftOut {
            at_ms: self.now_ms(),
            repo: repo.clone(),
            number,
        })
    }

    /// What a pull request's card says of its message.
    pub fn state(&self, repo: &RepoRef, number: u64) -> Result<State> {
        let queue = lock(&self.queue);
        let log = Log::read(&self.path)?;
        if log.is_left_out(repo, number) {
            return Ok(State::LeftOut);
        }
        let last = log.of(repo, number).last();
        let last = last.filter(|(_, pull)| pull.over.is_none());
        let waiting = queue.iter().find(|waiting| waiting.is(repo, number));
        if let Some(waiting) = waiting {
            if let Some(why) = waiting.lacks.as_ref().or(waiting.blocked.as_ref()) {
                return Ok(State::Stopped { why: why.clone() });
            }
            let failed =
                last.is_some_and(|(asked, pull)| !asked.left() && pull.head == waiting.head);
            if !failed {
                let ready = log.ready_ms(waiting);
                let due = log.due_ms(&queue, repo, self.clock.now());
                // One that isn't ready when the next message goes waits for a later one.
                let at_ms = due.filter(|due| ready <= *due);
                return Ok(State::Waiting {
                    at_ms: at_ms.unwrap_or(ready + COLLECT_MS),
                });
            }
        }
        Ok(match last {
            None => State::NotAsked,
            Some((asked, _)) if lock(&self.in_flight).as_ref() == Some(&asked.id) => State::Sending,
            Some((asked, _)) => State::Asked(asked.clone()),
        })
    }

    /// Every message, oldest first.
    pub fn messages(&self) -> Result<Vec<Asked>> {
        Ok(Log::read(&self.path)?.messages)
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
            loop {
                let confirmed = self.confirm(repo, sender).await?;
                let Some(mut reserved) = self.reserve(repo, sender, &confirmed)? else {
                    break;
                };
                let call = sender.send(&reserved.to, &reserved.rendered);
                let answer = tokio::time::timeout(SEND_TIMEOUT, call)
                    .await
                    .unwrap_or_else(|_| Answer::NoAnswer {
                        why: format!("no answer came in {} minutes", SEND_TIMEOUT.as_secs() / 60),
                    });
                let outcome = Outcome::from(answer);
                self.append(&Line::Ended {
                    id: reserved.asked.id.clone(),
                    outcome: outcome.clone(),
                })?;
                reserved.asked.outcome = outcome;
                sent.push(reserved.asked);
            }
        }
        Ok(sent)
    }

    /// The pull requests of `repo`'s next message, if one is due and can be sent now, which
    /// `sender` finds still wait only for the approval, as it found them. A step's report that
    /// comes meanwhile changes what waits, not these: the message is made of them alone. While
    /// nothing can be sent, none is looked at.
    async fn confirm(&self, repo: &RepoRef, sender: &dyn Sender) -> Result<Vec<Report>> {
        let due: Vec<Report> = {
            let queue = lock(&self.queue);
            let log = Log::read(&self.path)?;
            log.next(&queue, repo, self.clock.now(), |waiting| {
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
                self.over(repo, number, why)?;
                continue;
            }
            let mut queue = lock(&self.queue);
            // Left out, approved or pushed to meanwhile: that counts, not this look.
            let Some(at) = queue
                .iter()
                .position(|waiting| waiting.is(repo, number) && waiting.head == report.head)
            else {
                continue;
            };
            match still {
                None => queue[at].blocked = stopped.clone(),
                Some(Still::Needed(found)) if found.head == report.head => {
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
        Ok(confirmed)
    }

    /// Takes `repo`'s next message from what waits and is `confirmed`, with what the look found
    /// of each, if one is due and can be sent, and saves that it is about to be sent. Everything
    /// is checked again under the log's lock, so that another process that sends can't have
    /// asked for the same.
    fn reserve(
        &self,
        repo: &RepoRef,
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
        let log = Log::read(&self.path)?;
        queue.retain(|waiting| !same_repo(&waiting.repo, repo) || !log.is_done(waiting));
        let found = |waiting: &Waiting| {
            (confirmed.iter()).find(|found| {
                found.pull.number == waiting.pull.number && found.head == waiting.head
            })
        };
        let mut chosen = log.next(&queue, repo, now, |waiting| found(waiting).is_some());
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
                    let message = Message {
                        host: repo.host.clone(),
                        repository: repo.slug.clone(),
                        pulls,
                        ..message
                    };
                    match render(&message) {
                        Ok(rendered) => break (to, rendered),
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
            pulls: pulls.collect(),
            outcome: Outcome::default(),
        };
        append_line(&self.path, &Line::Sending(asked.clone()))?;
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

    fn now_ms(&self) -> i64 {
        self.clock.now().timestamp_millis()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::super::message::{Person, sample};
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
                to: ChannelRef {
                    team: "Shop".into(),
                    channel: "Reviews".into(),
                    ..ChannelRef::default()
                },
                message: Message {
                    holding_up: None,
                    ..sample()
                },
            })
        }

        async fn send(&self, _to: &ChannelRef, message: &Rendered) -> Answer {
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

        fn report(&self, number: u64, head: &str) {
            self.outbox.report(report(&shop(), number, head)).unwrap();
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

    fn shop() -> RepoRef {
        repo("github.com")
    }

    fn repo(host: &str) -> RepoRef {
        RepoRef {
            host: host.into(),
            slug: "acme/shop".into(),
        }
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

        async fn send(&self, to: &ChannelRef, message: &Rendered) -> Answer {
            self.teams.send(to, message).await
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
