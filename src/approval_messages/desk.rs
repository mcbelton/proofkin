//! The boss's desk for messages to code owners (#4783): what its pull request steps say of the
//! approval each waits for, and the messages that ask for it.
//!
//! A step tells the desk its news ([`Desk::tell`]), which only notes them: one task per profile
//! then queues what the settings let be asked for in the [`Outbox`] and sends what is due, beside
//! the steps. A slow or failing Work IQ or GitHub never delays a step. The task ends once no step
//! is followed. What a step reports is a worker's word: the boss reads the pull request itself
//! just before a message asks for it ([`approval_read`]), when it has an account for its host, and
//! asks for nothing it finds otherwise, such as one from another branch than the step's.
//!
//! What goes in a channel and what goes by mail (see [`super::mail`]) each have an outbox, and
//! are sent beside each other: neither waits for the other, or is sent again for it.
//!
//! The owner's Ask for approval ([`super::ask`]) looks at pull requests and posts through the same
//! desk, so that both have one log, one turn to send, and one way to read a pull request.

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anyhow::{Result, anyhow, bail, ensure};
use async_trait::async_trait;
use chrono::{Local, TimeZone};
use serde_json::{Value, json};
use tokio::runtime::Handle;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use super::ask::Previews;
use super::mail::{self, Whom, not_mailed};
use super::message::{self, MAX_PEOPLE, Message, PullRequest, Rendered, listing};
use super::outbox::{
    Asked, Draft, Outbox, Outcome, Over, ReminderState, Report, Sender, State, Still, To,
};
use super::people;
use super::reminder::{Remind, Reminder};
use super::settings::{
    ApprovalMessages, Connections, Effective, Limit, Place, RepoMessages, Route, Setting, WorkIq,
};
use crate::agent::PeerInfo;
use crate::inbox::repos::{ChannelRef, Invalid};
use crate::profile::{Profile, WorkIqAccount};
use crate::pulls::approval_need::ApprovalNeeded;
use crate::pulls::approval_read::{self, Seen, Told};
use crate::pulls::approvals::said as said_of;
use crate::pulls::retry::PullRef;
use crate::repo_account::RepoRef;
use crate::repo_settings::same_repo;
use crate::workiq::account::CLI_USER;
use crate::workiq::audit::{Clock, SystemClock};
use crate::workiq::client::Client;
use crate::workiq::context::client_for_profile;
use crate::workiq::notice;
use crate::workiq::write_check::Answer;

/// How often what waits is looked at.
const PACE: Duration = Duration::from_secs(30);
/// How many of a repository's last messages are shown.
const LAST: usize = 5;
/// How long a look at a pull request the owner asks for may take.
const LOOK_TIMEOUT: Duration = Duration::from_secs(60);

/// What a step says of its pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct News {
    pub repo: RepoRef,
    pub number: u64,
    /// The branch its step opens it from, when the run knows it: another's isn't asked for.
    pub branch: Option<String>,
    /// The plan's run and its step.
    pub by: String,
    pub said: Said,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Said {
    /// Only someone else's approval is missing.
    Needed {
        needed: Box<ApprovalNeeded>,
        /// The open pull request of the plan it builds on.
        builds_on: Option<u64>,
        /// The plan's pull request steps that wait for it, as [`News::by`] names them.
        holds: Vec<String>,
    },
    /// None is, or something else is missing too.
    NotNeeded { approved: bool },
    /// No message can ask for an approval it may need, and why.
    Unread(String),
    /// Its worker's release doesn't say.
    Unreported,
    /// Its worker isn't connected now: what it said last stays.
    Away,
    /// The step no longer follows it: it was merged or closed, or the plan goes on without it.
    Ended(Option<Over>),
}

/// A pull request a step follows.
#[derive(Debug, Clone)]
struct Followed {
    repo: RepoRef,
    number: u64,
    branch: Option<String>,
    by: String,
    said: Said,
    away: bool,
}

#[derive(Default)]
struct Inner {
    followed: Vec<Followed>,
    /// What ended since the task last looked.
    ended: Vec<(RepoRef, u64, Option<Over>)>,
    task: Option<JoinHandle<()>>,
}

/// See the module's documentation.
pub struct Desk {
    profile: Profile,
    /// What goes in channels.
    pub(super) outbox: Outbox,
    /// What goes by mail.
    pub(super) mails: Outbox,
    /// Whom the directory lately had as members, of those a mail goes to.
    pub(super) checked: mail::Checked,
    /// What the owner was shown of messages they may send.
    pub(super) previews: Previews,
    pace: Duration,
    inner: Mutex<Inner>,
    /// The peers that were connected when a step last reported.
    peers: Mutex<Vec<PeerInfo>>,
    news: Notify,
}

/// Each boss's desk in this process, by its profile's folder.
static DESKS: LazyLock<Mutex<HashMap<PathBuf, Arc<Desk>>>> = LazyLock::new(Mutex::default);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn log(error: &anyhow::Error) {
    eprintln!("messages to code owners: {}", said_of(error));
}

impl Desk {
    fn new(profile: &Profile, clock: Arc<dyn Clock>, pace: Duration) -> Arc<Self> {
        Arc::new(Self {
            outbox: Outbox::new(&profile.dir, clock.clone()),
            mails: Outbox::mails(&profile.dir, clock),
            checked: mail::Checked::default(),
            previews: Previews::default(),
            profile: profile.clone(),
            pace,
            inner: Mutex::default(),
            peers: Mutex::default(),
            news: Notify::new(),
        })
    }

    /// `profile`'s desk, the same one for all its plans in this process.
    pub fn of(profile: &Profile) -> Arc<Self> {
        lock(&DESKS)
            .entry(profile.dir.clone())
            .or_insert_with(|| Self::new(profile, Arc::new(SystemClock), PACE))
            .clone()
    }

    /// Gives `profile` a desk that goes by `clock` and looks at what waits every `pace`.
    #[doc(hidden)]
    pub fn for_tests(profile: &Profile, clock: Arc<dyn Clock>, pace: Duration) -> Arc<Self> {
        let desk = Self::new(profile, clock, pace);
        lock(&DESKS).insert(profile.dir.clone(), desk.clone());
        desk
    }

