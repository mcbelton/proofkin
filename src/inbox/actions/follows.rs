//! The follows (#2188): `inbox/follows.json` in the owner's profile, owner-only. A handler
//! with a follow (see [`super::Follow`]) follows the item a request it ran on named, until the
//! action it needs is done, within a time bound:
//!
//! - **What it follows** (see [`Thing`]): the first pull request the request names, for a
//!   follow until a pull request is approved, merged or closed; the first work item (Azure
//!   Boards) or issue (GitHub), until it is resolved; the newest mail it was asked in, until it
//!   is answered; and for a condition of the owner's, the first of those, or else the newest
//!   Teams thread it was asked in. Only what Proofkin's rules let the handler act for counts
//!   (see [`super::rules`]). A run on a triage starts it, unless the handler follows the
//!   request already; a request that names nothing to follow isn't followed.
//! - **Until** (see [`super::Until`]): a built-in condition, read from the facts a look reads
//!   (see [`Seen`]), or the owner's own, which the handler's model checks, with evidence, on the
//!   first look and each time what it follows changes.
//! - **Every**: how often it looks, at least every 5 minutes, with the account its host needs:
//!   the repository's, through gh on GitHub and az on Azure DevOps, and the owner's sign-in to
//!   Work IQ for mail and Teams (see [`read`]). On github.com, a pull request follow listens to
//!   the pull request's events instead (see [`listen`]). A change (a fact that differs from the
//!   last look's) runs the handler again on the request, on what changed, under its policies and
//!   Proofkin's rules (see [`super::engine::run_followed`]).
//! - **For and max runs**: past its deadline, or with a change after its last run, it stops,
//!   tells the people it was acting with, in one short note by the policy of the action it last
//!   made there, that the owner takes over, and hands the request over to them (see
//!   [`crate::inbox::Held`]).
//!
//! Each look counts on its handler's daily budget of looks, and its Work IQ calls and model
//! calls on the others (see [`super::Budget`]). A follow is kept across restarts with what it
//! last saw, its next look and its deadline; the owner lists them, stops one or extends it (see
//! [`stop`] and [`extend`]). An ended follow is kept as long as a run is (see [`prune`]).
//!
//! A follow keeps facts (states, commit IDs, counts and times), never what a message or a pull
//! request says, but for an owner's condition, the evidence the model quoted to show it was met
//! (see [`Followed::evidence`]).
//!
//! The assigned-work handler (#2193) follows through instead (see [`Through`] and
//! [`crate::inbox::actions::assigned_work::through`]): not from a run on a triage, but from each
//! plan it started for an issue or a work item, it follows that issue or work item and the pull
//! request the plan opens, and reports progress on it in Proofkin's own words, with no model.

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::handlers::{Follow, Handler, MAX_FOLLOW_RUNS, MAX_FOR_HOURS, Until};
use super::policies::Refusal;
use super::rules::{Allowed, Rules};
use crate::inbox::{Ref, Request, Source, cut, redacted};
use crate::profile::Profile;
use crate::repo_account::RepoHost;

pub mod listen;
mod read;
mod watch;

pub use listen::Listener;
pub use watch::{Watch, Watched, follow_up, watch};

/// The follows' file in the Inbox's folder.
pub const FILE: &str = "follows.json";
/// An hour, in seconds.
const HOUR: u64 = 60 * 60;
/// The longest a follow lasts from when it started, extended or not: 14 days.
pub const MAX_SECS: u64 = MAX_FOR_HOURS as u64 * HOUR;
/// The most of a fact, a reason or an evidence kept, in characters.
const MAX_NOTE_CHARS: usize = 500;

/// What a follow follows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Thing {
    /// A pull request of the repository `repo` (`host/slug`), on GitHub or Azure Repos.
    PullRequest { repo: String, number: u64 },
    /// An issue of the GitHub repository `repo`.
    Issue { repo: String, number: u64 },
    /// An Azure Boards work item, in the project of the Azure Repos repository `repo`.
    WorkItem { repo: String, id: u64 },
    /// The mail thread of the mail `id`, which arrived at `at` (seconds since the Unix epoch),
    /// and its conversation, once a look read it.
    Mail {
        id: String,
        at: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        conversation: Option<String>,
    },
    /// The Teams thread of the message `message` in the chat or channel `place` (of the team
    /// `team`, for a channel), asked at `at`.
    Teams {
        place: String,
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        team: Option<String>,
        at: u64,
    },
}

