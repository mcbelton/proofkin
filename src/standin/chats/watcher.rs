//! The watcher, which polls the owner's Teams chats and watched channels for questions (see
//! [`super`]), and what it logs about each poll.

use super::addressed::mention_names;
use super::*;
use crate::draft_context::{self, Stopped};

/// Something a poll fetches.
enum Page {
    /// The owner, for their ID.
    Me,
    /// The owner's mailbox settings, for working hours and the automatic replies' audience.
    Mailbox,
    /// A page of the chat list.
    Chats(String),
    /// A page of a chat's messages: its newest, or the next by its `@odata.nextLink`, for its new
    /// messages; or, with `before`, those sent before that time, read directly (see
    /// [`crate::draft_context::before_url`]), only for the messages before a question it found
    /// (see [`short_of_context`]).
    Messages {
        chat: String,
        url: String,
        before: Option<i64>,
    },
}

impl Page {
    fn url(&self) -> &str {
        match self {
            Self::Me => ME,
            Self::Mailbox => away::MAILBOX_SETTINGS,
            Self::Chats(url) | Self::Messages { url, .. } => url.as_str(),
        }
    }

    /// Whether it is read only for the messages before a question.
    fn for_context(&self) -> bool {
        matches!(
            self,
            Self::Messages {
                before: Some(_),
                ..
            }
        )
    }
}

/// Whether a question the owner hasn't read, found in `chat` this poll, has fewer than
/// [`crate::standin::MAX_THREAD_MESSAGES`] messages before it among those `read` there, so the
/// messages sent before them are worth reading for topic routing and the answer (#3043).
fn short_of_context(questions: &[Asked], chat: &str, read: Option<&Vec<(i64, Said)>>) -> bool {
    let read = read.map_or(&[][..], Vec::as_slice);
    questions
        .iter()
        .filter(|asked| asked.chat == chat && !asked.read)
        .any(|asked| {
            read.iter().filter(|(at, _)| *at < asked.at).count()
                < crate::standin::MAX_THREAD_MESSAGES
        })
}

/// A chat whose preview is newer than its checkpoint, where the stand-in listens now.
struct Candidate {
    kind: ChatKind,
    /// How the stand-in listens there.
    mode: Mode,
    preview: i64,
    /// Until when the owner has read the chat.
    read: Option<i64>,
    checkpoint: i64,
    /// The newest message read in it.
    newest: i64,
    /// The oldest message read in it, which the next direct read for context reads before.
    oldest: Option<i64>,
    /// The pages of its messages read.
    pages: usize,
    /// Whether Work IQ gave a page of its messages.
    given: bool,
    /// What the chat list says that names it (see [`names::chat`]).
    naming: names::Naming,
}

/// What a poll found.
#[derive(Default)]
struct Polled {
    /// The questions found, those the owner has read included.
    questions: Vec<Asked>,
    /// The questions the owner has read, which the stand-in skips.
    read: usize,
    /// Chats whose messages Work IQ wouldn't give.
    unreadable: usize,
    /// Chats with older new messages left unread after the last page a poll reads.
    cut: usize,
    /// Chats whose messages wait for the next poll.
    waiting: usize,
    /// Chats where a direct read of the messages before a question gave only messages that
    /// aren't older than those read: Work IQ couldn't page further back, so the questions there
    /// go on without the earlier messages, not as if the chat had none (#3178).
    no_paging: usize,
    /// Whether the rest of the chat list waits for the next poll.
    more_chats: bool,
    /// Whether the stand-in reads channels.
    channels: bool,
    /// Listed teams whose channels Work IQ wouldn't give.
    unreadable_teams: usize,
    /// What reading the channels found besides their questions.
    in_channels: channels::Found,
    /// The chats and channels whose messages it read.
    places: Vec<polls::Read>,
    /// Why Work IQ didn't give a page read only for context, throttling or failing: the poll
    /// stopped reading such pages, kept the questions it found, and backs off.
    context: Option<Skip>,
}

/// Polls the owner's Teams chats while the stand-in is on and the owner away, or where they
/// set it to answer always (see the module documentation), keeping its checkpoints in
/// [`FILE`] and handing the questions it finds to a [`Decide`]. It logs counts, times and why
/// a poll was skipped, never a message.
pub struct Watcher<Tz: TimeZone> {
    standin_path: PathBuf,
    away_path: PathBuf,
    path: PathBuf,
    connect: Connect,
    clock: Arc<dyn Clock>,
    tz: Tz,
    log: Log,
    decide: Arc<dyn Decide>,
    checkpoints: Checkpoints,
    client: Option<Client>,
    /// The owner's user ID, once read.
    owner: Option<String>,
    /// The owner's display name in Teams, read with their ID, when they have one.
    owner_name: Option<String>,
    hours: Option<Hours>,
    /// When the working hours were last read, whether that succeeded or not.
    hours_read: Option<i64>,
    /// When the Outlook audience was last read and whether it explicitly allowed everyone.
    audience_read: Option<(i64, bool)>,
    /// The owner's profile, for their Work IQ account's tenant at each poll: their
    /// organization, which everyone who can read a reply must be in (see [`audience`]).
    profile: Profile,
    /// Who can read the group and meeting chats and channels with questions, as read in the
    /// last 15 minutes: each one's result and its time, never their members.
    readers: audience::Kept,
    /// Whether Work IQ gives the chat list with its members ([`CHATS`]); once it doesn't, the
    /// watcher reads it without them ([`CHATS_WITHOUT_MEMBERS`]) until the agent restarts.
    chat_members: bool,
    /// When the next poll is due, in seconds since the Unix epoch.
    next_poll: Option<i64>,
    /// Until when polling pauses because the budget is spent.
    paused_until: Option<i64>,
    /// The polls that failed in a row.
    failures: u32,
    /// Whether it polls, and if so, whether the owner is away: else it reads only where they
    /// set the stand-in to answer always.
    polling: Option<bool>,
    /// The channels of each listed team, by the team's ID, and when they were read: none
    /// when Work IQ didn't give them.
    team_channels: BTreeMap<String, (i64, Option<Vec<String>>)>,
    /// The chats and channels the last poll read, once its questions were decided.
    places: Vec<polls::Read>,
    /// The last error it logged about its files.
    last_error: Option<String>,
    /// Where it records each poll (see [`polls`]).
    polls_path: PathBuf,
    /// Whether the agent runs as the sign-in service.
    service: bool,
    /// Whether the poll times may say a poll is due, which stopping clears: so at first.
    polls_due: bool,
}

impl<Tz: TimeZone> Watcher<Tz> {
    /// A watcher for `profile`'s owner that connects with `connect`, goes by `clock`, takes
    /// `tz` as the owner's time zone, logs to `log` and hands questions to `decide`.
    pub fn new(
        profile: &Profile,
        connect: Connect,
        clock: Arc<dyn Clock>,
        tz: Tz,
        log: Log,
        decide: Arc<dyn Decide>,
    ) -> Self {
        Self {
            standin_path: profile.standin_path(),
            away_path: away::path(profile),
            path: path(profile),
            connect,
            clock,
            tz,
            log,
            decide,
            checkpoints: Checkpoints::default(),
            client: None,
            owner: None,
            owner_name: None,
            hours: None,
            hours_read: None,
            audience_read: None,
            profile: profile.clone(),
            readers: audience::Kept::default(),
            chat_members: true,
            next_poll: None,
            paused_until: None,
            failures: 0,
            polling: None,
            team_channels: BTreeMap::new(),
            places: Vec::new(),
            last_error: None,
            polls_path: polls::path(profile),
            service: crate::service::running_under_service(),
            polls_due: true,
        }
    }

    /// Polls the chats if a poll is due. Nothing is polled while the stand-in is off, or while
    /// the owner isn't away and it answers nowhere always, and the checkpoints are deleted
    /// then.
    pub async fn tick(&mut self) {
        let now = self.clock.now().timestamp();
        let standin = match StandIn::load(&self.standin_path) {
            Ok(standin) => standin,
            Err(e) => {
                self.error(format!(
                    "stand-in: {e:#}, so your Teams chats aren't polled"
                ));
                return;
            }
        };
        self.checkpoints = match Checkpoints::load(&self.path) {
            Ok(checkpoints) => checkpoints,
            Err(e) => {
                self.error(format!(
                    "stand-in: {e:#}; your Teams chat checkpoints start over"
                ));
                Checkpoints::default()
            }
        };
        self.last_error = None;
        let keep_from = now - i64::from(standin.retention()) * 86_400;
        if !standin.enabled {
            self.stop("the stand-in is off", now, keep_from);
            return;
        }
        let state = match standin.away {
            Away::Auto => away::State::load(&self.away_path).unwrap_or_default(),
            _ => away::State::default(),
        };
        let absence = Absence::at(standin.away, &state, now, &self.tz);
        if !absence.away && !standin.listens_always() {
            self.stop("you are back", now, keep_from);
            return;
        }
        if !self.follow(&standin, &state, absence.away, now) {
            return;
        }
        if self.polling != Some(absence.away) {
            self.polling = Some(absence.away);
            self.log_polling(&standin, absence.away);
        }
        if self.paused_until.is_some_and(|until| now < until) {
            return;
        }
        self.paused_until = None;
        if self.next_poll.is_some_and(|at| now < at) {
            return;
        }
        self.poll_and_decide(now, &absence, &standin).await;
        self.record(now, keep_from);
    }

    /// Starts the checkpoints at `now`, from the start of the away period when the owner is
    /// `away`, or moves them on when they went away or came back since: chats and channels
    /// that answer only while they are away then read nothing sent before they went away
    /// again. Whether the watcher goes on: the checkpoints are as they were, or saved.
    fn follow(&mut self, standin: &StandIn, state: &away::State, away: bool, now: i64) -> bool {
        let changed = if self.checkpoints.since.is_none() {
            let since = if away {
                away_since(standin.away, state, now)
            } else {
                now
            };
            self.checkpoints = Checkpoints {
                since: Some(since * 1000),
                back: (!away).then_some(now * 1000),
                ..Checkpoints::default()
            };
            self.reset();
            true
        } else if away {
            match self.checkpoints.back.take() {
                Some(back) => {
                    let went = away_since(standin.away, state, now) * 1000;
                    self.checkpoints.away = Some(went.max(back));
                    true
                }
                None => false,
            }
        } else if self.checkpoints.back.is_none() {
            self.checkpoints.back = Some(now * 1000);
            self.checkpoints.away = None;
            true
        } else {
            false
        };
        !changed || self.store()
    }