    /// Takes the peers that are connected now, which tell where repositories are.
    pub(crate) fn sees(&self, peers: Vec<PeerInfo>) {
        *lock(&self.peers) = peers;
    }

    /// Takes a step's news. It only notes them, so the step goes on at once.
    pub(crate) fn tell(self: &Arc<Self>, news: News) {
        let News {
            repo,
            number,
            branch,
            by,
            said,
        } = news;
        let mut inner = lock(&self.inner);
        let at = (inner.followed.iter())
            .position(|known| known.number == number && same_repo(&known.repo, &repo));
        let mut changed = true;
        match (said, at) {
            (Said::Away, Some(at)) => {
                inner.followed[at].away = true;
                return;
            }
            (Said::Away, None) => return,
            // Another plan's step follows it now.
            (Said::Ended(None), Some(at)) if inner.followed[at].by != by => return,
            (Said::Ended(why), at) => {
                if let Some(at) = at {
                    inner.followed.remove(at);
                }
                inner.ended.push((repo, number, why));
            }
            (said, Some(at)) => {
                let known = &mut inner.followed[at];
                known.branch = branch;
                known.by = by;
                known.away = false;
                changed = known.said != said;
                known.said = said;
            }
            (said, None) => inner.followed.push(Followed {
                repo,
                number,
                branch,
                by,
                said,
                away: false,
            }),
        }
        // One whose runtime ended, as a command's does, is started again on this one.
        if inner.task.as_ref().is_none_or(JoinHandle::is_finished)
            && let Ok(runtime) = Handle::try_current()
        {
            inner.task = Some(runtime.spawn(self.clone().run()));
        }
        drop(inner);
        if changed {
            self.news.notify_one();
        }
    }

    /// Queues and sends until no step is followed. Sending goes on beside the queueing, so that
    /// an approval that comes while another message hangs still cancels its own.
    async fn run(self: Arc<Self>) {
        let mut sending: Option<Pin<Box<dyn Future<Output = ()> + Send>>> = None;
        loop {
            let desk = self.clone();
            if let Err(error) = tokio::task::spawn_blocking(move || desk.queue()).await {
                log(&error.into());
            }
            if sending.is_none() {
                let desk = self.clone();
                sending = Some(Box::pin(async move {
                    let mailer = Mailer(&desk);
                    let posts = desk.outbox.send_due(&*desk);
                    let (posted, mailed) = tokio::join!(posts, desk.mails.send_due(&mailer));
                    for error in [posted.err(), mailed.err()].iter().flatten() {
                        log(error);
                    }
                }));
            }
            let pace = tokio::time::sleep(self.pace);
            tokio::pin!(pace);
            loop {
                tokio::select! {
                    () = &mut pace => break,
                    () = self.news.notified() => break,
                    () = async {
                        if let Some(sending) = sending.as_mut() {
                            sending.await;
                        }
                    }, if sending.is_some() => sending = None,
                }
            }
            if sending.is_none() {
                let mut inner = lock(&self.inner);
                if inner.followed.is_empty() && inner.ended.is_empty() {
                    inner.task = None;
                    return;
                }
            }
        }
    }

    /// Brings the outbox up to what the steps said last and what the settings are now: what is
    /// turned on while a pull request waits is asked for too.
    fn queue(&self) {
        let (ended, followed) = {
            let mut inner = lock(&self.inner);
            (std::mem::take(&mut inner.ended), inner.followed.clone())
        };
        for (repo, number, why) in ended {
            match why {
                Some(why) => self.over(&repo, number, why),
                None => self.unqueue(&repo, number),
            }
        }
        if followed.is_empty() {
            return;
        }
        // While the settings can't be read, what waits stays: none of it is sent meanwhile.
        let setup = match self.setup() {
            Ok(setup) => setup,
            Err(error) => return log(&error),
        };
        for followed in followed {
            let (repo, number) = (&followed.repo, followed.number);
            let (settings, effective) = setup.of(repo);
            let (needed, builds_on) = match &followed.said {
                Said::Needed {
                    needed, builds_on, ..
                } => (needed, *builds_on),
                Said::NotNeeded { approved: true } => {
                    self.over(repo, number, Over::Approved);
                    continue;
                }
                _ => {
                    self.unqueue(repo, number);
                    continue;
                }
            };
            // Working hours that can't be counted stop only the reminder: its card says why.
            let remind = settings.reminder().ok().flatten();
            for route in [Route::Channel, Route::Mail] {
                let outbox = self.outbox_of(route);
                let to = match route {
                    _ if !settings.on() => None,
                    Route::Channel => settings.channel().cloned().map(To::Channel),
                    Route::Mail if !settings.mail() => None,
                    Route::Mail => Some(To::Mail(Whom::of(&self.profile, repo, needed))),
                };
                let mut stops = (effective.limits.iter()).filter(|limit| limit.stops(route));
                match (to, stops.next(), stops.next()) {
                    (Some(to), None, _) => {
                        let remind = remind.clone();
                        let report = report_of(&self.profile, repo, needed, builds_on, to, remind);
                        if let Err(error) = outbox.report(report) {
                            log(&error);
                        }
                    }
                    // Its worker may be back soon: what waits stays, and [`Desk::drafted`] says
                    // why none of it is sent meanwhile.
                    (Some(_), Some(Limit::NotConnected { .. }), None) => {}
                    _ => outbox.unqueue(repo, number),
                }
            }
        }
    }

    fn outbox_of(&self, route: Route) -> &Outbox {
        match route {
            Route::Channel => &self.outbox,
            Route::Mail => &self.mails,
        }
    }

    fn unqueue(&self, repo: &RepoRef, number: u64) {
        self.outbox.unqueue(repo, number);
        self.mails.unqueue(repo, number);
    }

    fn over(&self, repo: &RepoRef, number: u64, why: Over) {
        for outbox in [&self.outbox, &self.mails] {
            if let Err(error) = outbox.over(repo, number, why) {
                log(&error);
            }
        }
    }