impl Thing {
    /// In words: "pull request github.com/contoso-labs/widgets#12".
    pub fn describe(&self) -> String {
        match self {
            Self::PullRequest { repo, number } => format!("pull request {repo}#{number}"),
            Self::Issue { repo, number } => format!("issue {repo}#{number}"),
            Self::WorkItem { repo, id } => format!("work item {id} of {repo}'s project"),
            Self::Mail { .. } => "the mail thread it was asked in".to_owned(),
            Self::Teams { .. } => "the Teams thread it was asked in".to_owned(),
        }
    }

    /// The repository it is in (`host/slug`), if any.
    pub fn repo(&self) -> Option<&str> {
        match self {
            Self::PullRequest { repo, .. }
            | Self::Issue { repo, .. }
            | Self::WorkItem { repo, .. } => Some(repo),
            Self::Mail { .. } | Self::Teams { .. } => None,
        }
    }

    /// Whether Proofkin listens to its events instead of looking: a pull request on
    /// github.com (see [`listen`]).
    pub fn listens(&self) -> bool {
        match self {
            Self::PullRequest { repo, .. } => repo
                .split('/')
                .next()
                .is_some_and(|host| host.eq_ignore_ascii_case(listen::HOST)),
            _ => false,
        }
    }
}

/// Where a follow stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FollowStatus {
    /// It follows.
    Following,
    /// What it waited for came: its condition was met.
    Done,
    /// It reached its deadline: it handed its request over to the owner.
    TimedOut,
    /// What it follows changed after its last run: it handed its request over to the owner.
    RunsSpent,
    /// The owner stopped it, or it stopped as it says: its handler or its request went.
    Stopped,
}

impl FollowStatus {
    /// Its name, as `follows.json` and the API name it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Following => "following",
            Self::Done => "done",
            Self::TimedOut => "timed-out",
            Self::RunsSpent => "runs-spent",
            Self::Stopped => "stopped",
        }
    }
}

/// What a look saw of what a follow follows: facts only, never what it says.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    /// When, in seconds since the Unix epoch.
    pub at: u64,
    /// Each fact by its name, as Proofkin names it: "state": "open", "approved": "yes"…
    pub facts: BTreeMap<String, String>,
}

impl Seen {
    /// The fact `name`, if it was read.
    pub fn fact(&self, name: &str) -> Option<&str> {
        self.facts.get(name).map(String::as_str)
    }

    /// What changed from `before`, in words, a line for each fact: empty when nothing did. A
    /// fact read now that `before` didn't have counts as changed.
    pub fn changes_from(&self, before: &Seen) -> Vec<String> {
        let mut changed = Vec::new();
        for (name, now) in &self.facts {
            match before.facts.get(name) {
                Some(was) if was == now => {}
                Some(was) => changed.push(format!("{name}: {was} → {now}")),
                None => changed.push(format!("{name}: {now}")),
            }
        }
        changed
    }

    /// The names of the facts that changed from `before`, as [`Seen::changes_from`] counts
    /// them.
    pub fn changed_from(&self, before: &Seen) -> Vec<&str> {
        let same = |name: &String, now: &String| before.facts.get(name) == Some(now);
        self.facts
            .iter()
            .filter(|(name, now)| !same(name, now))
            .map(|(name, _)| name.as_str())
            .collect()
    }
}

/// What a follow-through of the assigned-work handler follows besides its issue or work item
/// (#2193): the plan the handler started for it, and the pull request that plan opens (see
/// [`crate::inbox::actions::assigned_work::through`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Through {
    /// The repository the plan works in, where its pull request opens (`host/slug`).
    pub repo: String,
    /// The plan, as the agent's web UI that started it numbers it.
    pub plan: u64,
    /// The run it started as: its pull request's description names it.
    pub run: String,
    /// Its pull request in `repo`, once a look found it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull: Option<u64>,
}

/// Whether a follow listens to what it follows on github.com (see [`listen`]), as the agent
/// last told it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listening {
    /// Whether it listens now: when it doesn't, it looks every so often instead.
    pub on: bool,
    /// When its subscription last connected, in seconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<u64>,
    /// How many times it connected: the first time, each renewal and each reconnect.
    #[serde(default)]
    pub connects: u32,
    /// How many follows share its subscription: a repository has one (see [`listen`]).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub shared: u32,
    /// Why it doesn't listen, when it doesn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