    /// Logs where the watcher polls now, with the owner `away` or not.
    fn log_polling(&self, standin: &StandIn, away: bool) {
        let rate = "every 2 minutes in your working hours and every 15 minutes outside them";
        if !away {
            (self.log)(&format!(
                "stand-in: you aren't away, so the agent polls only the Teams chats and channels \
                 you set to answer always: {rate} {}",
                mode(standin)
            ));
            return;
        }
        let since = self.checkpoints.floor(When::Away) / 1000;
        let watched = standin
            .channels
            .iter()
            .filter(|c| c.resolved() && c.mode != Mode::Off)
            .count();
        let channels = match watched {
            0 => String::new(),
            1 => " and the watched channel".to_owned(),
            n => format!(" and the {n} watched channels"),
        };
        let teams = standin.teams.iter().filter(|t| t.mode != Mode::Off).count();
        let teams = match teams {
            0 => String::new(),
            1 => " and the channels of the listed team".to_owned(),
            n => format!(" and the channels of the {n} listed teams"),
        };
        (self.log)(&format!(
            "stand-in: you are away, so the agent polls your Teams chats{channels}{teams} for \
             questions to you sent since {}: {rate} {}",
            time_in(since, &self.tz),
            mode(standin)
        ));
    }

    /// Polls once at `now` and hands what it finds to the [`Decide`], keeping the checkpoints
    /// once that is done, and the chats and channels it read; or pauses or backs off when the
    /// poll is skipped.
    async fn poll_and_decide(&mut self, now: i64, absence: &Absence, standin: &StandIn) {
        match self.poll(now, standin, absence.away).await {
            Ok(mut polled) => {
                match polled.context.take() {
                    Some(skip) => {
                        let at = self.back_off(now, &skip);
                        let next = if skip.why == Failure::Budget {
                            "polling your Teams chats pauses until"
                        } else {
                            "the next poll is at"
                        };
                        (self.log)(&format!(
                            "stand-in: stopped reading earlier messages for the context of the \
                             questions: {}; the questions go on with the messages read, and \
                             {next} {}",
                            skip.why.describe(),
                            time_in(at, &self.tz)
                        ));
                    }
                    None => {
                        self.failures = 0;
                        self.next_poll = Some(now + self.rate(now));
                    }
                }
                if let Some(line) = report(&polled, mode(standin)) {
                    (self.log)(&line);
                }
                if !polled.questions.is_empty() {
                    let owner = self.owner.clone().unwrap_or_default();
                    let poster = Poster {
                        client: self.client.as_ref(),
                        clock: self.clock.as_ref(),
                        external_allowed_at: self
                            .audience_read
                            .and_then(|(at, all)| all.then_some(at)),
                    };
                    let decided = self
                        .decide
                        .decide(&owner, &polled.questions, absence, &poster);
                    if let Err(e) = decided.await {
                        (self.log)(&format!(
                            "stand-in: {e:#}; the new messages in your Teams chats are read \
                             again at the next poll"
                        ));
                        return;
                    }
                }
                if self.store() {
                    self.places = std::mem::take(&mut polled.places);
                }
            }
            Err(skip) => {
                let at = self.back_off(now, &skip);
                let line = if skip.why == Failure::Budget {
                    format!(
                        "stand-in: polling your Teams chats pauses until {}: {}",
                        time_in(at, &self.tz),
                        Failure::Budget.describe()
                    )
                } else {
                    format!(
                        "stand-in: skipped polling your Teams chats: {}; the next poll is at {}",
                        skip.why.describe(),
                        time_in(at, &self.tz)
                    )
                };
                (self.log)(&line);
            }
        }
    }

    /// Backs off at `now` after `skip`: pauses until midnight when the budget is used up,
    /// else waits longer after each failure in a row, as long as Work IQ asked at least. When
    /// the next poll is.
    fn back_off(&mut self, now: i64, skip: &Skip) -> i64 {
        if skip.why == Failure::Budget {
            let until = next_midnight(now, &self.tz);
            self.paused_until = Some(until);
            return until;
        }
        self.failures += 1;
        let backoff = (self.rate(now) << self.failures.min(10))
            .min(MAX_BACKOFF_SECS)
            .max(skip.wait);
        let at = now + backoff;
        self.next_poll = Some(at);
        at
    }

    /// Stops polling at `now`, `why`, deleting the checkpoints, and records it in the poll
    /// times, dropping their gaps that ended before `keep_from`.
    fn stop(&mut self, why: &str, now: i64, keep_from: i64) {
        self.checkpoints = Checkpoints::default();
        self.readers.clear();
        self.reset();
        if self.polls_due {
            let mut polls = self.polls();
            if !polls.stopped(now, keep_from) || self.save_polls(&polls) {
                self.polls_due = false;
            }
        }
        if let Err(e) = forget(&self.path) {
            self.error(format!("stand-in: {e:#}"));
            return;
        }
        if self.polling.take().is_some() {
            (self.log)(&format!(
                "stand-in: {why}, so your Teams chats aren't polled; their checkpoints are deleted"
            ));
        }
    }

    fn reset(&mut self) {
        self.next_poll = None;
        self.paused_until = None;
        self.failures = 0;
    }

    /// Records a poll made at `now` in the poll times, with the next one due when it is to
    /// come, and not before the poll and its decisions ended, and the chats and channels it
    /// read; drops their gaps that ended before `keep_from`.
    fn record(&mut self, now: i64, keep_from: i64) {
        let ended = self.clock.now().timestamp();
        let due = self.paused_until.or(self.next_poll).unwrap_or(ended);
        let mut polls = self.polls();
        polls.read_in(std::mem::take(&mut self.places));
        polls.polled(now, due.max(ended), self.service, keep_from);
        self.save_polls(&polls);
        self.polls_due = true;
    }

    /// The poll times, or none when they can't be read, which is logged.
    fn polls(&mut self) -> Polls {
        Polls::load(&self.polls_path).unwrap_or_else(|e| {
            self.error(format!(
                "stand-in: {e:#}; the times of the polls start over"
            ));
            Polls::default()
        })
    }

    /// Saves the poll times, logging why not. Whether they were saved.
    fn save_polls(&mut self, polls: &Polls) -> bool {
        match polls.save(&self.polls_path) {
            Ok(()) => true,
            Err(e) => {
                self.error(format!("stand-in: {e:#}"));
                false
            }
        }
    }

    /// Logs `line`, unless it is the last error logged.
    fn error(&mut self, line: String) {
        if self.last_error.as_deref() != Some(line.as_str()) {
            (self.log)(&line);
            self.last_error = Some(line);
        }
    }

    /// Saves the checkpoints, holding the stand-in's lock, if the stand-in is still on;
    /// otherwise forgets them. Whether they were saved.
    fn store(&mut self) -> bool {
        match self.save() {
            Ok(true) => true,
            Ok(false) => {
                self.checkpoints = Checkpoints::default();
                self.reset();
                false
            }
            Err(e) => {
                (self.log)(&format!("stand-in: {e:#}"));
                false
            }
        }
    }

    fn save(&self) -> Result<bool> {
        let _lock = crate::store::FileLock::acquire(&self.standin_path)?;
        if !StandIn::load(&self.standin_path)?.enabled {
            forget(&self.path)?;
            return Ok(false);
        }
        self.checkpoints.save(&self.path)?;
        Ok(true)
    }

    /// How often the chats are polled at `now`: every 15 minutes outside the owner's working
    /// hours, when they are known, else every 2 minutes.
    fn rate(&self, now: i64) -> i64 {
        let outside = match (&self.hours, local(now, &self.tz)) {
            (Some(hours), Some(at)) => !hours.contain(at),
            _ => false,
        };
        if outside {
            POLL_OFF_HOURS_SECS
        } else {
            POLL_EVERY_SECS
        }
    }

    /// Polls once, with the owner `away` or not. It keeps its Work IQ client while polls
    /// succeed; after a failure, the next poll connects again.
    async fn poll(&mut self, now: i64, standin: &StandIn, away: bool) -> Result<Polled, Skip> {
        let client = match self.client.take() {
            Some(client) => client,
            None => (self.connect)().map_err(|_| Failure::Connect)?,
        };
        let polled = self.read(&client, now, standin, away).await;
        if polled.is_ok() {
            self.client = Some(client);
        } else {
            self.audience_read = None;
        }
        polled
    }