    /// The settings and where repositories are, as they are now.
    fn setup(&self) -> Result<Setup> {
        let peers = lock(&self.peers).clone();
        let reporting = (lock(&self.inner).followed.iter())
            .filter(|known| !known.away && !matches!(known.said, Said::Unread(_)))
            .map(|known| known.repo.clone())
            .collect();
        Setup::load(&self.profile, &peers, reporting)
    }

    fn followed(&self, repo: &RepoRef, number: u64) -> Option<Followed> {
        (lock(&self.inner).followed.iter())
            .find(|known| known.number == number && same_repo(&known.repo, repo))
            .cloned()
    }

    /// Leaves pull request `number` of `repo` out of every message from now on, as the owner's
    /// Not this one asks. What is sent stays in Teams and in mailboxes.
    pub fn leave_out(&self, repo: &RepoRef, number: u64) -> Result<()> {
        ensure!(number > 0, "no pull request has the number 0");
        self.outbox.leave_out(repo, number)?;
        self.mails.leave_out(repo, number)
    }

    /// Sends no reminder about pull request `number` of `repo` from now on, as the owner's Don't
    /// remind asks. The message that asks for its approval stays as it is.
    pub fn dont_remind(&self, repo: &RepoRef, number: u64) -> Result<()> {
        ensure!(number > 0, "no pull request has the number 0");
        self.outbox.dont_remind(repo, number)?;
        self.mails.dont_remind(repo, number)
    }

    /// What the card of a pull request that a message asked for says of its reminder, which goes
    /// by `route` as the message did: `state`
    /// (`waiting`, `off`, `sending`, `sent`, `cant-send` or `may-have-been-sent`), the same in
    /// words as `text`, and when as `at_ms`. One that can't be sent now, and goes once it can, is
    /// `pending`. None when there is nothing to say.
    fn reminder_card(&self, route: Route, repo: &RepoRef, number: u64) -> Result<Option<Value>> {
        let by = match route {
            Route::Channel => "",
            Route::Mail => " by mail",
        };
        let cant = |why: &str| {
            let why = why.trim_end_matches('.');
            let text = format!("Can't send the reminder{by}: {why}.");
            json!({ "state": "cant-send", "text": text, "why": why })
        };
        let Some(state) = self.outbox_of(route).reminder(repo, number)? else {
            let (settings, effective) = self.setup()?.of(repo);
            let followed = self.followed(repo, number);
            let needed = followed.is_some_and(|known| matches!(known.said, Said::Needed { .. }));
            let uncounted = settings.reminder().err().filter(|_| needed);
            return Ok(uncounted
                .filter(|_| effective.stop(route).is_none())
                .map(|why| cant(&said_of(&why))));
        };
        Ok(Some(match state {
            ReminderState::Waiting { at_ms } => json!({
                "state": "waiting",
                "text": format!("Reminds them{by} once, unless the approval comes first."),
                "at_ms": at_ms,
            }),
            ReminderState::Stopped { why } => {
                let mut card = cant(&why);
                card["pending"] = json!(true);
                card
            }
            ReminderState::Off => {
                let (settings, _) = self.setup()?.of(repo);
                if !settings.on() || settings.remind() == Remind::Off {
                    return Ok(None);
                }
                json!({ "state": "off", "text": "No reminder follows: you stopped it." })
            }
            ReminderState::Sending => {
                json!({ "state": "sending", "text": "The reminder is being sent." })
            }
            ReminderState::Ended(asked) => {
                let pull = asked.pulls.iter().find(|pull| pull.number == number);
                message_json(&asked, pull.map_or(&[], |pull| &pull.people))
            }
        }))
    }

    /// What the card of pull request `number` of `repo` says of its message: `state` (`none`,
    /// `unreported`, `left-out`, `waiting`, `sending`, `sent`, `cant-send` or
    /// `may-have-been-sent`), the same in words as `text`, and what else is known of it, such as
    /// its `reminder`. That of its mail is `mail` in it, or all of it where nothing is said of
    /// the channel.
    pub fn card(&self, repo: &RepoRef, number: u64) -> Result<Value> {
        let mut card = self.card_of(Route::Channel, repo, number)?;
        let mail = self.card_of(Route::Mail, repo, number)?;
        if mail["state"] == "none" {
            return Ok(card);
        }
        if card["state"] == "none" {
            return Ok(mail);
        }
        // What stops both is said once; how a mail ended is always said.
        let same = |key: &str| card[key] == mail[key];
        let said = same("state") && (same("text") || !mail["why"].is_null() && same("why"));
        if !said || mail["at_ms"].is_i64() {
            card["mail"] = mail;
        }
        Ok(card)
    }

    fn card_of(&self, route: Route, repo: &RepoRef, number: u64) -> Result<Value> {
        let by = match route {
            Route::Channel => "",
            Route::Mail => " by mail",
        };
        let cant = |why: &str| {
            let why = why.trim_end_matches('.');
            json!({
                "state": "cant-send",
                "text": format!("Can't send{by}: {why}."),
                "why": why,
            })
        };
        let outbox = self.outbox_of(route);
        Ok(match outbox.state(repo, number)? {
            State::LeftOut => json!({
                "state": "left-out",
                "text": "Left out: no message asks for this approval.",
            }),
            State::Waiting { at_ms } => {
                let (place, to, left) = match (route, outbox.waits_for(repo, number)) {
                    (Route::Mail, Some(To::Mail(whom))) => {
                        let left = match not_mailed(&whom.left_out) {
                            left if left.is_empty() => left,
                            left => format!(" {left}"),
                        };
                        let to = whom.describe();
                        (format!("by {to}"), Some(to), left)
                    }
                    (Route::Mail, _) => ("by mail".to_owned(), None, String::new()),
                    (Route::Channel, _) => {
                        let (settings, _) = self.setup()?.of(repo);
                        let to = settings.channel().map(ChannelRef::describe);
                        let place = to.as_deref().unwrap_or("Teams");
                        (format!("in {place}"), to, String::new())
                    }
                };
                json!({
                    "state": "waiting",
                    "text": format!("Waiting to send: it asks for approval {place}.{left}"),
                    "at_ms": at_ms,
                    "to": to,
                })
            }
            State::Stopped { why } => cant(&why),
            State::Sending => sending(route == Route::Mail),
            State::Asked(asked) => {
                let people = (asked.pulls.iter())
                    .find(|pull| pull.number == number)
                    .map(|pull| pull.people.clone())
                    .unwrap_or_default();
                let mut card = message_json(&asked, &people);
                card["people"] = match &asked.mail {
                    Some(mailed) => mailed.people.clone(),
                    None => people,
                }
                .into();
                if matches!(asked.outcome, Outcome::Sent { .. })
                    && let Some(reminder) = self.reminder_card(route, repo, number)?
                {
                    card["reminder"] = reminder;
                }
                card
            }
            State::NotAsked => {
                let setup = self.setup()?;
                let (settings, effective) = setup.of(repo);
                // Without either, it is a channel that is missing.
                let chosen = settings.chose(route) || route == Route::Channel && !settings.mail();
                let followed = self.followed(repo, number);
                match followed.filter(|_| settings.on() && chosen) {
                    Some(followed) => match followed.said {
                        Said::Unreported => json!({
                            "state": "unreported",
                            "text": "Its worker runs an older release of Proofkin that doesn't \
                                     report when only an approval is missing, so no message \
                                     asks for one: upgrade it.",
                        }),
                        Said::Unread(why) => cant(&why),
                        Said::Needed { .. } => match effective.stop(route) {
                            Some(limit) => cant(&limit.describe()),
                            None => json!({ "state": "none" }),
                        },
                        _ => json!({ "state": "none" }),
                    },
                    None => json!({ "state": "none" }),
                }
            }
        })
    }