/// A follow of a request by one of the owner's handlers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Followed {
    /// Its ID: 8 hexadecimal digits.
    pub id: String,
    /// The handler, by the kind it handles.
    pub handler: String,
    /// The request's ID in the Inbox.
    pub request: String,
    pub thing: Thing,
    /// When it is done, as its handler's follow said when it started.
    pub until: Until,
    /// How often it looks, in minutes.
    pub every_mins: u32,
    /// The most runs it makes.
    pub max_runs: u32,
    /// When it started, in seconds since the Unix epoch.
    pub started: u64,
    /// When it stops at the latest, in seconds since the Unix epoch.
    pub deadline: u64,
    pub status: FollowStatus,
    /// The runs it made on changes.
    #[serde(default)]
    pub runs: u32,
    /// The looks it made.
    #[serde(default)]
    pub looks: u32,
    /// How it ended, or why it waits, in a line.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub why: String,
    /// When it ended, in seconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<u64>,
    /// When it looks next, unless it listens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<u64>,
    /// Not before then: its handler's daily budget is spent, or its run waits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused: Option<u64>,
    /// Why it reads what it follows at its next chance: an event, a reconnect, a run that
    /// waits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub woken: Option<String>,
    /// When it last looked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub looked: Option<u64>,
    /// What its last look that counted saw: what the next one compares with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen: Option<Seen>,
    /// The looks that failed in a row, and why the last one did.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub failures: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missed: Option<String>,
    /// What showed its condition was met: the fact, or the model's evidence, which may quote
    /// what a look read (secrets redacted, cut).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<String>,
    /// Whether it listens, on github.com.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listening: Option<Listening>,
    /// The owner's Teams user ID, once a look of a Teams thread read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub me: Option<String>,
    /// When it handed its request over: the run of its note to the people it was acting with,
    /// or why there was none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// For a follow-through of the assigned-work handler (#2193): the plan it started for what
    /// it follows, and that plan's pull request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub through: Option<Through>,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

impl Followed {
    /// The follow `id` of `handler`, by its `follow`, of `thing` for request `request`, from
    /// `now`: following, with nothing seen yet.
    fn new(
        id: String,
        handler: &Handler,
        follow: &Follow,
        request: &str,
        thing: Thing,
        now: u64,
    ) -> Self {
        let hours = u64::from(follow.for_hours.clamp(1, MAX_FOR_HOURS));
        Self {
            id,
            handler: handler.kind.clone(),
            request: request.to_owned(),
            thing,
            until: follow.until.clone(),
            every_mins: follow.every_mins,
            max_runs: follow.max_runs,
            started: now,
            deadline: now + hours * HOUR,
            status: FollowStatus::Following,
            runs: 0,
            looks: 0,
            why: String::new(),
            ended: None,
            next: None,
            paused: None,
            woken: None,
            looked: None,
            seen: None,
            failures: 0,
            missed: None,
            evidence: None,
            listening: None,
            me: None,
            note: None,
            through: None,
        }
    }

    /// Whether it follows still.
    pub fn following(&self) -> bool {
        self.status == FollowStatus::Following
    }

    /// Whether it is due at `now`: past its deadline; else, unless it waits, on its first look,
    /// once woken, or at its next look unless it is `listening`.
    pub fn due(&self, now: u64, listening: bool) -> bool {
        if !self.following() {
            return false;
        }
        if now >= self.deadline {
            return true;
        }
        if self.paused.is_some_and(|until| now < until) {
            return false;
        }
        if self.seen.is_none() || self.woken.is_some() {
            return true;
        }
        !listening && self.next.is_none_or(|next| now >= next)
    }

    /// Ends it at `now` as `status`, saying `why`.
    fn end(&mut self, status: FollowStatus, why: &str, now: u64) {
        self.status = status;
        self.why = note(why);
        self.ended = Some(now);
        self.next = None;
        self.paused = None;
        self.woken = None;
        if let Some(listening) = &mut self.listening {
            listening.on = false;
        }
    }

    /// Wakes it, for `why`: it reads what it follows at its next chance.
    pub fn wake(&mut self, why: &str) {
        let why = match self.woken.take() {
            Some(was) if !was.split("; ").any(|said| said == why) => format!("{was}; {why}"),
            Some(was) => was,
            None => why.to_owned(),
        };
        self.woken = Some(note(&why));
    }