    /// Reads the chats with new messages where the stand-in listens now, with the owner `away`
    /// or not (see [`super::super::listening`]), and their new messages, at most
    /// [`MAX_PAGES`] fetches, advancing the checkpoints of the chats it read; then the
    /// channels where it listens now (see [`Watcher::channels`] and [`channels::read`]); then
    /// who can read a reply where each question was asked (see [`Watcher::check_readers`]).
    /// Besides the questions it hears, it hears the answer each clarifying question of the
    /// stand-in awaits (see [`log::awaiting`]): its asker's first message there. Each question
    /// comes with the messages before and after it in its chat or thread that it read, for the
    /// model (see [`thread_around`]), which nothing keeps: past a chat's checkpoint too, while
    /// an unread question has fewer than [`crate::standin::MAX_THREAD_MESSAGES`] before it
    /// (see [`short_of_context`]), read directly before the oldest message read there (see
    /// [`draft_context::before_url`]), not by a next link.
    async fn read(
        &mut self,
        client: &Client,
        now: i64,
        standin: &StandIn,
        away: bool,
    ) -> Result<Polled, Skip> {
        let teams_replies = standin.teams_replies;
        let tenant = self
            .profile
            .reload()
            .ok()
            .as_ref()
            .and_then(audience::tenant);
        self.readers.keep(tenant.as_deref(), now);
        // The clarifying questions whose askers' answers the stand-in hears, mention or not.
        let awaited = match log::awaiting(&self.profile, u64::try_from(now).unwrap_or_default()) {
            Ok(awaited) => awaited,
            Err(e) => {
                self.error(format!(
                    "stand-in: {e:#}; this poll hears no answer to a clarifying question"
                ));
                Vec::new()
            }
        };
        // What each chat read says, for the thread before each question in it: in memory
        // only, for this poll.
        let mut threads: BTreeMap<String, Vec<(i64, Said)>> = BTreeMap::new();
        let mut queue = Vec::new();
        if self.owner.is_none() {
            queue.push(Page::Me);
        }
        let hours_due = self
            .hours_read
            .is_none_or(|at| now < at || now - at >= HOURS_EVERY_SECS);
        let audience_due = teams_replies
            && self
                .audience_read
                .is_none_or(|(at, _)| now < at || now - at >= away::READ_EVERY_SECS);
        if hours_due || audience_due {
            queue.push(Page::Mailbox);
        }
        // The chat list only while a chat listens now: one set to off, or paused, is never read.
        let chats_listen = (away && standin.unlisted_chats != UnlistedChats::Off)
            || standin.chats.iter().any(|chat| chat.listening().now(away));
        if chats_listen {
            let chats = if self.chat_members {
                CHATS
            } else {
                CHATS_WITHOUT_MEMBERS
            };
            queue.push(Page::Chats(chats.to_owned()));
        }
        let mut candidates: BTreeMap<String, Candidate> = BTreeMap::new();
        let mut polled = Polled::default();
        let mut seen = HashSet::new();
        let mut fetches = 0;
        while !queue.is_empty() && fetches < MAX_PAGES {
            fetches += 1;
            let pages = std::mem::take(&mut queue);
            let urls: Vec<&str> = pages.iter().map(Page::url).collect();
            let context = CallContext::local(Purpose::StandIn);
            let result = match client.fetch_in(&context, &urls).await {
                Ok(result) => result,
                // Pages read only for context: the questions go on with what they have.
                Err(e) if pages.iter().all(Page::for_context) => {
                    polled.context = Some(Skip::of(&e));
                    break;
                }
                Err(e) => return Err(Skip::of(&e)),
            };
            let (answer, _) = result.answer_with_status();
            let entities = entities(&answer, &urls).ok_or(Failure::Unreadable)?;
            for (page, entity) in pages.iter().zip(entities) {
                let status = number(entity.get("statusCode")).ok_or(Failure::Unreadable)?;
                let failed = Failure::Status(u16::try_from(status).unwrap_or(u16::MAX));
                let stop = match status {
                    429 => Some(Failure::Throttled),
                    500.. => Some(failed),
                    _ => None,
                };
                match stop {
                    Some(why) if page.for_context() => {
                        polled.context.get_or_insert(why.into());
                        continue;
                    }
                    Some(why) => return Err(why.into()),
                    None => {}
                }
                let ok = status == 200;
                let data = entity.get("data").unwrap_or(&Value::Null);
                match page {
                    Page::Me => {
                        if !ok {
                            return Err(failed.into());
                        }
                        let id = str_of(data, "id").filter(|id| !id.is_empty());
                        self.owner = Some(id.ok_or(Failure::Unreadable)?.to_owned());
                        self.owner_name = str_of(data, "displayName")
                            .filter(|name| !name.is_empty() && !name.contains('@'))
                            .map(str::to_owned);
                    }
                    Page::Mailbox => {
                        if hours_due {
                            self.hours_read = Some(now);
                            self.hours = if ok { Hours::of(data) } else { None };
                        }
                        let all = ok
                            && data
                                .pointer("/automaticRepliesSetting/externalAudience")
                                .and_then(Value::as_str)
                                == Some("all");
                        self.audience_read = Some((now, all));
                    }
                    Page::Chats(url) => {
                        if !ok && url == CHATS && (400..500).contains(&status) {
                            self.chat_members = false;
                            (self.log)(&format!(
                                "stand-in: Work IQ didn't give your chats with their members (it \
                                 answered {status}), so the agent reads the members of a group \
                                 or meeting chat with a question on their own"
                            ));
                            queue.push(Page::Chats(CHATS_WITHOUT_MEMBERS.to_owned()));
                            continue;
                        }
                        if !ok {
                            return Err(failed.into());
                        }
                        for chat in values(data)? {
                            let Some((id, candidate)) = self.candidate(chat, standin, away) else {
                                continue;
                            };
                            if candidates.contains_key(&id) {
                                continue;
                            }
                            // Who can read a group or meeting chat, from its members in the list.
                            let members = audience::listed(chat)
                                .filter(|_| candidate.kind != ChatKind::OneOnOne);
                            if let (Some(tenant), Some(members)) = (tenant.as_deref(), members) {
                                let outside = audience::outside_of(members, tenant);
                                self.readers.put(&id, now, outside);
                            }
                            // The owner has read up to its last message: nothing to fetch.
                            if candidate.read.is_none_or(|read| read < candidate.preview) {
                                let url = newest_sent(&id);
                                queue.push(Page::Messages {
                                    chat: id.clone(),
                                    url,
                                    before: None,
                                });
                            }
                            candidates.insert(id, candidate);
                        }
                        if let Some(next) = next_link(data, url) {
                            queue.push(Page::Chats(next));
                        }
                    }
                    Page::Messages { chat, url, before } => {
                        let before = *before;
                        let Some(candidate) = candidates.get_mut(chat) else {
                            continue;
                        };
                        candidate.pages += 1;
                        if !ok {
                            // A page read only for context leaves the question with what it has.
                            if before.is_none() {
                                polled.unreadable += 1;
                            }
                            continue;
                        }
                        candidate.given = true;
                        let owner = self.owner.as_deref().ok_or(Failure::Unreadable)?;
                        let names =
                            mention_names(self.owner_name.as_deref(), &standin.mention_names);
                        let listener = Listener {
                            owner,
                            names: &names,
                            mode: candidate.mode,
                            awaited: &awaited,
                        };
                        let items = values(data)?;
                        // A direct read for context keeps only the messages sent before its
                        // bound, whatever Work IQ gave, and ends when it gives none (#3178):
                        // only an empty one is the start of the chat.
                        let given: Vec<&Value> = match before {
                            None => items.iter().collect(),
                            Some(bound) => match draft_context::sent_before(items, bound) {
                                Ok(older) => older,
                                Err(stopped) => {
                                    if stopped == Stopped::NoPaging {
                                        polled.no_paging += 1;
                                    }
                                    continue;
                                }
                            },
                        };
                        let mut reached = before.is_some();
                        for message in given {
                            let Some(at) = time_of(message.get("createdDateTime")) else {
                                continue;
                            };
                            candidate.oldest = Some(candidate.oldest.map_or(at, |old| old.min(at)));
                            if let Some(said) = said(message) {
                                threads.entry(chat.clone()).or_default().push(said);
                            }
                            if at <= candidate.checkpoint {
                                reached = true;
                                continue;
                            }
                            candidate.newest = candidate.newest.max(at);
                            let Some(asked) =
                                question(message, chat, None, candidate.kind, &listener, at)
                            else {
                                continue;
                            };
                            if seen.insert(asked.id.clone()) {
                                let read = candidate.read.is_some_and(|read| at <= read);
                                polled.read += usize::from(read);
                                let listed = standin
                                    .chats
                                    .iter()
                                    .find(|listed| channels::same_id(&listed.id, chat))
                                    .map(|listed| listed.name.as_str());
                                let chat_name = names::chat(
                                    candidate.kind,
                                    &candidate.naming,
                                    owner,
                                    &asked,
                                    listed,
                                );
                                polled.questions.push(Asked {
                                    read,
                                    chat_name,
                                    ..asked
                                });
                            }
                        }
                        // The new messages, by the page's next link, until the checkpoint.
                        let mut next = if reached {
                            None
                        } else {
                            next_link(data, url).map(|next| (next, None))
                        };
                        // Then, for a question short of the messages before it (#3043), those
                        // sent before the oldest read, the question or older, read directly
                        // (#3178), never by a next link, which Work IQ was seen not to give;
                        // within the poll's pages.
                        if next.is_none()
                            && short_of_context(&polled.questions, chat, threads.get(chat))
                        {
                            next = candidate.oldest.and_then(|bound| {
                                Some((draft_context::before_url(chat, bound)?, Some(bound)))
                            });
                        }
                        if let Some((url, before)) = next {
                            queue.push(Page::Messages {
                                chat: chat.clone(),
                                url,
                                before,
                            });
                        }
                    }
                }
            }
            // Once a page read for context failed, Work IQ is read no more for context.
            if polled.context.is_some() {
                queue.retain(|page| !page.for_context());
            }
        }
        // What is left after the last page a poll reads.
        let mut waiting = HashSet::new();
        for page in &queue {
            match page {
                Page::Messages {
                    before: Some(_), ..
                } => {}
                Page::Messages { chat, .. } => match candidates.get(chat) {
                    Some(candidate) if candidate.pages == 0 => {
                        waiting.insert(chat.clone());
                    }
                    _ => polled.cut += 1,
                },
                Page::Chats(_) => polled.more_chats = true,
                Page::Me | Page::Mailbox => {}
            }
        }
        polled.waiting = waiting.len();
        for asked in &mut polled.questions {
            let (before, after) = threads
                .get(&asked.chat)
                .map_or_else(Default::default, |messages| thread_around(asked, messages));
            asked.before = before;
            asked.after = after;
        }
        for (id, candidate) in candidates {
            if candidate.given {
                polled.places.push(polls::Read {
                    id: id.clone(),
                    team: None,
                    kind: polls::Place::of(candidate.kind),
                    at: now,
                });
            }
            if !waiting.contains(&id) {
                let at = candidate.preview.max(candidate.newest);
                self.checkpoints.chats.insert(id, at);
            }
        }
        let watched = self
            .channels(client, now, standin, away, &mut polled)
            .await?;
        polled.channels = !watched.is_empty();
        let owner = self.owner.clone().unwrap_or_default();
        let names = mention_names(self.owner_name.as_deref(), &standin.mention_names);
        let checkpoints = &mut self.checkpoints.channels;
        let mut found =
            channels::read(client, &watched, checkpoints, &owner, &names, &awaited).await?;
        for asked in &mut found.questions {
            let team = asked
                .thread
                .as_ref()
                .map_or("", |thread| thread.team.as_str());
            asked.chat_name = names::channel(standin, team, &asked.chat);
        }
        polled.questions.append(&mut found.questions);
        for (team, id) in std::mem::take(&mut found.read) {
            polled.places.push(polls::Read {
                id,
                team: Some(team),
                kind: polls::Place::Channel,
                at: now,
            });
        }
        polled.in_channels = found;
        polled.questions.sort_by_key(|asked| asked.at);
        // Of the messages heard only as the answer a clarifying question awaits, the asker's
        // first there: a later one answers nothing.
        let mut first = HashSet::new();
        polled.questions.retain(|asked| {
            let root = asked.thread.as_ref().map(|thread| thread.root.clone());
            let sender = asked.sender.id.to_lowercase();
            first.insert((asked.chat.clone(), root, sender)) || !asked.awaited
        });
        polled.read = polled.questions.iter().filter(|asked| asked.read).count();
        self.check_readers(client, now, tenant.as_deref(), &mut polled.questions)
            .await?;
        Ok(polled)
    }