    /// How many more pull requests of their plans wait for those of `repo` in `pulls`, when any
    /// does.
    pub(super) fn holding_up(&self, repo: &RepoRef, pulls: &[PullRequest]) -> Option<usize> {
        let inner = lock(&self.inner);
        let asked: Vec<&Followed> = (inner.followed.iter())
            .filter(|known| {
                same_repo(&known.repo, repo) && pulls.iter().any(|pull| pull.number == known.number)
            })
            .collect();
        let mut held = BTreeSet::new();
        for known in &asked {
            if let Said::Needed { holds, .. } = &known.said {
                held.extend(holds);
            }
        }
        held.retain(|step| !asked.iter().any(|known| known.by == **step));
        Some(held.len()).filter(|&held| held > 0)
    }

    /// What the settings say of a message about `repo` that the owner asks for, whether its
    /// messages are on or not, or why none can be sent now.
    pub(super) fn chosen(&self, repo: &RepoRef) -> Result<Chosen> {
        let setup = self.setup()?;
        let (settings, effective) = setup.of(repo);
        let mail = settings.mail();
        // What stops a mail stops a post too.
        if let Some(limit) = effective.stop(Route::Mail).filter(|_| mail) {
            bail!("nothing can be sent for {repo} now: {}", limit.describe());
        }
        let (channel, no_post) = match setup.channel_by_hand(repo) {
            Ok(channel) => (Some(channel), None),
            Err(error) if !mail => return Err(error),
            Err(_) if settings.channel().is_none() => (None, None),
            Err(error) => (None, Some(format!("{error:#}"))),
        };
        Ok(Chosen {
            repo: settings.repo.clone(),
            asked_by: asked_by(&setup.profile)?,
            channel,
            no_post,
            mail,
            mention_channel: settings.mention_channel(),
            workiq: setup.workiq,
            profile: setup.profile,
        })
    }

    /// What the boss finds of `pull`, of `repo`, for a message the owner asks for, when it waits
    /// only for an approval, else what isn't ready, in words. Where the boss has no account that
    /// reads it, the word of a step that follows it now counts, as for the queue's messages.
    pub(super) async fn look(&self, repo: &RepoRef, pull: &PullRef) -> Result<Looked, String> {
        let followed = self.followed(repo, pull.number);
        let (needed, builds_on) = match followed.as_ref().map(|known| &known.said) {
            Some(Said::Needed {
                needed, builds_on, ..
            }) => (Some(needed), *builds_on),
            _ => (None, None),
        };
        let told = Told {
            number: pull.number,
            url: &pull.url,
            head: None,
            branch: followed.as_ref().and_then(|known| known.branch.as_deref()),
            pusher: needed.and_then(|needed| needed.pusher.as_deref()),
            other_pushers: needed.map_or(&[], |needed| &needed.other_pushers),
            boss_merges: needed.is_some_and(|needed| needed.boss_merges),
        };
        let found = |seen: &ApprovalNeeded| {
            let mut facts = PullRequest {
                builds_on,
                ..people::message(&self.profile, repo, seen)
            };
            // Only a step that follows it says who merges it.
            facts.after_approval = facts.after_approval.filter(|_| needed.is_some());
            Looked {
                head: seen.head.clone(),
                whom: Whom::of(&self.profile, repo, seen),
                pull: facts,
            }
        };
        let here = followed.as_ref().is_some_and(|known| !known.away);
        let looking = approval_read::look(&self.profile, repo, told);
        let seen = tokio::time::timeout(LOOK_TIMEOUT, looking)
            .await
            .unwrap_or_else(|_| Err(anyhow!("looking at it took too long")));
        match seen {
            Ok(Seen::Needed(seen)) => Ok(found(&seen)),
            Ok(Seen::NoAccount(why)) => match needed.filter(|_| here) {
                Some(needed) => Ok(found(needed)),
                None => Err(format!("the boss can't read it: {why}")),
            },
            Ok(Seen::NotNow) => Err("it changed while the boss looked at it".to_owned()),
            Ok(Seen::More(why)) => Err(why),
            Ok(Seen::Approved) => Err("it has the approval it needs".to_owned()),
            Ok(Seen::Merged) => Err("it is merged, not open".to_owned()),
            Ok(Seen::Closed) => Err("it is closed, not open".to_owned()),
            Err(error) => Err(format!("the boss couldn't read it: {}", said_of(&error))),
        }
    }

    /// A message, as [`message_json`] says it, with its `pulls`' numbers.
    pub(super) fn shown(&self, asked: &Asked) -> Value {
        let last = Last {
            messages: Vec::new(),
            sending: self.sending(),
        };
        let mut shown = last.shown(asked);
        shown["pulls"] = asked.pulls.iter().map(|pull| pull.number).collect();
        shown
    }