    /// What it follows, in words: "pull request github.com/x/y#12"; for a follow-through, its
    /// issue or work item and its plan's pull request: "issue github.com/x/y#5 and its pull
    /// request github.com/x/y#12".
    pub fn what(&self) -> String {
        let what = self.thing.describe();
        match &self.through {
            None => what,
            Some(Through {
                repo,
                pull: Some(number),
                ..
            }) => format!("{what} and its pull request {repo}#{number}"),
            Some(Through { repo, plan, .. }) => {
                format!("{what} and the pull request its plan {plan} opens in {repo}")
            }
        }
    }

    /// In words: "pull request github.com/x/y#12 until its pull request is approved:
    /// following, 1 of 5 runs".
    pub fn describe(&self) -> String {
        format!(
            "{} until {}: {}, {} of {} runs",
            self.what(),
            self.until.describe(),
            self.status.name(),
            self.runs,
            self.max_runs
        )
    }

    /// When it follows still but looks instead of listening, as it would on github.com, that it
    /// does and why: its subscription ended or didn't start (see [`listen`]).
    pub fn looks_instead(&self) -> Option<String> {
        let listening = self
            .listening
            .as_ref()
            .filter(|l| self.following() && !l.on)?;
        let why = listening
            .why
            .as_deref()
            .unwrap_or("its subscription to them isn't connected");
        Some(format!(
            "It looks every {} minutes instead of listening to its pull request's events: {why}",
            self.every_mins
        ))
    }

    /// The follow as the web UI's API and `proofkin inbox follow list --json` answer it: as
    /// kept, with what it follows, until when and where it stands in words, and its times in
    /// milliseconds since the Unix epoch.
    pub fn to_json(&self) -> Value {
        let mut value = serde_json::to_value(self).unwrap_or(Value::Null);
        let ms = |secs: u64| json!(secs.saturating_mul(1000));
        value["what"] = json!(self.what());
        value["until_shown"] = json!(self.until.describe());
        value["shown"] = json!(self.describe());
        value["looks_instead"] = json!(self.looks_instead());
        value["started_ms"] = ms(self.started);
        value["deadline_ms"] = ms(self.deadline);
        value["next_ms"] = self.next.map_or(Value::Null, ms);
        value["looked_ms"] = self.looked.map_or(Value::Null, ms);
        value["ended_ms"] = self.ended.map_or(Value::Null, ms);
        value
    }
}

/// `text` as a follow keeps it: secrets redacted, on one line, cut.
fn note(text: &str) -> String {
    let line: Vec<&str> = text.split_whitespace().collect();
    cut(&redacted(&line.join(" ")), MAX_NOTE_CHARS)
}

/// The follows, as their file keeps them, oldest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Follows {
    #[serde(default)]
    pub follows: Vec<Followed>,
}

impl Follows {
    /// Where `profile` keeps them.
    pub fn path(profile: &Profile) -> PathBuf {
        profile.inbox_dir().join(FILE)
    }

    /// `profile`'s follows: none when it has none yet.
    pub fn load(profile: &Profile) -> Result<Self> {
        crate::inbox::read(&Self::path(profile))
    }

    /// Changes `profile`'s follows with `change` under their lock, and writes them, owner-only,
    /// when it succeeds and changed them.
    pub fn update<T>(profile: &Profile, change: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let path = Self::path(profile);
        let _lock = crate::inbox::lock(&path)?;
        let mut follows: Self = crate::inbox::read(&path)?;
        let before = follows.clone();
        let result = change(&mut follows)?;
        if follows != before {
            crate::inbox::write(&path, &follows)?;
        }
        Ok(result)
    }

    /// The follow `id`.
    pub fn get(&self, id: &str) -> Option<&Followed> {
        self.follows.iter().find(|follow| follow.id == id.trim())
    }

    fn get_mut(&mut self, id: &str) -> Option<&mut Followed> {
        self.follows
            .iter_mut()
            .find(|follow| follow.id == id.trim())
    }

    /// The follows of request `id`, newest first.
    pub fn of_request(&self, id: &str) -> Vec<&Followed> {
        let mut follows: Vec<&Followed> = self.follows.iter().filter(|f| f.request == id).collect();
        follows.reverse();
        follows
    }

    /// The follows that follow still.
    pub fn following(&self) -> impl Iterator<Item = &Followed> {
        self.follows.iter().filter(|follow| follow.following())
    }

    /// Whether the handler of the kind `handler` follows request `request` now.
    fn follows(&self, handler: &str, request: &str) -> bool {
        self.following()
            .any(|f| f.handler.eq_ignore_ascii_case(handler) && f.request == request)
    }