    /// Says, on each question the owner hasn't read in a group or meeting chat or a channel,
    /// whether people outside the owner's organization, the tenant `tenant`, can read a reply
    /// there, or may, and why (see [`audience`]): as read in the last 15 minutes (a chat's
    /// with the chat list), or else read now through `client`, once for each chat or channel.
    /// Without a tenant, nothing is read, and they may. A 1:1 chat is never checked.
    async fn check_readers(
        &mut self,
        client: &Client,
        now: i64,
        tenant: Option<&str>,
        questions: &mut [Asked],
    ) -> Result<(), Skip> {
        for asked in questions {
            if asked.read || asked.kind == ChatKind::OneOnOne {
                continue;
            }
            let outside = match (tenant, self.readers.get(&asked.chat, now)) {
                (None, _) => Some(Outside::Unknown),
                (Some(_), Some(checked)) => checked.outside,
                (Some(tenant), None) => {
                    let outside = match &asked.thread {
                        Some(thread) => {
                            audience::read_channel(client, &thread.team, &asked.chat, tenant)
                                .await?
                        }
                        None => audience::read_chat(client, &asked.chat, tenant).await?,
                    };
                    self.readers.put(&asked.chat, now, outside);
                    outside
                }
            };
            asked.outsiders = outside.map(|why| match asked.kind {
                ChatKind::Channel => Outsiders::Channel(why),
                _ => Outsiders::Chat(why),
            });
        }
        Ok(())
    }

    /// The channels the stand-in listens in now, with the owner `away` or not: each watched
    /// channel `channel add` looked up, and each channel of a listed team (see
    /// [`Watcher::channels_of_team`]), unless listed itself, as each listens (see
    /// [`StandIn::listening_in_channel`]); never one set to off or paused, nor one set to
    /// answer while the owner is away while they aren't. A team whose channels Work IQ doesn't
    /// give is counted in `polled`.
    async fn channels(
        &mut self,
        client: &Client,
        now: i64,
        standin: &StandIn,
        away: bool,
        polled: &mut Polled,
    ) -> Result<Vec<channels::Watched>, Skip> {
        let mut watched: Vec<channels::Watched> = Vec::new();
        let mut add = |team: &str, channel: &str, listen: Listen, floor: i64| {
            let known = watched
                .iter()
                .any(|w| channels::same_id(&w.channel, channel));
            if listen.now(away) && !known {
                watched.push(channels::Watched {
                    team: team.to_owned(),
                    channel: channel.to_owned(),
                    mode: listen.mode,
                    since: floor,
                });
            }
        };
        for channel in &standin.channels {
            if let (Some(team), Some(id)) = (&channel.team_id, &channel.channel_id) {
                let listen = channel.listening();
                add(
                    team.as_str(),
                    id.as_str(),
                    listen,
                    self.checkpoints.floor(listen.when),
                );
            }
        }
        for team in &standin.teams {
            if !team.listening().now(away) {
                continue;
            }
            let Some(ids) = self.channels_of_team(client, &team.id, now).await? else {
                polled.unreadable_teams += 1;
                continue;
            };
            for id in ids {
                let listen = standin.listening_in_channel(&team.id, &id);
                let floor = self.checkpoints.floor(listen.when);
                add(team.id.as_str(), id.as_str(), listen, floor);
            }
        }
        Ok(watched)
    }

    /// The IDs of the channels of the listed team `team`, read through `client` at most once
    /// a day, or, when Work IQ didn't give them, once an hour: none then.
    async fn channels_of_team(
        &mut self,
        client: &Client,
        team: &str,
        now: i64,
    ) -> Result<Option<Vec<String>>, Skip> {
        if let Some((at, ids)) = self.team_channels.get(team) {
            let every = if ids.is_some() {
                HOURS_EVERY_SECS
            } else {
                MAX_BACKOFF_SECS
            };
            if (0..every).contains(&(now - at)) {
                return Ok(ids.clone());
            }
        }
        let ids = channels::team_channels(client, team).await?;
        self.team_channels
            .insert(team.to_owned(), (now, ids.clone()));
        Ok(ids)
    }

    /// The chat `chat` of the chat list, if the stand-in listens there now, with the owner
    /// `away` or not, as `standin` says, and its preview is newer than its checkpoint.
    fn candidate(
        &self,
        chat: &Value,
        standin: &StandIn,
        away: bool,
    ) -> Option<(String, Candidate)> {
        let id = chat.get("id")?.as_str()?;
        check_chat_id(id).ok()?;
        let kind = ChatKind::of(chat.get("chatType").and_then(Value::as_str));
        let listen = standin.listening_in_chat(id, kind);
        if !listen.now(away) {
            return None;
        }
        let preview = time_of(chat.pointer("/lastMessagePreview/createdDateTime"))?;
        let checkpoint = self.checkpoints.of(id, listen.when);
        if preview <= checkpoint {
            return None;
        }
        let candidate = Candidate {
            kind,
            mode: listen.mode,
            preview,
            read: time_of(chat.pointer("/viewpoint/lastMessageReadDateTime")),
            checkpoint,
            newest: checkpoint,
            oldest: None,
            pages: 0,
            given: false,
            naming: names::Naming::of(chat),
        };
        Some((id.to_owned(), candidate))
    }
}

/// "1 *one*" or "*n* *many*".
fn count(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

/// What each line about a poll ends with, as `standin` says: whether it posts its replies.
fn mode(standin: &StandIn) -> &'static str {
    if standin.teams_replies {
        POSTS
    } else {
        DRY_RUN
    }
}

/// What the watcher logs about a poll, if there is anything to say, ending with `mode`:
/// counts only, never a message.
fn report(polled: &Polled, mode: &str) -> Option<String> {
    let mut parts = Vec::new();
    if polled.read > 0 {
        parts.push(format!(
            "skipped {} you have read",
            count(polled.read, "question", "questions")
        ));
    }
    if polled.unreadable > 0 {
        parts.push(format!(
            "Work IQ didn't give the messages of {}",
            count(polled.unreadable, "chat", "chats")
        ));
    }
    if polled.cut > 0 {
        parts.push(format!(
            "read the most pages a poll reads ({MAX_PAGES}), so older new messages in {} were \
             skipped",
            count(polled.cut, "chat", "chats")
        ));
    }
    if polled.waiting > 0 {
        parts.push(format!(
            "{} with new messages wait for the next poll",
            count(polled.waiting, "chat", "chats")
        ));
    }
    if polled.no_paging > 0 {
        parts.push(format!(
            "Work IQ couldn't page further back in {}, so the questions there go on without the \
             earlier messages",
            count(polled.no_paging, "chat", "chats")
        ));
    }
    if polled.more_chats {
        parts.push(format!(
            "your chat list has more than {MAX_PAGES} pages; the rest isn't read"
        ));
    }
    let channels = &polled.in_channels;
    if polled.unreadable_teams > 0 {
        parts.push(format!(
            "Work IQ didn't give the channels of {}; they are read again later",
            count(polled.unreadable_teams, "listed team", "listed teams")
        ));
    }
    if channels.unreadable > 0 {
        parts.push(format!(
            "Work IQ didn't give all the messages of {}; they are read again at the next poll",
            count(channels.unreadable, "watched channel", "watched channels")
        ));
    }
    if channels.cut > 0 {
        parts.push(format!(
            "read the most pages a poll reads ({MAX_PAGES}), so replies in {} were skipped",
            count(channels.cut, "watched channel", "watched channels")
        ));
    }
    if channels.waiting > 0 {
        parts.push(format!(
            "{} with more changes wait for the next poll",
            count(channels.waiting, "watched channel", "watched channels")
        ));
    }
    if polled.questions.is_empty() && parts.is_empty() {
        return None;
    }
    let found = match polled.questions.len() - polled.read {
        0 => "found no new questions".to_owned(),
        n => format!("found {}", count(n, "new question", "new questions")),
    };
    let place = if polled.channels {
        "your Teams chats and watched channels"
    } else {
        "your Teams chats"
    };
    parts.insert(0, format!("{found} to you in {place}"));
    Some(format!("stand-in: {} {mode}", parts.join("; ")))
}

#[cfg(test)]
mod tests {
    use chrono::FixedOffset;
    use serde_json::json;