    /// The IDs of the messages this process is sending now.
    fn sending(&self) -> Vec<String> {
        let outboxes = [&self.outbox, &self.mails];
        outboxes.into_iter().filter_map(Outbox::sending).collect()
    }
}

/// A pull request that waits only for an approval, as [`Desk::look`] finds it.
pub(super) struct Looked {
    pub head: String,
    pub pull: PullRequest,
    /// Who of those who can approve it gets a mail.
    pub whom: Whom,
}

/// See [`Desk::chosen`].
pub(super) struct Chosen {
    pub profile: Profile,
    /// The repository, as its settings write it.
    pub repo: RepoRef,
    /// The channel as it is saved: it may have no IDs yet while messages are off. None without
    /// one, and while none can be posted there: then it goes by mail alone.
    pub channel: Option<ChannelRef>,
    /// Why nothing can be posted in the channel that is saved.
    pub no_post: Option<String>,
    /// Whether it goes by mail too.
    pub mail: bool,
    pub mention_channel: bool,
    pub asked_by: String,
    pub workiq: WorkIq,
}

/// The Work IQ account a message goes out as, with its holder's folder, as the owner was shown
/// it.
pub(super) type Account = (PathBuf, WorkIqAccount);

/// Who asks for a message, for the last check of the settings before its post.
#[derive(Clone, Copy)]
pub(super) enum By<'a> {
    Queue,
    /// The owner, with the channel as it was saved when they looked at the message, and the
    /// account it was to be posted as.
    Owner {
        channel: &'a ChannelRef,
        account: &'a Account,
    },
}

/// The profile's settings, where its repositories are and what Work IQ lets it send, as they are
/// now.
struct Setup {
    profile: Profile,
    settings: ApprovalMessages,
    workiq: WorkIq,
    connections: Connections,
    /// The repositories of the steps whose worker reports now: it has a folder of them.
    reporting: Vec<RepoRef>,
}

impl Setup {
    fn load(profile: &Profile, peers: &[PeerInfo], reporting: Vec<RepoRef>) -> Result<Self> {
        let profile = profile.reload()?;
        Ok(Self {
            settings: ApprovalMessages::load(&profile)?,
            workiq: WorkIq::of(&profile, None),
            connections: Connections::of(&profile, peers)?,
            reporting,
            profile,
        })
    }

    fn of(&self, repo: &RepoRef) -> (RepoMessages, Effective) {
        let settings = self.settings.of(repo);
        let place = if self.reporting.iter().any(|known| same_repo(known, repo)) {
            Place::Connected { agents: Vec::new() }
        } else {
            self.connections.place(repo)
        };
        let effective = Effective::of(&settings, &place, &self.workiq);
        (settings, effective)
    }

    /// The channel messages about `repo` go to, or why none can be sent now.
    fn channel(&self, repo: &RepoRef) -> Result<ChannelRef, String> {
        let (settings, effective) = self.of(repo);
        if !settings.on() {
            return Err(format!("messages are off for {repo}"));
        }
        if let Some(limit) = effective.stop(Route::Channel) {
            return Err(limit.describe());
        }
        (settings.channel().cloned()).ok_or_else(|| Limit::NoChannel.describe())
    }

    /// Whether messages about `repo` go by mail now, or why not. One the owner asks for
    /// themselves (`by_hand`) also goes while its messages are off.
    fn mail(&self, repo: &RepoRef, by_hand: bool) -> Result<(), String> {
        let (settings, effective) = self.of(repo);
        if !settings.on() && !by_hand {
            return Err(format!("messages are off for {repo}"));
        }
        if !settings.mail() {
            return Err(format!("mail is off for {repo}"));
        }
        effective
            .stop(Route::Mail)
            .map_or(Ok(()), |limit| Err(limit.describe()))
    }

    /// The channel the owner's own message about `repo` goes to, whether its messages are on or
    /// not, or why none can be sent now.
    fn channel_by_hand(&self, repo: &RepoRef) -> Result<ChannelRef> {
        let (settings, effective) = self.of(repo);
        let Some(channel) = settings.channel() else {
            return Err(anyhow!(Invalid {
                field: Setting::Channel.name(),
                why: format!(
                    "{} for {repo}, so nothing can be sent: choose one in its settings of messages \
                     to code owners (or `proofkin repo notify set --repo {repo} --channel \
                     TEAM/CHANNEL`), or turn mail on there (`--mail on`). Its automatic messages \
                     can stay off",
                    Limit::NoChannel.describe()
                ),
            }));
        };
        if let Some(limit) = effective.stop(Route::Channel) {
            bail!("nothing can be sent for {repo} now: {}", limit.describe());
        }
        Ok(channel.clone())
    }
}

fn report_of(
    profile: &Profile,
    repo: &RepoRef,
    needed: &ApprovalNeeded,
    builds_on: Option<u64>,
    to: To,
    remind: Option<Reminder>,
) -> Report {
    Report {
        remind,
        repo: repo.clone(),
        head: needed.head.clone(),
        pull: PullRequest {
            builds_on,
            ..people::message(profile, repo, needed)
        },
        to,
    }
}

/// Who asks: the owner by the name their Work IQ account has, else as they sign in.
fn asked_by(profile: &Profile) -> Result<String> {
    let (_, account) = profile.workiq_account()?;
    let name = notice::clean(&account.display_name);
    Ok(if account.upn == CLI_USER {
        match profile.github_account() {
            Some((_, login)) => login,
            None => profile.name.clone(),
        }
    } else if name.is_empty() {
        account.upn
    } else {
        name
    })
}

#[async_trait]
impl Sender for Desk {
    async fn still(&self, report: &Report) -> Still {
        self.still_for(report, |_| report.to.clone()).await
    }

    fn draft(&self, repo: &RepoRef, pulls: &[PullRequest]) -> Result<Draft, String> {
        self.drafted(repo, pulls, |setup| {
            let to = setup.channel(repo)?;
            Ok((To::Channel(to), super::mentioned(&setup.of(repo).0)))
        })
    }