    /// A new follow ID: 8 hexadecimal digits that no follow has.
    fn new_id(&self) -> String {
        loop {
            let id = uuid::Uuid::new_v4().simple().to_string()[..8].to_owned();
            if self.get(&id).is_none() {
                return id;
            }
        }
    }
}

/// What a follow until `until` follows of `request`, as Proofkin's rules `allowed` it (see the
/// module's documentation): none when the request names nothing of the kind.
fn thing_of(until: &Until, request: &Request, allowed: &Allowed, rules: &Rules) -> Option<Thing> {
    let host = |repo: &str| RepoHost::of_host(repo.split('/').next().unwrap_or_default());
    let pull = allowed.refs.iter().find_map(|named| match named {
        Ref::PullRequest { repo, number } => Some(Thing::PullRequest {
            repo: repo.clone(),
            number: *number,
        }),
        _ => None,
    });
    let work_item = allowed.refs.iter().find_map(|named| match named {
        Ref::WorkItem { id, .. } => super::engine::work_item_repo(request, named)
            .or_else(|| allowed.repo.clone())
            .filter(|repo| host(repo) == RepoHost::AzureRepos)
            .map(|repo| Thing::WorkItem { repo, id: *id }),
        _ => None,
    });
    let issue = allowed.refs.iter().find_map(|named| match named {
        Ref::Issue { repo, number } if host(repo) == RepoHost::Github => Some(Thing::Issue {
            repo: repo.clone(),
            number: *number,
        }),
        _ => None,
    });
    let newest = |source: Source| {
        allowed
            .items
            .iter()
            .map(|&at| &request.items[at])
            .filter(|item| item.source == source)
            .max_by_key(|item| item.at)
    };
    let mail = newest(Source::Mail).map(|item| Thing::Mail {
        id: item.id.clone(),
        at: item.at,
        conversation: None,
    });
    let teams = newest(Source::Teams).and_then(|item| {
        let place = item.place.trim();
        let mut parts = item.id.split('/');
        let (first, message) = (parts.next()?, parts.next()?);
        if !first.eq_ignore_ascii_case(place) || message.is_empty() {
            return None;
        }
        Some(Thing::Teams {
            place: place.to_owned(),
            message: message.to_owned(),
            team: rules.team_of(place).map(str::to_owned),
            at: item.at,
        })
    });
    match until {
        Until::PullRequestApproved | Until::PullRequestMerged | Until::PullRequestClosed => pull,
        Until::WorkItemResolved => work_item.or(issue),
        Until::MailAnswered => mail,
        Until::Custom(_) => pull.or(work_item).or(issue).or(mail).or(teams),
    }
}

/// Starts the follow of `handler` on `request` at `now`, after a run on its triage, when the
/// handler has a follow and doesn't follow the request already: on what Proofkin's rules
/// `allowed` it, as `rules` know it (see the module's documentation). Returns whether it
/// started one.
pub(super) fn start(
    profile: &Profile,
    handler: &Handler,
    request: &Request,
    allowed: &Allowed,
    rules: &Rules,
    now: u64,
) -> Result<bool> {
    let Some(follow) = &handler.follow else {
        return Ok(false);
    };
    let Some(thing) = thing_of(&follow.until, request, allowed, rules) else {
        return Ok(false);
    };
    Follows::update(profile, |follows| {
        if follows.follows(&handler.kind, &request.id) {
            return Ok(false);
        }
        let id = follows.new_id();
        let started = Followed::new(id, handler, follow, &request.id, thing, now);
        follows.follows.push(started);
        Ok(true)
    })
}

/// Starts following through, at `now`, on `thing`, an issue or a work item of request
/// `request` that `handler`'s plan `through` started for (#2193, see
/// [`crate::inbox::actions::assigned_work::through`]), when the handler has a follow and doesn't
/// follow `thing` for the request already. Returns its ID when it started one.
pub(in crate::inbox::actions) fn start_through(
    profile: &Profile,
    handler: &Handler,
    request: &str,
    thing: Thing,
    through: Through,
    now: u64,
) -> Result<Option<String>> {
    let Some(follow) = &handler.follow else {
        return Ok(None);
    };
    Follows::update(profile, |follows| {
        let followed = follows.following().any(|f| {
            f.handler.eq_ignore_ascii_case(&handler.kind)
                && f.request == request
                && f.thing == thing
        });
        if followed {
            return Ok(None);
        }
        let id = follows.new_id();
        let mut started = Followed::new(id.clone(), handler, follow, request, thing, now);
        started.through = Some(through);
        follows.follows.push(started);
        Ok(Some(id))
    })
}