    use super::super::tests::{
        ADELE, Alice, GROUP, MEETING, MEGAN, NoWait, ONE, OWNER, PRIVATE, QUESTION, SEEN, TENANT,
        adele, busy, chat, colleagues, list, megan, message, ms, next_page, refused, utc,
    };
    use super::*;
    use crate::llm::{LlmTask, Provider, Ran, TaskContext};
    use crate::standin::learning;
    use crate::standin::listening::{ChatType, Listed, ListenedChat};
    use crate::standin::{Asking, INSTRUCTIONS, MODEL_TIMEOUT};
    use crate::workiq::audit::Audit;
    use crate::workiq::client::{FixedToken, RequestIds, WorkIqErrorKind};

    const AWAY: &str = "stand-in: you are away, so the agent polls your Teams chats for \
                        questions to you sent since Tue 2026-12-15 10:00: every 2 minutes in \
                        your working hours and every 15 minutes outside them (a dry run: \
                        nothing is posted)";

    #[tokio::test]
    async fn the_watcher_finds_exactly_the_questions_to_the_owner_and_skips_what_they_read() {
        let mut alice = Alice::new();
        alice.at("2026-12-15 09:00").await;
        busy(&alice);
        alice.at("2026-12-15 09:02").await;

        // The owner, her working hours and the chat list in one fetch; then the messages of
        // the chats with new messages she hasn't read, in one batched fetch; then, for their
        // questions short of earlier messages, those sent before the oldest read, directly.
        assert_eq!(
            alice.batches(),
            [
                vec![
                    ME.to_owned(),
                    away::MAILBOX_SETTINGS.to_owned(),
                    CHATS.to_owned()
                ],
                vec![CHATS.to_owned()],
                vec![newest_sent(ONE), newest_sent(GROUP), newest_sent(MEETING)],
                vec![
                    read_back(ONE, "2026-12-15 08:59"),
                    read_back(GROUP, "2026-12-15 08:50"),
                    read_back(MEETING, "2026-12-15 09:01:15"),
                ],
            ]
        );
        let found = alice.found();
        assert_eq!(found.len(), 1);
        let ids: Vec<&str> = found[0].iter().map(|asked| asked.id.as_str()).collect();
        assert_eq!(ids, ["one-1", "one-2", "group-1", "meeting-2"]);
        let read: Vec<bool> = found[0].iter().map(|asked| asked.read).collect();
        assert_eq!(read, [true, false, false, false]);
        let sender = Sender {
            id: MEGAN.to_owned(),
            name: Some("Megan Bowen".to_owned()),
            tenant: Some(TENANT.to_owned()),
            identity_type: Some("aadUser".to_owned()),
        };
        assert_eq!(
            found[0][2],
            Asked {
                chat: GROUP.to_owned(),
                thread: None,
                kind: ChatKind::Group,
                id: "group-1".to_owned(),
                at: ms("2026-12-15 09:01:05"),
                sender,
                text: "Hi Alice Smith, QUESTION-TEXT is the build green?".to_owned(),
                read: false,
                mentioned: true,
                outsiders: None,
                before: vec![Said {
                    by: "Megan Bowen".to_owned(),
                    text: PRIVATE.to_owned(),
                }],
                after: vec![
                    Said {
                        by: "Megan Bowen".to_owned(),
                        text: PRIVATE.to_owned(),
                    };
                    2
                ],
                awaited: false,
                chat_name: Some("your group chat with Megan Bowen and 1 other".to_owned()),
                html: Some("<p>Hi Alice Smith, QUESTION-TEXT is the build green?</p>".to_owned()),
            }
        );
        let one = &found[0][1];
        assert_eq!((one.chat.as_str(), one.kind), (ONE, ChatKind::OneOnOne));
        assert_eq!(one.sender.id, ADELE);
        assert_eq!(
            one.text,
            "QUESTION-TEXT When does the payments release ship?"
        );
        let deck = &found[0][3];
        assert_eq!(
            (deck.kind, deck.sender.id.as_str()),
            (ChatKind::Meeting, MEGAN)
        );
        assert_eq!(deck.text, "QUESTION-TEXT Can you share the deck?");
        assert_eq!(
            alice.logged(),
            [
                AWAY,
                "stand-in: found 3 new questions to you in your Teams chats; skipped 1 question \
                 you have read (a dry run: nothing is posted)",
            ]
        );
    }

    #[tokio::test]
    async fn it_keeps_only_ids_and_times_and_never_a_message() {
        let mut alice = Alice::new();
        alice.at("2026-12-15 09:00").await;
        busy(&alice);
        alice.at("2026-12-15 09:02").await;
        assert_eq!(alice.found().concat().len(), 4);
        let chats = BTreeMap::from([
            (ONE, ms("2026-12-15 09:01:40")),
            (GROUP, ms("2026-12-15 09:01:50")),
            (MEETING, ms("2026-12-15 09:01:55")),
            (SEEN, ms("2026-12-15 09:01")),
        ]);
        let since = ms("2026-12-15 09:00");
        assert_eq!(
            alice.kept(),
            Some(json!({ "since": since, "chats": chats }))
        );

        // Nothing new: only the chat list is read, and nothing is found again.
        alice.at("2026-12-15 09:04").await;
        assert_eq!(alice.batches().last().unwrap(), &[CHATS]);
        assert!(alice.found().is_empty());

        // A new message is found once.
        let read = Some("2026-12-15 09:00:30");
        let one = chat(ONE, "oneOnOne", "2026-12-15 09:05", read);
        alice.serve(CHATS, list(vec![one], None));
        let again = format!("<p>{QUESTION} Any news?</p>");
        let ask = format!("<p>{QUESTION} When does the payments release ship?</p>");
        let messages_now = vec![
            message("one-7", adele(), "2026-12-15 09:05", &again, &[]),
            message("one-2", adele(), "2026-12-15 09:01", &ask, &[]),
        ];
        alice.serve(&newest_sent(ONE), list(messages_now, None));
        alice.at("2026-12-15 09:06").await;
        let found = alice.found().concat();
        let ids: Vec<&str> = found.iter().map(|asked| asked.id.as_str()).collect();
        assert_eq!(ids, ["one-7"]);
        alice.at("2026-12-15 09:08").await;
        assert!(alice.found().is_empty());
        let chats = BTreeMap::from([
            (ONE, ms("2026-12-15 09:05")),
            (GROUP, ms("2026-12-15 09:01:50")),
            (MEETING, ms("2026-12-15 09:01:55")),
            (SEEN, ms("2026-12-15 09:01")),
        ]);
        assert_eq!(
            alice.kept(),
            Some(json!({ "since": since, "chats": chats }))
        );

        let kept = std::fs::read_to_string(path(&alice.profile)).unwrap();
        let logged = alice.logged().join("\n");
        assert!(logged.contains("found 1 new question to you"), "{logged}");
        let decided = alice.decided().join("\n");
        assert!(decided.contains("decided on a question"), "{decided}");
        let audit = alice.audit();
        assert!(audit.contains("stand-in"), "{audit}");
        let agent_audit = std::fs::read_to_string(alice.profile.audit_path()).unwrap();
        for text in [&kept, &logged, &decided, &audit, &agent_audit] {
            for marker in [
                PRIVATE,
                QUESTION,
                "payments",
                "Adele",
                "Megan",
                "Alice Smith",
            ] {
                assert!(!text.contains(marker), "{marker:?} in {text}");
            }
        }
    }