    async fn send(&self, repo: &RepoRef, to: &To, message: &Rendered) -> Answer {
        match to {
            To::Channel(to) => self.post(repo, to, message, By::Queue).await,
            To::Mail(whom) => self.mail(repo, whom, message, None).await,
        }
    }
}

/// The desk as what sends its mails.
struct Mailer<'a>(&'a Desk);

#[async_trait]
impl Sender for Mailer<'_> {
    async fn still(&self, report: &Report) -> Still {
        let whom = |needed: &ApprovalNeeded| Whom::of(&self.0.profile, &report.repo, needed);
        (self.0)
            .still_for(report, |needed| To::Mail(whom(needed)))
            .await
    }

    fn draft(&self, repo: &RepoRef, pulls: &[PullRequest]) -> Result<Draft, String> {
        self.0.drafted(repo, pulls, |setup| {
            setup.mail(repo, false)?;
            Ok((To::Mail(Whom::default()), None))
        })
    }

    async fn checked(&self, reports: &mut [Report]) -> Result<(), String> {
        let whoms = reports
            .iter_mut()
            .filter_map(|report| match &mut report.to {
                To::Mail(whom) => Some(whom),
                To::Channel(_) => None,
            });
        let (desk, whoms) = (self.0, whoms.collect());
        mail::still_members(&desk.profile, &desk.checked, desk.mails.now_ms(), whoms).await
    }

    async fn send(&self, repo: &RepoRef, to: &To, message: &Rendered) -> Answer {
        self.0.send(repo, to, message).await
    }
}

impl Desk {
    /// See [`Sender::still`]: where the message goes is `to` of what the look finds.
    async fn still_for(
        &self,
        report: &Report,
        to: impl Fn(&ApprovalNeeded) -> To + Send + Sync,
    ) -> Still {
        let (repo, number) = (&report.repo, report.pull.number);
        let Some(Followed {
            said: Said::Needed {
                needed, builds_on, ..
            },
            branch,
            away,
            ..
        }) = self.followed(repo, number)
        else {
            return Still::NotNow;
        };
        if needed.head != report.head {
            return Still::NotNow;
        }
        let told = Told {
            number,
            url: &needed.url,
            head: Some(&needed.head),
            branch: branch.as_deref(),
            pusher: needed.pusher.as_deref(),
            other_pushers: &needed.other_pushers,
            boss_merges: needed.boss_merges,
        };
        let found = |needed: &ApprovalNeeded| {
            let remind = report.remind.clone();
            let found = report_of(&self.profile, repo, needed, builds_on, to(needed), remind);
            Still::Needed(Box::new(found))
        };
        match approval_read::look(&self.profile, repo, told).await {
            Ok(Seen::Needed(seen)) => found(&seen),
            Ok(Seen::NoAccount(why)) if away => Still::Unknown(format!(
                "whether the approval is still needed isn't known: {why}, and the step's worker \
                 isn't connected"
            )),
            Ok(Seen::NoAccount(_)) => found(&needed),
            Ok(Seen::NotNow) => Still::NotNow,
            Ok(Seen::More(why)) => Still::Unknown(format!("the boss found that {why}")),
            Ok(Seen::Approved) => Still::Over(Over::Approved),
            Ok(Seen::Merged) => Still::Over(Over::Merged),
            Ok(Seen::Closed) => Still::Over(Over::Closed),
            Err(error) => Still::Unknown(format!(
                "the boss couldn't read the pull request: {}",
                said_of(&error)
            )),
        }
    }

    /// See [`Sender::draft`]: where the message goes, and the channel it mentions, is what `to`
    /// says by the settings now.
    fn drafted(
        &self,
        repo: &RepoRef,
        pulls: &[PullRequest],
        to: impl Fn(&Setup) -> Result<(To, Option<message::Channel>), String>,
    ) -> Result<Draft, String> {
        let shown = |error: anyhow::Error| said_of(&error);
        let setup = self.setup().map_err(shown)?;
        let (to, mention_channel) = to(&setup)?;
        Ok(Draft {
            to,
            message: Message {
                host: repo.host.clone(),
                repository: repo.slug.clone(),
                asked_by: asked_by(&setup.profile).map_err(shown)?,
                pulls: Vec::new(),
                holding_up: self.holding_up(repo, pulls),
                mention_channel,
                reminder: false,
            },
        })
    }
}

/// The Work IQ account a message goes out as, and the client that sends as it.
struct Connected {
    client: Client,
    holder: Profile,
    account: WorkIqAccount,
}

impl Connected {
    fn of(profile: &Profile) -> Result<Self, Answer> {
        let connect = || {
            let profile = profile.reload()?;
            let (holder, account) = profile.workiq_account()?;
            anyhow::Ok(Self {
                client: client_for_profile(&profile)?,
                holder,
                account,
            })
        };
        connect().map_err(|error| Answer::NotSent {
            why: said_of(&error),
            fix: "check the Work IQ account with `proofkin workiq doctor`".to_owned(),
        })
    }

    /// Whether it is still the account used. The client sends as the account it was made for,
    /// whatever the owner chose since: that must be the account of `setup`, and the one the
    /// owner was `shown`.
    fn is_used(&self, setup: &Setup, shown: Option<&Account>) -> Result<bool> {
        let sends_as = |dir: &Path, other: &WorkIqAccount| {
            dir == self.holder.dir
                && (&other.connection, &other.upn, &other.tenant_id)
                    == (
                        &self.account.connection,
                        &self.account.upn,
                        &self.account.tenant_id,
                    )
        };
        let (holder, now) = setup.profile.workiq_account()?;
        let as_shown = shown.is_none_or(|(dir, account)| sends_as(dir, account));
        Ok(as_shown && sends_as(&holder.dir, &now))
    }
}

/// What the owner does about a message they asked for that what changed since stops.
const ASK_AGAIN: &str = "ask again, which shows the message as it would be sent then";