/// Changes follow `id` of `profile` with `change` under the follows' lock, writing them only
/// when it succeeds; returns the follow as changed. Refused with a [`Refusal`] for a follow
/// that isn't there, or that doesn't follow any more.
fn change_following(
    profile: &Profile,
    id: &str,
    change: impl FnOnce(&mut Followed) -> std::result::Result<(), Refusal>,
) -> Result<Followed> {
    Follows::update(profile, |follows| {
        let Some(follow) = follows.get_mut(id) else {
            return Err(Refusal::Unknown(format!("there is no follow {:?}", id.trim())).into());
        };
        if !follow.following() {
            let why = format!(
                "it doesn't follow any more: it is {} ({})",
                follow.status.name(),
                follow.why
            );
            return Err(Refusal::Conflict(why).into());
        }
        change(follow)?;
        Ok(follow.clone())
    })
}

/// Stops follow `id` of `profile` for its owner, at `now`: it looks no more, and its handler
/// goes on running on the triages of its request. Refused with a [`Refusal`] for a follow that
/// isn't there, or doesn't follow any more. Returns the follow as stopped.
pub fn stop(profile: &Profile, id: &str, now: u64) -> Result<Followed> {
    change_following(profile, id, |follow| {
        follow.end(FollowStatus::Stopped, "stopped by you", now);
        Ok(())
    })
}

/// Extends follow `id` of `profile` for its owner by `hours` more hours and `runs` more runs:
/// its deadline stays within 14 days of when it started, and its runs within
/// [`MAX_FOLLOW_RUNS`]. Refused with a [`Refusal`], naming the field, changing nothing, for a
/// follow that isn't there or doesn't follow any more, and for an extension past those bounds
/// or of nothing. Returns the follow as extended.
pub fn extend(profile: &Profile, id: &str, hours: u32, runs: u32) -> Result<Followed> {
    if hours == 0 && runs == 0 {
        let why = "give the hours or the runs to add".to_owned();
        return Err(Refusal::Bad("hours", why).into());
    }
    change_following(profile, id, |follow| {
        let latest = follow.started + MAX_SECS;
        let deadline = follow.deadline.saturating_add(u64::from(hours) * HOUR);
        if deadline > latest {
            let left = latest.saturating_sub(follow.deadline) / HOUR;
            let why = format!(
                "a follow lasts at most {} days from when it started: it can have {left} more \
                 hours at most",
                MAX_FOR_HOURS / 24
            );
            return Err(Refusal::Bad("hours", why));
        }
        let max_runs = follow.max_runs.saturating_add(runs);
        if max_runs > MAX_FOLLOW_RUNS {
            let left = MAX_FOLLOW_RUNS.saturating_sub(follow.max_runs);
            let why = format!(
                "a follow runs at most {MAX_FOLLOW_RUNS} times: it can have {left} more runs at \
                 most"
            );
            return Err(Refusal::Bad("runs", why));
        }
        follow.deadline = deadline;
        follow.max_runs = max_runs;
        Ok(())
    })
}

/// Whether one of `profile`'s follows follows still, so that the agent keeps Work IQ at hand:
/// a follow reads a mail or Teams thread through it, and any follow may post its note in one
/// when it hands its request over, where its handler last replied (see [`watch`]). A
/// follow-through reads and posts on its issue or work item only, with its repository's
/// account, so it needs none.
pub fn wants_workiq(profile: &Profile) -> Result<bool> {
    if !Follows::path(profile).exists() {
        return Ok(false);
    }
    let follows = Follows::load(profile)?;
    let mut following = follows.following();
    Ok(following.any(|follow| follow.through.is_none()))
}

/// Removes from `profile`'s follows at `now` each that ended longer ago than the retention
/// period of `retention_secs`, as runs are. Returns how many it removed.
pub fn prune(profile: &Profile, now: u64, retention_secs: u64) -> Result<usize> {
    if !Follows::path(profile).exists() {
        return Ok(0);
    }
    Follows::update(profile, |follows| {
        let before = follows.follows.len();
        follows.follows.retain(|follow| {
            follow
                .ended
                .is_none_or(|ended| now.saturating_sub(ended) <= retention_secs)
        });
        Ok(before - follows.follows.len())
    })
}