    #[tokio::test]
    async fn it_polls_every_2_minutes_in_working_hours_and_every_15_outside_only_while_away() {
        let mut alice = Alice::new();
        alice.set(true, Away::Off);
        alice.at("2026-12-15 09:00").await;
        alice.set(false, Away::On);
        alice.at("2026-12-15 09:01").await;
        assert_eq!(alice.fetches(), 0);
        assert_eq!(alice.kept(), None);

        // Tuesday 10:00 in UTC+1, within her working hours (Monday to Friday, 8 to 17).
        alice.set(true, Away::On);
        alice.at("2026-12-15 09:00").await;
        assert_eq!(alice.fetches(), 1);
        alice.at("2026-12-15 09:01:59").await;
        assert_eq!(alice.fetches(), 1);
        alice.at("2026-12-15 09:02").await;
        assert_eq!(alice.fetches(), 2);

        // 17:00 in UTC+1: outside them.
        alice.at("2026-12-15 16:00").await;
        assert_eq!(alice.fetches(), 3);
        alice.at("2026-12-15 16:14:59").await;
        assert_eq!(alice.fetches(), 3);
        alice.at("2026-12-15 16:15").await;
        assert_eq!(alice.fetches(), 4);

        // Saturday, then Monday 08:00 in UTC+1. The working hours are read again each day.
        alice.at("2026-12-19 10:00").await;
        alice.at("2026-12-19 10:14").await;
        assert_eq!(alice.fetches(), 5);
        alice.at("2026-12-19 10:15").await;
        assert_eq!(alice.fetches(), 6);
        alice.at("2026-12-21 07:00").await;
        alice.at("2026-12-21 07:02").await;
        assert_eq!(alice.fetches(), 8);
        let batches = alice.batches();
        assert_eq!(batches[4], [away::MAILBOX_SETTINGS, CHATS]);
        assert_eq!(batches[5], [CHATS]);

        // Back: no more polls.
        alice.set(true, Away::Off);
        alice.at("2026-12-21 07:30").await;
        assert_eq!(alice.fetches(), 8);

        // Recorded in the audit file, on the stand-in's own budget.
        let audit = alice.profile.dir.join(crate::workiq::audit::FILE);
        let entries = crate::workiq::audit::read(&audit).unwrap();
        assert_eq!(entries.len(), 8);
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

    #[tokio::test]
    async fn it_reads_at_most_5_pages_a_poll() {
        let mut alice = Alice::new();
        alice.at("2026-12-15 09:00").await;
        let two = "19:adele_bob@unq.gbl.spaces";
        let rest = "/me/chats?$expand=lastMessagePreview&$skiptoken=2";
        let first = vec![chat(ONE, "oneOnOne", "2026-12-15 09:01:50", None)];
        let next = format!("https://graph.microsoft.com/v1.0{rest}");
        alice.serve(CHATS, list(first, Some(&next)));
        let second = vec![chat(two, "oneOnOne", "2026-12-15 09:01:50", None)];
        alice.serve(rest, list(second, None));
        // Each page of the 1:1 chat with Adele has one new question, and a next page.
        for page in 1..=6 {
            let url = match page {
                1 => newest_sent(ONE),
                _ => format!("/chats/{ONE}/messages?$skiptoken={page}"),
            };
            let at = format!("2026-12-15 09:01:{}", 50 - page);
            let text = format!("<p>{QUESTION} {page}</p>");
            let asked = message(&format!("one-{page}"), adele(), &at, &text, &[]);
            alice.serve(&url, list(vec![asked], Some(&next_page(ONE, page + 1))));
        }
        // A link to another chat's messages isn't followed.
        let text = format!("<p>{QUESTION} two</p>");
        let asked = message("two-1", adele(), "2026-12-15 09:01:40", &text, &[]);
        let elsewhere = next_page("19:other@thread.v2", 2);
        alice.serve(&newest_sent(two), list(vec![asked], Some(&elsewhere)));

        alice.at("2026-12-15 09:02").await;
        let batches = alice.batches();
        assert_eq!(batches.len(), 6);
        assert_eq!(batches[1], [CHATS]);
        assert_eq!(batches[2], [newest_sent(ONE), rest.to_owned()]);
        let page = |n: usize| format!("/chats/{ONE}/messages?$skiptoken={n}");
        assert_eq!(batches[3], [page(2), newest_sent(two)]);
        // The other chat's question has nothing before it: those sent before it are read
        // directly, with the next page of the first.
        assert_eq!(batches[4], [page(3), read_back(two, "2026-12-15 09:01:40")]);
        assert_eq!(batches[5], [page(4)]);
        let found = alice.found().concat();
        let ids: Vec<&str> = found.iter().map(|asked| asked.id.as_str()).collect();
        assert_eq!(ids, ["two-1", "one-4", "one-3", "one-2", "one-1"]);
        assert_eq!(
            alice.logged(),
            [
                AWAY,
                "stand-in: found 5 new questions to you in your Teams chats; read the most \
                 pages a poll reads (5), so older new messages in 1 chat were skipped (a dry \
                 run: nothing is posted)",
            ]
        );
        let chats = BTreeMap::from([
            (ONE, ms("2026-12-15 09:01:50")),
            (two, ms("2026-12-15 09:01:50")),
        ]);
        let since = ms("2026-12-15 09:00");
        assert_eq!(
            alice.kept(),
            Some(json!({ "since": since, "chats": chats }))
        );
    }

    #[tokio::test]
    async fn a_question_short_of_earlier_messages_reads_those_before_it_directly_past_its_checkpoint()
     {
        let mut alice = Alice::new();
        alice.at("2026-12-15 09:00").await;
        let two = "19:adele_bob@unq.gbl.spaces";
        let chats = vec![
            chat(ONE, "oneOnOne", "2026-12-15 09:01", None),
            chat(two, "oneOnOne", "2026-12-15 09:01:40", None),
        ];
        alice.serve(CHATS, list(chats, None));
        let earlier = |n: usize| {
            let at = format!("2026-12-15 08:{}", 40 + n);
            message(
                &format!("one-e{n}"),
                adele(),
                &at,
                &format!("<p>earlier {n}</p>"),
                &[],
            )
        };
        // The newest page holds the question and one message before it, then the checkpoint,
        // and a next link, which isn't followed.
        let ask = format!("<p>{QUESTION} Who signs off?</p>");
        let first = vec![
            message("one-q", adele(), "2026-12-15 09:01", &ask, &[]),
            earlier(13),
        ];
        alice.serve(&newest_sent(ONE), list(first, Some(&next_page(ONE, 2))));
        // Those sent before the oldest read, all older than the checkpoint.
        let second: Vec<Value> = (1..=12).rev().map(earlier).collect();
        let one_back = read_back(ONE, "2026-12-15 08:53");
        alice.serve(&one_back, list(second, None));
        // The other chat's messages before its checkpoint can't be read.
        let text = format!("<p>{QUESTION} two</p>");
        let other = vec![
            message("two-1", adele(), "2026-12-15 09:01:40", &text, &[]),
            message("two-0", adele(), "2026-12-15 08:30", "<p>hello</p>", &[]),
        ];
        alice.serve(&newest_sent(two), list(other, Some(&next_page(two, 2))));

        alice.at("2026-12-15 09:02").await;

        // One read back for each, together, and no more once the question has enough.
        let batches = alice.batches();
        assert_eq!(batches.len(), 4, "{batches:?}");
        assert_eq!(batches[2], [newest_sent(ONE), newest_sent(two)]);
        assert_eq!(batches[3], [one_back, read_back(two, "2026-12-15 08:30")]);
        let found = alice.found().concat();
        let one = found.iter().find(|asked| asked.id == "one-q").unwrap();
        let before: Vec<&str> = one.before.iter().map(|said| said.text.as_str()).collect();
        let expected: Vec<String> = (4..=13).map(|n| format!("earlier {n}")).collect();
        assert_eq!(before, expected, "the last 10, oldest first");
        let other = found.iter().find(|asked| asked.id == "two-1").unwrap();
        assert_eq!(other.before.len(), 1);
        // The unreadable read counts neither as an unreadable chat nor as skipped messages.
        assert_eq!(
            alice.logged(),
            [
                AWAY,
                "stand-in: found 2 new questions to you in your Teams chats (a dry run: nothing \
                 is posted)",
            ]
        );
        let chats = BTreeMap::from([
            (ONE, ms("2026-12-15 09:01")),
            (two, ms("2026-12-15 09:01:40")),
        ]);
        let since = ms("2026-12-15 09:00");
        assert_eq!(
            alice.kept(),
            Some(json!({ "since": since, "chats": chats }))
        );
    }

    /// The direct read of the messages of `chat` sent before `time` (see [`utc`]).
    fn read_back(chat: &str, time: &str) -> String {
        draft_context::before_url(chat, ms(time)).unwrap()
    }

    /// A message from Megan at `at` (see [`utc`]) saying `text`, mentioning no one.
    fn from_megan(id: &str, at: &str, text: &str) -> Value {
        message(id, megan(), at, &format!("<p>{text}</p>"), &[])
    }

    #[tokio::test]
    async fn a_question_older_than_its_chats_newest_page_without_a_next_link_gets_the_messages_just_before_it()
     {
        let mut alice = Alice::new();
        alice.at("2026-12-15 09:00").await;
        let chats = vec![chat(GROUP, "group", "2026-12-15 09:00:49", None)];
        alice.serve(CHATS, list(chats, None));
        // The newest page as Work IQ gave it (#3178): 20 messages and no next link, the
        // question the oldest of them, so none before it.
        let mut newest: Vec<Value> = (1..=19)
            .rev()
            .map(|n| {
                let at = format!("2026-12-15 09:00:{}", 30 + n);
                from_megan(&format!("after-{n}"), &at, &format!("after {n}"))
            })
            .collect();
        let ask = format!("<p>Hi Alice, {QUESTION} who signs off?</p>");
        let asked = message("group-q", megan(), "2026-12-15 09:00:30", &ask, &[OWNER]);
        newest.push(asked);
        alice.serve(&newest_sent(GROUP), list(newest, None));
        // Read directly before the question, Work IQ slips in a newer message, and gives a
        // next link, which isn't followed.
        let mut back = vec![from_megan("slipped", "2026-12-15 09:00:45", "not older")];
        back.extend((1..=12).rev().map(|n| {
            let at = format!("2026-12-15 08:{}", 40 + n);
            from_megan(&format!("earlier-{n}"), &at, &format!("earlier {n}"))
        }));
        let back_url = read_back(GROUP, "2026-12-15 09:00:30");
        alice.serve(&back_url, list(back, Some(&next_page(GROUP, 2))));
        let linked = vec![from_megan("linked", "2026-12-15 09:00:48", "linked")];
        let link = format!("/chats/{GROUP}/messages?$skiptoken=2");
        alice.serve(&link, list(linked, None));

        alice.at("2026-12-15 09:02").await;

        let batches = alice.batches();
        assert_eq!(
            batches[2..],
            [vec![newest_sent(GROUP)], vec![back_url.clone()]]
        );
        let filter = "messages?$orderby=createdDateTime%20desc&$filter=createdDateTime%20lt%20\
                      2026-12-15T09:00:30.000Z&$top=50";
        assert!(back_url.ends_with(filter), "{back_url}");
        let found = alice.found().concat();
        let ids: Vec<&str> = found.iter().map(|asked| asked.id.as_str()).collect();
        assert_eq!(ids, ["group-q"]);
        let before: Vec<&str> = found[0].before.iter().map(|s| s.text.as_str()).collect();
        let expected: Vec<String> = (3..=12).map(|n| format!("earlier {n}")).collect();
        assert_eq!(before, expected, "the 10 just before it, oldest first");
        let after: Vec<&str> = found[0].after.iter().map(|s| s.text.as_str()).collect();
        let expected: Vec<String> = (10..=19).map(|n| format!("after {n}")).collect();
        assert_eq!(after, expected, "none of the slipped or linked messages");
        let chats = BTreeMap::from([(GROUP, ms("2026-12-15 09:00:49"))]);
        let since = ms("2026-12-15 09:00");
        assert_eq!(
            alice.kept(),
            Some(json!({ "since": since, "chats": chats }))
        );
    }

    #[tokio::test]
    async fn a_read_before_a_question_that_gives_nothing_older_says_work_iq_couldnt_page_back() {
        let mut alice = Alice::new();
        alice.at("2026-12-15 09:00").await;
        let two = "19:adele_bob@unq.gbl.spaces";
        let chats = vec![
            chat(ONE, "oneOnOne", "2026-12-15 09:01", None),
            chat(two, "oneOnOne", "2026-12-15 09:01:40", None),
        ];
        alice.serve(CHATS, list(chats, None));
        let ask = format!("<p>{QUESTION} Who signs off?</p>");
        let newest = vec![message("one-q", adele(), "2026-12-15 09:01", &ask, &[])];
        alice.serve(&newest_sent(ONE), list(newest.clone(), None));
        // Work IQ ignores the filter: the read before the question gives the newest page.
        let one_back = read_back(ONE, "2026-12-15 09:01");
        alice.serve(&one_back, list(newest, None));
        // The other chat starts with its question: the read before it comes back empty.
        let text = format!("<p>{QUESTION} two</p>");
        let first = vec![message("two-1", adele(), "2026-12-15 09:01:40", &text, &[])];
        alice.serve(&newest_sent(two), list(first, None));
        let two_back = read_back(two, "2026-12-15 09:01:40");
        alice.serve(&two_back, list(Vec::new(), None));

        alice.at("2026-12-15 09:02").await;

        let batches = alice.batches();
        assert_eq!(batches.len(), 4, "{batches:?}");
        assert_eq!(batches[3], [one_back, two_back]);
        let found = alice.found().concat();
        assert!(found.iter().all(|asked| asked.before.is_empty()));
        assert_eq!(
            alice.logged(),
            [
                AWAY,
                "stand-in: found 2 new questions to you in your Teams chats; Work IQ couldn't \
                 page further back in 1 chat, so the questions there go on without the earlier \
                 messages (a dry run: nothing is posted)",
            ]
        );
    }

    #[tokio::test]
    async fn new_messages_since_the_checkpoint_are_read_from_the_newest_page_only() {
        let mut alice = Alice::new();
        alice.at("2026-12-15 09:00").await;
        let chats = vec![chat(ONE, "oneOnOne", "2026-12-15 09:01", None)];
        alice.serve(CHATS, list(chats, None));
        // The question and ten messages before it, past the checkpoint, and a next link.
        let earlier: Vec<Value> = (1..=10)
            .rev()
            .map(|n| {
                let at = format!("2026-12-15 08:{}", 40 + n);
                message(&format!("one-e{n}"), adele(), &at, "<p>earlier</p>", &[])
            })
            .collect();
        let ask = format!("<p>{QUESTION} Who signs off?</p>");
        let mut page = vec![message("one-q", adele(), "2026-12-15 09:01", &ask, &[])];
        page.extend(earlier);
        alice.serve(
            &newest_sent(ONE),
            list(page.clone(), Some(&next_page(ONE, 2))),
        );

        alice.at("2026-12-15 09:02").await;

        assert_eq!(alice.batches()[2..], [vec![newest_sent(ONE)]]);
        let found = alice.found().concat();
        assert_eq!(found[0].before.len(), 10);

        // The next poll's new message: the newest page again, and nothing before it.
        let chats = vec![chat(ONE, "oneOnOne", "2026-12-15 09:03", None)];
        alice.serve(CHATS, list(chats, None));
        let again = format!("<p>{QUESTION} Any news?</p>");
        page.insert(
            0,
            message("one-r", adele(), "2026-12-15 09:03", &again, &[]),
        );
        alice.serve(&newest_sent(ONE), list(page, Some(&next_page(ONE, 2))));

        alice.at("2026-12-15 09:04").await;

        let batches = alice.batches();
        assert_eq!(
            batches[3..],
            [vec![CHATS.to_owned()], vec![newest_sent(ONE)]]
        );
        let found = alice.found().concat();
        let ids: Vec<&str> = found.iter().map(|asked| asked.id.as_str()).collect();
        assert_eq!(ids, ["one-r"]);
    }

    #[tokio::test]
    async fn a_page_read_only_for_context_that_work_iq_throttles_keeps_the_question_and_backs_off()
    {
        let mut alice = Alice::new();
        alice.at("2026-12-15 09:00").await;
        let chats = vec![chat(ONE, "oneOnOne", "2026-12-15 09:01", None)];
        alice.serve(CHATS, list(chats, None));
        let ask = format!("<p>{QUESTION} Who signs off?</p>");
        let first = vec![
            message("one-q", adele(), "2026-12-15 09:01", &ask, &[]),
            message("one-e", adele(), "2026-12-15 08:50", "<p>earlier</p>", &[]),
        ];
        alice.serve(&newest_sent(ONE), list(first, Some(&next_page(ONE, 2))));
        let back = read_back(ONE, "2026-12-15 08:50");
        let slow_down = json!({ "statusCode": 429, "data": { "error": { "message": PRIVATE } } });
        alice.serve(&back, slow_down);

        alice.at("2026-12-15 09:02").await;

        assert_eq!(alice.batches().last().unwrap(), &[back]);
        let found = alice.found().concat();
        let ids: Vec<&str> = found.iter().map(|asked| asked.id.as_str()).collect();
        assert_eq!(ids, ["one-q"]);
        let before: Vec<&str> = found[0].before.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(before, ["earlier"]);
        assert_eq!(
            alice.logged(),
            [
                AWAY,
                "stand-in: stopped reading earlier messages for the context of the questions: \
                 Work IQ is throttling calls; the questions go on with the messages read, and \
                 the next poll is at Tue 2026-12-15 10:06",
                "stand-in: found 1 new question to you in your Teams chats (a dry run: nothing \
                 is posted)",
            ]
        );
        let chats = BTreeMap::from([(ONE, ms("2026-12-15 09:01"))]);
        let since = ms("2026-12-15 09:00");
        assert_eq!(
            alice.kept(),
            Some(json!({ "since": since, "chats": chats }))
        );

        // It backs off as after a skipped poll.
        let fetches = alice.fetches();
        alice.at("2026-12-15 09:05").await;
        assert_eq!(alice.fetches(), fetches);
        alice.at("2026-12-15 09:06").await;
        assert_eq!(alice.fetches(), fetches + 1);
    }

    /// Work IQ throttling calls for 5 minutes, quoting `text`.
    fn throttled(text: &str) -> WorkIqError {
        WorkIqError::new(
            WorkIqErrorKind::Http(429),
            Class::Throttled(Some(Duration::from_secs(300))),
            format!("the server answered 429 Too Many Requests: {text}"),
            RequestIds::default(),
        )
    }

    #[tokio::test]
    async fn it_backs_off_on_errors_and_http_429_and_logs_the_skipped_poll() {
        let mut alice = Alice::new();
        alice.at("2026-12-15 09:00").await;
        assert_eq!(alice.fetches(), 1);

        // HTTP 429 asking for 5 minutes: more than the 4 minutes of backing off.
        alice.fails(Some(throttled(PRIVATE)));
        alice.at("2026-12-15 09:02").await;
        assert_eq!(alice.fetches(), 2);
        alice.at("2026-12-15 09:06").await;
        assert_eq!(alice.fetches(), 2);

        // Refused: 8 minutes.
        alice.fails(Some(refused(PRIVATE)));
        alice.at("2026-12-15 09:07").await;
        assert_eq!(alice.fetches(), 3);
        alice.at("2026-12-15 09:14").await;
        assert_eq!(alice.fetches(), 3);

        // Microsoft Graph's 429 for the chat list: 16 minutes.
        alice.fails(None);
        let slow_down = json!({ "statusCode": 429, "data": { "error": { "message": PRIVATE } } });
        alice.serve(CHATS, slow_down);
        alice.at("2026-12-15 09:15").await;
        assert_eq!(alice.fetches(), 4);
        alice.at("2026-12-15 09:30").await;
        assert_eq!(alice.fetches(), 4);

        // A poll that succeeds goes back to every 2 minutes.
        alice.serve(CHATS, list(Vec::new(), None));
        alice.at("2026-12-15 09:31").await;
        assert_eq!(alice.fetches(), 5);
        alice.at("2026-12-15 09:32:59").await;
        assert_eq!(alice.fetches(), 5);
        alice.at("2026-12-15 09:33").await;
        assert_eq!(alice.fetches(), 6);

        assert_eq!(
            alice.logged(),
            [
                AWAY,
                "stand-in: skipped polling your Teams chats: Work IQ is throttling calls; the \
                 next poll is at Tue 2026-12-15 10:07",
                "stand-in: skipped polling your Teams chats: a policy denies the call; the next \
                 poll is at Tue 2026-12-15 10:15",
                "stand-in: skipped polling your Teams chats: Work IQ is throttling calls; the \
                 next poll is at Tue 2026-12-15 10:31",
            ]
        );
    }

    #[tokio::test]
    async fn polling_pauses_until_midnight_when_its_budget_is_spent() {
        // The audit counts the budget by the machine's day, so this runs in its time zone.
        let local = |time: &str| {
            let time = NaiveDateTime::parse_from_str(time, "%Y-%m-%d %H:%M").unwrap();
            Local
                .from_local_datetime(&time)
                .earliest()
                .unwrap()
                .timestamp()
        };
        let mut alice = Alice::with(Local, 3);
        alice.at_unix(local("2026-12-15 10:00")).await;
        alice.at_unix(local("2026-12-15 10:02")).await;
        alice.at_unix(local("2026-12-15 10:04")).await;
        assert_eq!(alice.fetches(), 3);
        alice.at_unix(local("2026-12-15 10:06")).await;
        alice.at_unix(local("2026-12-15 10:08")).await;
        alice.at_unix(local("2026-12-15 23:59")).await;
        assert_eq!(alice.fetches(), 3);
        let logged = alice.logged();
        assert_eq!(
            logged.last().unwrap(),
            "stand-in: polling your Teams chats pauses until Wed 2026-12-16 00:00: the \
             stand-in's daily Work IQ budget is used up"
        );
        assert_eq!(logged.len(), 2);

        alice.at_unix(local("2026-12-16 00:00")).await;
        assert_eq!(alice.fetches(), 4);
        let audit = alice.profile.dir.join(crate::workiq::audit::FILE);
        let outcomes: Vec<String> = crate::workiq::audit::read(&audit)
            .unwrap()
            .into_iter()
            .map(|entry| entry.outcome)
            .collect();
        assert_eq!(outcomes, ["ok", "ok", "ok", "refused", "ok"]);
    }

    /// The stand-in's model for Learn from this place, which a run that finds no question
    /// answered never asks.
    struct NoDrafts;

    #[async_trait::async_trait]
    impl Executor for NoDrafts {
        fn providers(&self) -> Vec<Provider> {
            vec![Provider::Copilot]
        }

        async fn execute(&self, _: &LlmTask, _: &TaskContext) -> Result<Ran> {
            anyhow::bail!("there was nothing to draft")
        }
    }

    /// Learn from this place reads on the stand-in's daily Work IQ budget, the one polling
    /// uses, and keeps half of it for answering (#1844): a run stops reading before a fetch
    /// would leave less, saying so, and the poll right after it still reads Alice's chats and
    /// finds the questions to her in them, instead of pausing until midnight.
    #[tokio::test]
    async fn a_learning_run_leaves_half_the_budget_for_polling() {
        let mut alice = Alice::with(FixedOffset::east_opt(3_600).unwrap(), 8);
        alice.at("2026-12-15 09:00").await;
        assert_eq!(alice.fetches(), 1);
        // She lists the group chat Design review, whose members are all in her organization,
        // and allows what is unlabeled; it has more pages than her stand-in's 8 calls a day
        // would let a run read.
        let design = "19:design@thread.v2";
        alice.change(|standin| {
            standin.chats.push(ListenedChat {
                id: design.to_owned(),
                name: "Design review".to_owned(),
                kind: ChatType::Group,
                ..ListenedChat::default()
            });
            standin.labels = Some(vec!["General".to_owned(), "unlabeled".to_owned()]);
            Ok(())
        });
        alice.serve(&audience::chat_members(design), list(colleagues(), None));
        let text = format!("<p>{PRIVATE}</p>");
        for page in 1..=6 {
            let url = match page {
                1 => messages(design),
                _ => format!("{}?$skiptoken={page}", messages(design)),
            };
            let said = message(
                &format!("design-{page}"),
                adele(),
                "2026-12-14 12:00",
                &text,
                &[],
            );
            alice.serve(&url, list(vec![said], Some(&next_page(design, page + 1))));
        }

        // Who can read it, who Alice is and its first page: a second would leave fewer than
        // the 4 calls kept for answering.
        let audit = Audit::for_profile(&alice.profile)
            .with_clock(alice.clock.clone())
            .with_standin_budget(8);
        let tokens = Arc::new(FixedToken("token".to_owned()));
        let client = Client::with_transport(alice.work_iq.clone(), tokens)
            .with_audit(Arc::new(audit))
            .with_sleeper(Arc::new(NoWait));
        let start = learning::Start {
            place: Listed::Chat(design.to_owned()),
            days: learning::DEFAULT_DAYS,
            experts: Vec::new(),
        };
        let now = utc("2026-12-15 09:00");
        let prepared = learning::prepare(&alice.profile, start, &client, now)
            .await
            .unwrap();
        let asking = Asking {
            executor: &NoDrafts,
            provider: Provider::Copilot,
            model: None,
            effort: None,
            instructions: &INSTRUCTIONS,
            agent: None,
            timeout: MODEL_TIMEOUT,
            images: &[],
        };
        let run = learning::learn_from(&alice.profile, prepared, &client, &asking, now).await;
        assert_eq!(run.state, learning::State::Stopped);
        assert_eq!(run.stopped_by, Some(learning::StoppedBy::Budget));
        assert_eq!(
            run.why.as_deref(),
            Some("stopped to keep 4 Work IQ calls for answering today")
        );
        assert_eq!(run.read, 1);
        assert_eq!(alice.fetches(), 4);

        // The next poll reads her chat list, their new messages and those before the questions
        // short of earlier messages, and finds the questions.
        busy(&alice);
        alice.at("2026-12-15 09:02").await;
        assert_eq!(alice.fetches(), 7);
        assert_eq!(alice.found().concat().len(), 4);
        let logged = alice.logged().join("\n");
        assert!(!logged.contains("pauses"), "{logged}");
        let audit = alice.profile.dir.join(crate::workiq::audit::FILE);
        let outcomes: Vec<String> = crate::workiq::audit::read(&audit)
            .unwrap()
            .into_iter()
            .map(|entry| entry.outcome)
            .collect();
        assert_eq!(outcomes, ["ok"; 7]);
    }

    #[tokio::test]
    async fn turning_the_stand_in_off_deletes_its_checkpoints() {
        let mut alice = Alice::new();
        alice.at("2026-12-15 09:00").await;
        busy(&alice);
        alice.at("2026-12-15 09:02").await;
        // One initial fetch, then separate fetches for the chat list, new messages and those
        // before the questions short of earlier messages.
        assert_eq!(alice.fetches(), 4);
        assert_eq!(alice.found().concat().len(), 4);
        let file = path(&alice.profile);
        assert!(file.exists());

        let standin_path = alice.profile.standin_path();
        let turn = |enabled: bool| {
            StandIn::update(&standin_path, |standin| {
                standin.enabled = enabled;
                Ok(())
            })
            .unwrap();
        };
        turn(false);
        assert!(!file.exists());
        alice.at("2026-12-15 09:04").await;
        assert_eq!(alice.fetches(), 4);
        // Checkpoints left behind while it is off are deleted too.
        let left = Checkpoints {
            since: Some(1),
            chats: BTreeMap::from([(ONE.to_owned(), 2)]),
            ..Checkpoints::default()
        };
        left.save(&file).unwrap();
        alice.at("2026-12-15 09:05").await;
        assert!(!file.exists());
        assert_eq!(alice.fetches(), 4);

        // On again, it starts over from then, so nothing before is found again.
        turn(true);
        alice.at("2026-12-15 09:06").await;
        assert_eq!(alice.fetches(), 5);
        assert!(alice.found().is_empty());
        let since = ms("2026-12-15 09:06");
        assert_eq!(alice.kept(), Some(json!({ "since": since })));

        // Back: they are deleted too.
        StandIn::update(&standin_path, |standin| {
            standin.away = Away::Off;
            Ok(())
        })
        .unwrap();
        alice.at("2026-12-15 09:08").await;
        assert_eq!(alice.kept(), None);
        assert_eq!(alice.fetches(), 5);
        let deleted = "so your Teams chats aren't polled; their checkpoints are deleted";
        assert_eq!(
            alice.logged(),
            [
                AWAY.to_owned(),
                "stand-in: found 3 new questions to you in your Teams chats; skipped 1 question \
                 you have read (a dry run: nothing is posted)"
                    .to_owned(),
                format!("stand-in: the stand-in is off, {deleted}"),
                AWAY.replace("10:00", "10:06"),
                format!("stand-in: you are back, {deleted}"),
            ]
        );
    }

    /// The watcher records each poll, even one whose decisions fail, with when the next is due
    /// and whether the agent runs as the sign-in service; a poll that comes over 5 minutes late,
    /// after a restart, or a stop then, records when the agent wasn't running, and the agent's
    /// log says nothing of it. Stopping in time records no gap, and the times stay when the
    /// stand-in is turned off. The file keeps only times.
    #[tokio::test]
    async fn it_records_each_poll_and_when_the_agent_was_not_running() {
        let mut alice = Alice::new();
        let read = |alice: &Alice<FixedOffset>| Polls::load(&polls::path(&alice.profile)).unwrap();
        // Not as the sign-in service, even when the tests run under it.
        alice.watcher.service = false;
        alice.at("2026-12-15 09:00").await;
        alice.at("2026-12-15 09:02").await;
        // Four minutes late: no gap.
        alice.at("2026-12-15 09:08").await;
        let times = read(&alice);
        assert_eq!(times.last, Some(utc("2026-12-15 09:08")));
        assert_eq!(times.due, Some(utc("2026-12-15 09:10")));
        assert!(!times.service);
        assert!(times.gaps.is_empty());
        assert_eq!(alice.logged(), [AWAY]);

        // The machine sleeps; the agent starts again as the sign-in service at 12:00.
        alice.restart();
        alice.watcher.service = true;
        alice.at("2026-12-15 12:00").await;
        let asleep = polls::Gap {
            from: utc("2026-12-15 09:10"),
            to: utc("2026-12-15 12:00"),
        };
        let times = read(&alice);
        assert_eq!(times.last, Some(utc("2026-12-15 12:00")));
        assert!(times.service);
        assert_eq!(times.gaps, [asleep]);
        assert_eq!(alice.logged(), [AWAY]);

        // A poll whose decisions fail is recorded too.
        busy(&alice);
        *alice.recorder.fails_after.lock().unwrap() = Some(0);
        alice.at("2026-12-15 12:02").await;
        assert_eq!(read(&alice).last, Some(utc("2026-12-15 12:02")));
        *alice.recorder.fails_after.lock().unwrap() = None;

        // Back in time: no gap, and nothing is due.
        alice.set(true, Away::Off);
        alice.at("2026-12-15 12:05").await;
        let times = read(&alice);
        assert_eq!(
            (times.last, times.due),
            (Some(utc("2026-12-15 12:02")), None)
        );
        assert_eq!(times.gaps, [asleep]);

        // Away again; the agent stops at 12:30, and starts again after the stand-in was
        // turned off: it wasn't running from when the next poll was due.
        alice.set(true, Away::On);
        alice.at("2026-12-15 12:30").await;
        alice.restart();
        alice.set(false, Away::On);
        alice.at("2026-12-15 15:00").await;
        alice.at("2026-12-15 15:30").await;
        let off = polls::Gap {
            from: utc("2026-12-15 12:32"),
            to: utc("2026-12-15 15:00"),
        };
        let times = read(&alice);
        assert_eq!((times.due, times.gaps), (None, vec![asleep, off]));
        let kept = std::fs::read_to_string(polls::path(&alice.profile)).unwrap();
        let kept: Value = serde_json::from_str(&kept).unwrap();
        let mut fields: Vec<&String> = kept.as_object().unwrap().keys().collect();
        fields.sort();
        assert_eq!(fields, ["gaps", "last", "service"]);
        let logged = alice.logged().join("\n");
        assert!(
            !logged.contains("12:32") && !logged.contains("13:32"),
            "{logged}"
        );
    }
}