impl Desk {
    /// Whether the reminder `message` of `repo` may still go by `route` and `setup`, just before
    /// it does: while Work IQ starts, the owner can choose a longer delay, and the working hours
    /// can end.
    fn may_remind(
        &self,
        setup: &Setup,
        repo: &RepoRef,
        message: &Rendered,
        route: Route,
    ) -> Result<(), String> {
        let send = match route {
            Route::Channel => "post",
            Route::Mail => "mail",
        };
        let reminder = setup.of(repo).0.reminder();
        let Some(reminder) = reminder.map_err(|error| said_of(&error))? else {
            return Err(format!("reminders were turned off before the {send}"));
        };
        let outbox = self.outbox_of(route);
        let numbers = message.pulls.iter().map(|pull| pull.number);
        let over = outbox.delay_is_over(repo, numbers, &reminder);
        if !over.map_err(|error| said_of(&error))? {
            return Err(format!(
                "when to remind was changed to later before the {send}"
            ));
        }
        let now_ms = outbox.now_ms();
        if reminder.within_ms(now_ms) != Some(now_ms) {
            return Err(format!("the working hours ended before the {send}"));
        }
        Ok(())
    }

    /// Mails `message`, of `repo`, to `whom`, in one call that is never made again, unless the
    /// account, the settings or who they are changed since it was made. With `shown`, the
    /// account the owner was shown, they asked for it themselves.
    pub(super) async fn mail(
        &self,
        repo: &RepoRef,
        whom: &Whom,
        message: &Rendered,
        shown: Option<&Account>,
    ) -> Answer {
        let connected = match Connected::of(&self.profile) {
            Ok(connected) => connected,
            Err(answer) => return answer,
        };
        let changed = || {
            let setup = self.setup().map_err(|error| said_of(&error))?;
            setup.mail(repo, shown.is_some())?;
            if message.reminder {
                self.may_remind(&setup, repo, message, Route::Mail)?;
            }
            let used = connected.is_used(&setup, shown);
            if !used.map_err(|error| said_of(&error))? {
                return Err("the Work IQ account was changed before the mail".to_owned());
            }
            match whom.still_confirmed(&setup.profile) {
                Ok(None) => Ok(()),
                Ok(Some(name)) => Err(format!("who {name} is was changed before the mail")),
                Err(error) => Err(said_of(&error)),
            }
        };
        let still = || {
            changed().map_err(|why| Answer::NotSent {
                why,
                fix: match shown {
                    Some(_) => ASK_AGAIN,
                    None => "check this repository's settings of messages to code owners",
                }
                .to_owned(),
            })
        };
        let addresses: Vec<&str> = (whom.people.iter())
            .map(|person| person.address.as_str())
            .collect();
        notice::send_approval_mail(
            &connected.client,
            &addresses,
            &mail::subject(repo, message),
            &message.mail_html(),
            still,
        )
        .await
    }

    /// Posts `message`, of `repo`, in the channel `to`, in one call that is never made again,
    /// unless the account, the settings or who someone it names is changed since it was made.
    pub(super) async fn post(
        &self,
        repo: &RepoRef,
        to: &ChannelRef,
        message: &Rendered,
        by: By<'_>,
    ) -> Answer {
        let connected = match Connected::of(&self.profile) {
            Ok(connected) => connected,
            Err(answer) => return answer,
        };
        let shown = match by {
            By::Queue => None,
            By::Owner { account, .. } => Some(account),
        };
        let still = || {
            let now = (self.setup())
                .map_err(|error| said_of(&error))
                .and_then(|setup| {
                    let (channel, kept) = match by {
                        By::Queue => {
                            let now = setup.channel(repo)?;
                            if message.reminder {
                                self.may_remind(&setup, repo, message, Route::Channel)?;
                            }
                            let ids = (&now.team_id, &now.channel_id);
                            let kept = ids == (&to.team_id, &to.channel_id);
                            (now, kept)
                        }
                        By::Owner { channel: saved, .. } => {
                            let now = setup.channel_by_hand(repo);
                            let now = now.map_err(|error| said_of(&error))?;
                            let kept = now == *saved;
                            (now, kept)
                        }
                    };
                    let same = connected.is_used(&setup, shown);
                    let same = same.map_err(|error| said_of(&error))?;
                    let other = people::changed_since(&setup.profile, repo, message);
                    let other = other.map_err(|error| said_of(&error))?;
                    let mentions = setup.of(repo).0.mention_channel();
                    Ok((channel, kept, mentions, other, same))
                });
            let (why, fix) = match now {
                Ok((.., false)) => (
                    "the Work IQ account was changed before the post".to_owned(),
                    "wait for the next try, which posts with the account used then",
                ),
                Ok((_, true, _, Some(name), true)) => (
                    format!("who {name} is was changed before the post"),
                    "wait for the next try, which names people as they are confirmed then",
                ),
                Ok((_, true, mentions, None, true)) => {
                    if mentions == message.mentions_channel() {
                        return Ok(());
                    }
                    let turned = if mentions { "on" } else { "off" };
                    (
                        format!("mentioning the whole channel was turned {turned} before the post"),
                        "wait for the next try, which goes by the setting then",
                    )
                }
                Ok((now, false, .., true)) => (
                    format!(
                        "the channel was changed to {} before the post",
                        now.describe()
                    ),
                    "wait for the next try, which goes to the channel chosen then",
                ),
                Err(why) => (
                    why,
                    "check this repository's settings of messages to code owners",
                ),
            };
            let fix = match by {
                By::Owner { .. } if fix.starts_with("wait for the next try") => ASK_AGAIN,
                _ => fix,
            };
            Err(Answer::NotSent {
                why,
                fix: fix.to_owned(),
            })
        };
        let body = message.teams_body();
        let Connected {
            client,
            holder,
            account,
        } = &connected;
        notice::send_approval(client, holder, account, to, body, still).await
    }
}

fn sending(by_mail: bool) -> Value {
    let what = if by_mail { "mail" } else { "message" };
    json!({ "state": "sending", "text": format!("The {what} is being sent.") })
}

/// A message as JSON, without its pull requests: how it ended as `state` and in words, with the
/// `people` it asked or, as its words say then, reminded, where it went, and when.
fn message_json(asked: &Asked, people: &[String]) -> Value {
    let stop = |why: &str| why.trim_end_matches('.').to_owned();
    let to = &asked.to;
    let whom = match (&asked.mail, people) {
        (Some(mailed), _) => format!(" {}", listing(&mailed.people, usize::MAX)),
        (None, []) => String::new(),
        (None, people) => format!(" {}", listing(people, MAX_PEOPLE)),
    };
    // A mail's own words: how it was sent, where to look for it, and who got none.
    let (by, place, look, unknown, left) = match &asked.mail {
        Some(mailed) => (
            " by mail",
            "by mail".to_owned(),
            format!("your Sent Items for the {to}"),
            NO_MAIL_ANSWER,
            match not_mailed(&mailed.left_out) {
                left if left.is_empty() => left,
                left => format!(" {left}"),
            },
        ),
        None => ("", format!("in {to}"), to.clone(), NO_ANSWER, String::new()),
    };
    let (sent, cant, may) = match asked.reminder {
        true => (
            format!("reminded{whom} of the approval"),
            format!("Can't send the reminder{by}"),
            format!("The reminder may have been sent{by}"),
        ),
        false => (
            format!("asked{whom} for approval"),
            format!("Can't send{by}"),
            format!("May have been sent{by}"),
        ),
    };
    let mut shown = match &asked.outcome {
        Outcome::Sent { link } => json!({
            "state": "sent",
            "text": format!("Sent: {sent} {place}.{left}"),
            "link": link,
        }),
        Outcome::Refused { why, who, fix, .. } => json!({
            "state": "cant-send",
            "text": format!("{cant}: {}. Who can change it ({who}): {}.", stop(why), stop(fix)),
            "why": why,
            "fix": fix,
        }),
        Outcome::NotSent { why, fix } => json!({
            "state": "cant-send",
            "text": format!(
                "{cant}: {}. To change that: {}. {}",
                stop(why),
                stop(fix),
                if asked.by_hand {
                    "It isn't tried again: ask again then."
                } else {
                    "It is tried again in an hour."
                }
            ),
            "why": why,
            "fix": fix,
        }),
        Outcome::MayHaveBeenSent { why } => json!({
            "state": "may-have-been-sent",
            "text": format!(
                "{may}: {}. Look in {look} before asking again: Proofkin doesn't send it \
                 again.{left}",
                stop(why.as_deref().unwrap_or(unknown))
            ),
            "why": why,
        }),
    };
    shown["at_ms"] = asked.at_ms.into();
    shown["to"] = to.as_str().into();
    if let Some(mailed) = &asked.mail {
        shown["left_out"] = json!(mailed.left_out);
    }
    shown
}

/// What is known of a message without an outcome.
const NO_ANSWER: &str = "Teams didn't answer, or Proofkin stopped before it did";
/// The same of a mail.
const NO_MAIL_ANSWER: &str = "Work IQ didn't answer, or Proofkin stopped before it did";

/// When a message was sent (Unix milliseconds), as the command line shows it.
pub(super) fn day_and_time(at_ms: i64) -> String {
    match Local.timestamp_millis_opt(at_ms).single() {
        Some(at) => at.format("%Y-%m-%d %H:%M").to_string(),
        None => at_ms.to_string(),
    }
}

/// The last messages of a profile's repositories, for its settings.
#[derive(Default)]
pub struct Last {
    messages: Vec<Asked>,
    /// The IDs of those this process is sending now.
    sending: Vec<String>,
}

impl Last {
    /// Those of `profile`, or none and why while they can't be read: its settings show all the
    /// same, though nothing is sent meanwhile.
    pub fn read(profile: &Profile) -> (Self, Option<String>) {
        match Self::load(profile) {
            Ok(last) => (last, None),
            Err(error) => {
                let why = format!("Nothing is sent now, and no last messages show: {error:#}");
                (Self::default(), Some(why))
            }
        }
    }

    pub fn load(profile: &Profile) -> Result<Self> {
        let desk = Desk::of(profile);
        let posts = desk.outbox.messages();
        let messages = posts.and_then(|mut messages| {
            messages.extend(desk.mails.messages()?);
            messages.sort_by_key(|asked| asked.at_ms);
            Ok(messages)
        });
        let messages = messages.map_err(|error| {
            anyhow!("the messages sent to code owners can't be read: {error:#}")
        })?;
        Ok(Self {
            messages,
            sending: desk.sending(),
        })
    }

    /// Those of `repo`, newest first.
    fn of<'a>(&'a self, repo: &'a RepoRef) -> impl Iterator<Item = &'a Asked> {
        let of_repo = (self.messages.iter().rev()).filter(|m| same_repo(&m.repo, repo));
        of_repo.take(LAST)
    }

    /// `asked` as [`message_json`] says it, with all it asked.
    fn shown(&self, asked: &Asked) -> Value {
        if self.sending.contains(&asked.id) && asked.outcome == Outcome::default() {
            let mut shown = sending(asked.mail.is_some());
            shown["at_ms"] = asked.at_ms.into();
            shown["to"] = asked.to.as_str().into();
            return shown;
        }
        let mut people: Vec<String> = Vec::new();
        for name in asked.pulls.iter().flat_map(|pull| &pull.people) {
            if !people.contains(name) {
                people.push(name.clone());
            }
        }
        message_json(asked, &people)
    }

    /// Those of `repo` as JSON, newest first, each with its `pulls` (`number` and `url`).
    pub fn to_json(&self, repo: &RepoRef) -> Vec<Value> {
        self.of(repo)
            .map(|asked| {
                let mut shown = self.shown(asked);
                let pulls = asked.pulls.iter();
                shown["pulls"] = pulls
                    .map(|pull| json!({ "number": pull.number, "url": pull.url }))
                    .collect();
                shown
            })
            .collect()
    }

    /// Those of `repo` in lines, newest first; none when there are none.
    pub fn describe(&self, repo: &RepoRef) -> String {
        let mut text = String::new();
        for asked in self.of(repo) {
            let at = day_and_time(asked.at_ms);
            let pulls: Vec<String> = (asked.pulls.iter())
                .map(|pull| format!("#{}", pull.number))
                .collect();
            let shown = self.shown(asked);
            let ended = shown["text"].as_str().unwrap_or_default();
            text += &format!("  {at}, {}: {ended}\n", pulls.join(", "));
        }
        if !text.is_empty() {
            text.insert_str(0, "  last messages:\n");
        }
        text
    }
}
