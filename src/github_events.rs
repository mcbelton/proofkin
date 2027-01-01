//! The agent's GitHub event subscriptions (#2522): one per linked github.com repository, which
//! the agent owns and every part that needs the repository shares: plan pull request steps,
//! Fix main first, the tracker, merge rules and the Inbox.
//!
//! A part takes a [`Hold`] on the repository while it needs it ([`Hub::hold`]); the repository's
//! subscription starts with the first hold and stops once none is held. Through its hold, a part
//! subscribes to the events it cares about ([`Hold::subscribe`]), by name (`check_suite`) or name
//! and action (`check_suite.completed`), and about its [`Subject`]: a pull request, an issue, the
//! default branch, a label or the whole repository. An event the forward hears is published
//! ([`Hub::publish`]) as a [`GithubEvent`], which holds only what routes it, never its payload,
//! and wakes each subscription it is about; the part then reads GitHub again. Nothing of an
//! event is kept, save a count of each event name heard, nor given to a model.
//!
//! Looking stays as the safety net: [`look_interval`] gives a part's look interval, 60 s while the
//! repository's subscription is down and 5 to 10 minutes while it is up. Each time the
//! subscription connects, its reconnect counter goes up and every subscription is woken, so each
//! part reads again for what it may have missed; when it drops, every subscription is woken too,
//! so each part looks again at once and then every 60 s. Each repository's [`Status`], listening
//! or looking and why, is for Settings and `proofkin doctor`.
//!
//! The subscription is the agent's own `gh webhook forward` (see [`forward`]): the first hold on
//! a repository starts it, with the hold's [`Runner`] ([`Hub::hold_with`]) or else the agent's
//! ([`Hub::run_with`]), so a plan's pull request step, Fix main first, the tracker and merge
//! rules start it as the Inbox does. Each event it hears is also queued for the subscriptions
//! it wakes ([`Subscription::heard`]), a few at most.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, watch};

use crate::repo_account::RepoHost;

pub mod forward;
mod payload;
mod shown;
pub(crate) mod tree;

pub use forward::{Accounts, Reached, Runner, Running, Timing, install_extension};

use forward::Forward;
pub use shown::{has_extension, keep, linked, running};

/// The host whose repositories have subscriptions: `gh webhook forward` supports no other.
pub const HOST: &str = "github.com";
/// How often a part looks while its repository's subscription is down.
pub const LOOK_DOWN: Duration = Duration::from_secs(60);
/// The shortest a part's look interval is while its repository's subscription is up.
pub const LOOK_UP_MIN: Duration = Duration::from_secs(5 * 60);
/// The longest a part's look interval is while its repository's subscription is up.
pub const LOOK_UP_MAX: Duration = Duration::from_secs(10 * 60);
/// What a person runs to give gh its webhook extension.
pub const INSTALL_EXTENSION: &str = "gh extension install cli/gh-webhook";
/// The most events a subscription keeps until its holder reads them: once more come, the
/// oldest go, and its holder reads everything again (see [`Subscription::reconnected`]).
pub const MAX_HEARD: usize = 64;

/// What Proofkin reads of a GitHub event: only what routes it, never its payload; a boss sends
/// it so to the peers whose pull request steps it is about (#2803).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GithubEvent {
    /// The repository, as `host/owner/name` (see [`key`]).
    pub repo: String,
    /// The event's name, such as `check_suite` or `issue_comment`.
    pub event: String,
    /// Its action, such as `completed`, if it has one.
    pub action: Option<String>,
    /// The pull requests it is about: one for a pull request's events, any number for a check
    /// suite's, a check run's or a workflow run's.
    pub pulls: Vec<u64>,
    /// The issue it is about, for an issue's events.
    pub issue: Option<u64>,
    /// The branch or ref it is about, such as a push's `refs/heads/main`.
    pub reference: Option<String>,
    /// The head commit it is about, such as a check suite's.
    pub head: Option<String>,
    /// Whether it is about the default branch: a workflow run that ran on it, or a push to it.
    pub default_branch: bool,
    /// The label it is about, for a label added or removed.
    pub label: Option<String>,
}

/// What a subscription's events must be about to wake it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Subject {
    /// A pull request, by number; its head commit and branch too, once set (see
    /// [`Subscription::set_head`] and [`Subscription::set_branch`]), for checks that name no
    /// pull request, as a fork's don't.
    PullRequest(u64),
    /// An issue, by number.
    Issue(u64),
    /// The repository's default branch.
    DefaultBranch,
    /// A label, by name, in any case.
    Label(String),
    /// Anything in the repository.
    Repository,
}

/// Why a repository's parts look instead of listening.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// gh has no webhook extension.
    NoExtension,
    /// The repository's account may not manage its webhooks.
    NoRight,
    /// It is on GitHub Enterprise, such as GHE.com.
    GheCom,
    /// It is on Azure Repos.
    AzureRepos,
    /// Its subscription ended and hasn't connected again yet.
    Disconnected,
    /// Its subscription hasn't started.
    NotStarted,
    /// Its forward started but hasn't said it is ready yet (see [`forward::READY`]).
    NotReady,
    /// Another agent holds the repository's forward, as GitHub lets a repository have one.
    HeldElsewhere,
    /// Only parts whose events another agent relays hold it, as a step for a boss that holds
    /// the repository's forward (see [`Hub::hold_relayed`]), so this agent runs none.
    Relayed,
}

impl Why {
    /// Why, in words.
    pub fn says(self) -> &'static str {
        match self {
            Self::NoExtension => "gh has no webhook extension",
            Self::NoRight => "the repository's account may not manage its webhooks",
            Self::GheCom => "gh webhook forward works only on github.com, not GitHub Enterprise",
            Self::AzureRepos => "it's on Azure Repos, which has no gh webhook forward",
            Self::Disconnected => "its subscription ended, and it connects again soon",
            Self::NotStarted => "its subscription hasn't started",
            Self::NotReady => "its subscription started but isn't forwarding events yet",
            Self::HeldElsewhere => {
                "another agent holds this repository's webhook forward, and GitHub allows only \
                 one; it tries again every 10 minutes"
            }
            Self::Relayed => {
                "the boss holds this repository's webhook forward and sends this agent's pull \
                 request steps their events; they look every 60 s while it doesn't"
            }
        }
    }

    /// What a person can run so it listens, if anything.
    pub fn fix(self) -> Option<&'static str> {
        (self == Self::NoExtension).then_some(INSTALL_EXTENSION)
    }

    /// Why a repository on `host` can't listen at all, if it can't.
    pub fn of_host(host: &str) -> Option<Self> {
        if host.eq_ignore_ascii_case(HOST) {
            None
        } else if RepoHost::of_host(host) == RepoHost::AzureRepos {
            Some(Self::AzureRepos)
        } else {
            Some(Self::GheCom)
        }
    }
}

/// Whether a repository's parts listen or look.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Status {
    /// Its subscription runs.
    Listening {
        /// Since when, in seconds since the Unix epoch.
        since: u64,
        /// How many of each event it heard since then, by name.
        heard: BTreeMap<String, u64>,
    },
    /// Its parts look every so often instead.
    Looking {
        why: Why,
        /// More of why, such as gh's last words.
        #[serde(skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
}

impl Status {
    /// Whether its subscription runs.
    pub fn listening(&self) -> bool {
        matches!(self, Self::Listening { .. })
    }
}

/// A repository's subscription, as the web API and doctor show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RepoStatus {
    /// The repository, as `host/owner/name`.
    pub repo: String,
    #[serde(flatten)]
    pub status: Status,
    /// Why it looks, in words, when it does.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub says: Option<&'static str>,
    /// What a person can run so it listens, if anything.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<&'static str>,
    /// How many holds it has.
    pub holders: usize,
    /// How many times its subscription connected.
    pub reconnects: u64,
}

impl RepoStatus {
    /// `repo`'s subscription in `status`, with why it looks and its fix in words, if it looks.
    pub fn new(repo: String, status: Status, holders: usize, reconnects: u64) -> Self {
        let why = match status {
            Status::Looking { why, .. } => Some(why),
            Status::Listening { .. } => None,
        };
        Self {
            repo,
            status,
            says: why.map(Why::says),
            fix: why.and_then(Why::fix),
            holders,
            reconnects,
        }
    }
}

/// The repository key of `repo`: `host/owner/name` in lower case, on github.com when it names
/// only `owner/name`.
pub fn key(repo: &str) -> String {
    let repo = repo.trim().trim_matches('/').to_ascii_lowercase();
    if repo.matches('/').count() == 1 {
        format!("{HOST}/{repo}")
    } else {
        repo
    }
}

/// How long a part waits before it looks again: [`LOOK_DOWN`] while its repository's
/// subscription is down, and between [`LOOK_UP_MIN`] and [`LOOK_UP_MAX`] while it is up, the
/// same each time for the same `part` (such as a pull request's URL), so parts don't all look
/// at once.
pub fn look_interval(listening: bool, part: &str) -> Duration {
    if !listening {
        return LOOK_DOWN;
    }
    // FNV-1a, so a part's interval is the same in every process.
    let hash = part.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    let span = (LOOK_UP_MAX - LOOK_UP_MIN).as_secs() + 1;
    LOOK_UP_MIN + Duration::from_secs(hash % span)
}

/// The agent's hub, which every part of it shares.
pub fn hub() -> &'static Hub {
    static HUB: OnceLock<Hub> = OnceLock::new();
    HUB.get_or_init(Hub::default)
}

/// Each repository's subscription, by repository; a clone shares them.
#[derive(Clone, Default)]
pub struct Hub {
    inner: Arc<Mutex<Inner>>,
}

#[derive(Default)]
struct Inner {
    repos: HashMap<String, Repo>,
    /// The ID of the next subscription.
    next: u64,
    /// How the forwards pace themselves.
    timing: Timing,
    /// What runs the forward of a repository held without a runner of its own, once the
    /// agent set it ([`Hub::run_with`]).
    runner: Option<Arc<dyn Runner>>,
    /// The tasks of the forwards stopped as their repository's last hold let go, by
    /// repository, until they end: a forward started for it again waits for its own to end
    /// first, as GitHub lets a repository have only one.
    stopping: HashMap<String, tokio::task::JoinHandle<()>>,
}

/// A held repository's subscription.
struct Repo {
    holders: usize,
    /// How many of its holds are relayed ones ([`Hub::hold_relayed`]): while every hold is,
    /// no forward runs.
    relayed: usize,
    status: Status,
    reconnects: u64,
    subs: Vec<Entry>,
    /// The forward that listens, once a hold could start it: it stops when dropped.
    forward: Option<Forward>,
    /// Whether its forward said how its first connect went.
    settled: watch::Sender<bool>,
}

/// A subscription, as its repository keeps it.
struct Entry {
    id: u64,
    /// Shares deliveries without requesting a forward or a relay (see [`Hub::observe`]).
    observer: bool,
    /// The event names it wants, each `name` or `name.action`.
    names: Vec<String>,
    subject: Subject,
    head: Option<String>,
    /// The pull request's branch, without `refs/heads/`.
    branch: Option<String>,
    wake: Arc<Notify>,
    /// The events that woke it since its holder last read them, [`MAX_HEARD`] at most.
    heard: VecDeque<GithubEvent>,
    /// Whether events were let go before its holder read them.
    missed: bool,
}

impl Entry {
    /// Queues `event`, which is about it, and wakes its holder.
    fn hear(&mut self, event: &GithubEvent) {
        if self.heard.len() >= MAX_HEARD {
            self.heard.pop_front();
            self.missed = true;
        }
        self.heard.push_back(event.clone());
        self.wake.notify_one();
    }

    /// Whether `event` is about it.
    fn wants(&self, event: &GithubEvent) -> bool {
        let named = self.names.iter().any(|name| match name.split_once('.') {
            Some((name, action)) => name == event.event && event.action.as_deref() == Some(action),
            None => *name == event.event,
        });
        named
            && match &self.subject {
                // An event that names its pull requests is about those only; one that names
                // none is about the pull request whose head or branch it names.
                Subject::PullRequest(number) if !event.pulls.is_empty() => {
                    event.pulls.contains(number)
                }
                Subject::PullRequest(_) => {
                    (self.head.as_ref()).is_some_and(|head| event.head.as_ref() == Some(head))
                        || (self.branch.as_deref()).is_some_and(|branch| {
                            event.reference.as_deref().map(|reference| {
                                reference.strip_prefix("refs/heads/").unwrap_or(reference)
                            }) == Some(branch)
                        })
                }
                Subject::Issue(number) => event.issue == Some(*number),
                Subject::DefaultBranch => event.default_branch,
                Subject::Label(label) => event
                    .label
                    .as_deref()
                    .is_some_and(|name| name.eq_ignore_ascii_case(label)),
                Subject::Repository => true,
            }
    }
}

impl Hub {
    /// A hub whose forwards pace themselves by `timing`.
    pub fn with_timing(timing: Timing) -> Self {
        let hub = Self::default();
        hub.lock().timing = timing;
        hub
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Has each repository held without a runner of its own run its forward with `runner`,
    /// as the agent's parts that hold a repository don't bring one (see [`Hub::hold`]): those
    /// held now that have none start theirs now, within a Tokio runtime.
    pub fn run_with(&self, runner: Arc<dyn Runner>) {
        let weak = Arc::downgrade(&self.inner);
        let mut guard = self.lock();
        let inner = &mut *guard;
        inner.runner = Some(runner.clone());
        for (repo, held) in &mut inner.repos {
            let host = repo.split('/').next().unwrap_or_default();
            let own = held.holders > held.relayed;
            if own && held.forward.is_none() && Why::of_host(host).is_none() {
                let after = inner.stopping.remove(repo);
                held.unrelay();
                held.forward =
                    forward::start(weak.clone(), inner.timing, repo, runner.clone(), after);
            }
        }
    }

    /// A hold on `repo` (`host/owner/name`, or `owner/name` on github.com): its subscription
    /// starts with its first hold that can run it, with the agent's runner once it is set
    /// ([`Hub::run_with`]; see [`Hub::hold_with`]), and stops once none is held.
    pub fn hold(&self, repo: &str) -> Hold {
        self.take(repo, None, false)
    }

    /// A hold on `repo` that runs its forward with `runner` if none runs yet and its host has
    /// one (github.com): within a Tokio runtime, it starts now.
    pub fn hold_with(&self, repo: &str, runner: Arc<dyn Runner>) -> Hold {
        self.take(repo, Some(runner), false)
    }

    /// A hold on `repo` for a part whose events another agent sends it, as a boss that holds
    /// the repository's forward sends a worker's pull request step its events (#2803): it starts
    /// no forward, as GitHub lets a repository have one, and while every hold on `repo` is one,
    /// none runs and the repository looks for [`Why::Relayed`]. Its subscriptions take the
    /// events sent through [`Subscription::relayed`].
    pub fn hold_relayed(&self, repo: &str) -> Hold {
        self.take(repo, None, true)
    }

    /// Hear the repository's events if another part runs its forward, now or later. Use
    /// the same non-starting hold as a relay, but don't report a relay to Settings or doctor.
    pub(crate) fn observe(
        &self,
        repo: &str,
        events: &[&str],
        subject: Subject,
        wake: Arc<Notify>,
    ) -> Subscription {
        let sub = self
            .hold_relayed(repo)
            .subscribe_with(events, subject, wake);
        sub.with_entry(|entry| entry.observer = true);
        sub
    }

    fn take(&self, repo: &str, runner: Option<Arc<dyn Runner>>, relayed: bool) -> Hold {
        let repo = key(repo);
        let mut guard = self.lock();
        let inner = &mut *guard;
        let runner = runner.or_else(|| inner.runner.clone());
        let host = repo.split('/').next().unwrap_or_default();
        let can = Why::of_host(host).is_none();
        let held = match inner.repos.get_mut(&repo) {
            Some(held) => {
                held.holders += 1;
                held.relayed += usize::from(relayed);
                held
            }
            None => {
                let own = if relayed {
                    Why::Relayed
                } else {
                    Why::NotStarted
                };
                let why = Why::of_host(host).unwrap_or(own);
                let held = Repo {
                    holders: 1,
                    relayed: usize::from(relayed),
                    status: Status::Looking { why, detail: None },
                    reconnects: 0,
                    subs: Vec::new(),
                    forward: None,
                    settled: watch::Sender::new(false),
                };
                inner.repos.entry(repo.clone()).or_insert(held)
            }
        };
        if let Some(runner) = runner.filter(|_| !relayed && can && held.forward.is_none()) {
            let weak = Arc::downgrade(&self.inner);
            let after = inner.stopping.remove(&repo);
            held.unrelay();
            held.forward = forward::start(weak, inner.timing, &repo, runner, after);
        }
        drop(guard);
        Hold {
            hub: self.clone(),
            repo,
            relayed,
        }
    }

    /// Lets go of a hold on `repo`, a relayed one if `relayed`, and stops its subscription if
    /// it was the last, or its forward if only relayed holds are left.
    fn release(&self, repo: &str, relayed: bool) {
        let stopped = {
            let mut guard = self.lock();
            let inner = &mut *guard;
            let Some(held) = inner.repos.get_mut(repo) else {
                return;
            };
            held.holders = held.holders.saturating_sub(1);
            held.relayed = held.relayed.saturating_sub(usize::from(relayed));
            if held.holders > 0 {
                if held.holders == held.relayed
                    && let Some(forward) = held.forward.take()
                {
                    if held.status.listening() {
                        held.subs.iter().for_each(|entry| entry.wake.notify_one());
                    }
                    held.status = Status::Looking {
                        why: Why::Relayed,
                        detail: None,
                    };
                    if let Some(task) = forward.stop() {
                        inner.stopping.retain(|_, task| !task.is_finished());
                        inner.stopping.insert(repo.to_owned(), task);
                    }
                }
                return;
            }
            let mut stopped = inner.repos.remove(repo);
            // Its forward stops; one started again for the repository waits for it to end.
            if let Some(task) = stopped
                .as_mut()
                .and_then(|held| held.forward.take()?.stop())
            {
                inner.stopping.retain(|_, task| !task.is_finished());
                inner.stopping.insert(repo.to_owned(), task);
            }
            stopped
        };
        // What else it kept goes here, once the hub is unlocked.
        drop(stopped);
    }

    /// Wakes each subscription `event` is about, and counts it as heard if its repository
    /// listens; returns how many it woke.
    pub fn publish(&self, event: &GithubEvent) -> usize {
        let mut inner = self.lock();
        let Some(held) = inner.repos.get_mut(&key(&event.repo)) else {
            return 0;
        };
        if let Status::Listening { heard, .. } = &mut held.status {
            *heard.entry(event.event.clone()).or_default() += 1;
        }
        let mut woke = 0;
        for entry in held.subs.iter_mut().filter(|entry| entry.wants(event)) {
            entry.hear(event);
            woke += 1;
        }
        woke
    }

    /// Says `repo`'s subscription connected at `now` (seconds since the Unix epoch): it
    /// listens since then, and its reconnect counter goes up and every subscription is woken,
    /// so each part reads again.
    pub fn connected(&self, repo: &str, now: u64) {
        let mut inner = self.lock();
        let Some(held) = inner.repos.get_mut(&key(repo)) else {
            return;
        };
        held.status = Status::Listening {
            since: now,
            heard: BTreeMap::new(),
        };
        held.reconnects += 1;
        held.settled.send_replace(true);
        held.subs.iter().for_each(|entry| entry.wake.notify_one());
    }

    /// Says `repo`'s parts look instead, because of `why` (with more of it in `detail`); every
    /// subscription is woken if it listened, so each part looks again at once and then sooner.
    pub fn looking(&self, repo: &str, why: Why, detail: Option<String>) {
        let mut inner = self.lock();
        let Some(held) = inner.repos.get_mut(&key(repo)) else {
            return;
        };
        if held.status.listening() {
            held.subs.iter().for_each(|entry| entry.wake.notify_one());
        }
        held.status = Status::Looking { why, detail };
        held.settled.send_replace(true);
    }

    /// Whether `repo`'s subscription runs.
    pub fn listening(&self, repo: &str) -> bool {
        self.lock()
            .repos
            .get(&key(repo))
            .is_some_and(|held| held.status.listening())
    }

    /// How long `part` waits before it looks again at `repo` (see [`look_interval`]).
    pub fn look_every(&self, repo: &str, part: &str) -> Duration {
        look_interval(self.listening(repo), part)
    }

    /// How many times `repo`'s subscription connected: a part that saw it go up reads again.
    pub fn reconnects(&self, repo: &str) -> u64 {
        self.lock()
            .repos
            .get(&key(repo))
            .map_or(0, |held| held.reconnects)
    }

    /// `repo`'s subscription, while it is held.
    pub fn status(&self, repo: &str) -> Option<RepoStatus> {
        let repo = key(repo);
        let inner = self.lock();
        inner.repos.get(&repo).and_then(|held| held.shown(&repo))
    }

    /// Each held repository's subscription, by repository.
    pub fn statuses(&self) -> Vec<RepoStatus> {
        let inner = self.lock();
        let mut statuses: Vec<RepoStatus> = inner
            .repos
            .iter()
            .filter_map(|(repo, held)| held.shown(repo))
            .collect();
        statuses.sort_by(|a, b| a.repo.cmp(&b.repo));
        statuses
    }

    /// Has each forward that waits to connect again try now, as after gh got its webhook
    /// extension.
    pub fn retry(&self) {
        let inner = self.lock();
        for forward in inner
            .repos
            .values()
            .filter_map(|held| held.forward.as_ref())
        {
            forward.poke();
        }
    }
}

impl Repo {
    /// As the web API and doctor show it, for `repo`.
    fn shown(&self, repo: &str) -> Option<RepoStatus> {
        let holders = self.holders - self.subs.iter().filter(|entry| entry.observer).count();
        (holders > 0).then(|| {
            RepoStatus::new(
                repo.to_owned(),
                self.status.clone(),
                holders,
                self.reconnects,
            )
        })
    }

    /// Stops saying another agent relays its events, as its own forward starts: until that one
    /// says it is ready, it hasn't started.
    fn unrelay(&mut self) {
        if let Status::Looking {
            why: why @ Why::Relayed,
            ..
        } = &mut self.status
        {
            *why = Why::NotStarted;
        }
    }
}

/// A part's hold on a repository, which keeps its subscription running: it stops once no hold
/// is left. A clone is another hold, of the same kind.
pub struct Hold {
    hub: Hub,
    repo: String,
    /// Whether another agent sends its events ([`Hub::hold_relayed`]).
    relayed: bool,
}

impl Hold {
    /// The repository, as `host/owner/name`.
    pub fn repo(&self) -> &str {
        &self.repo
    }

    /// A subscription to the repository's events named in `events` (each `name`, or
    /// `name.action` for one action only) about `subject`, which wakes its holder.
    pub fn subscribe(&self, events: &[&str], subject: Subject) -> Subscription {
        self.subscribe_with(events, subject, Arc::new(Notify::new()))
    }

    /// A subscription as [`Hold::subscribe`] makes it, which wakes its holder through `wake`,
    /// as it may share it with what else wakes it.
    pub fn subscribe_with(
        &self,
        events: &[&str],
        subject: Subject,
        wake: Arc<Notify>,
    ) -> Subscription {
        let hold = self.clone();
        let mut inner = self.hub.lock();
        let id = inner.next;
        inner.next += 1;
        let held = inner
            .repos
            .get_mut(&self.repo)
            .expect("a held repository is kept");
        held.subs.push(Entry {
            id,
            observer: false,
            names: events.iter().map(|name| (*name).to_owned()).collect(),
            subject,
            head: None,
            branch: None,
            wake: wake.clone(),
            heard: VecDeque::new(),
            missed: false,
        });
        let seen = held.reconnects;
        drop(inner);
        Subscription {
            hold,
            id,
            wake,
            seen,
        }
    }

    /// Waits until the repository's forward said how its first connect went: at once when no
    /// forward runs.
    pub async fn settled(&self) {
        let mut settled = {
            let inner = self.hub.lock();
            match inner.repos.get(&self.repo) {
                Some(held) if held.forward.is_some() => held.settled.subscribe(),
                _ => return,
            }
        };
        let _ = settled.wait_for(|settled| *settled).await;
    }

    /// The repository's subscription, as the web API and doctor show it.
    pub fn status(&self) -> Option<RepoStatus> {
        self.hub.status(&self.repo)
    }

    /// Whether the repository's subscription runs.
    pub fn listening(&self) -> bool {
        self.hub.listening(&self.repo)
    }

    /// How long `part` waits before it looks again (see [`look_interval`]).
    pub fn look_every(&self, part: &str) -> Duration {
        self.hub.look_every(&self.repo, part)
    }

    /// How many times the repository's subscription connected.
    pub fn reconnects(&self) -> u64 {
        self.hub.reconnects(&self.repo)
    }
}

impl Clone for Hold {
    fn clone(&self) -> Self {
        self.hub.take(&self.repo, None, self.relayed)
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.hub.release(&self.repo, self.relayed);
    }
}

/// A part's subscription to some of a repository's events, which holds the repository.
pub struct Subscription {
    hold: Hold,
    id: u64,
    wake: Arc<Notify>,
    /// The reconnect counter when its holder last asked.
    seen: u64,
}

impl Subscription {
    /// Waits until an event it wants comes, or its repository's subscription connects or
    /// drops; a wake while its holder wasn't waiting isn't lost.
    pub async fn woken(&self) {
        self.wake.notified().await;
    }

    /// Whether the repository's subscription connected since its holder last asked (or since
    /// it subscribed), or events were let go before it read them (see [`MAX_HEARD`]), so the
    /// holder reads everything again.
    pub fn reconnected(&mut self) -> bool {
        let missed = self
            .with_entry(|entry| std::mem::take(&mut entry.missed))
            .unwrap_or(false);
        let now = self.hold.reconnects();
        let again = now != self.seen;
        self.seen = now;
        again || missed
    }

    /// The events that woke it since its holder last read them, oldest first.
    pub fn heard(&self) -> Vec<GithubEvent> {
        self.with_entry(|entry| entry.heard.drain(..).collect())
            .unwrap_or_default()
    }

    /// Sets the pull request's head commit (see [`Subject::PullRequest`]).
    pub fn set_head(&self, head: Option<&str>) {
        self.with_entry(|entry| entry.head = head.map(str::to_owned));
    }

    /// What `with` makes of its entry in the hub.
    fn with_entry<T>(&self, with: impl FnOnce(&mut Entry) -> T) -> Option<T> {
        let mut inner = self.hold.hub.lock();
        let entry = inner
            .repos
            .get_mut(&self.hold.repo)
            .and_then(|held| held.subs.iter_mut().find(|entry| entry.id == self.id));
        entry.map(with)
    }

    /// Sets the pull request's branch, with or without `refs/heads/` (see
    /// [`Subject::PullRequest`]).
    pub fn set_branch(&self, branch: Option<&str>) {
        let mut inner = self.hold.hub.lock();
        let entry = inner
            .repos
            .get_mut(&self.hold.repo)
            .and_then(|held| held.subs.iter_mut().find(|entry| entry.id == self.id));
        if let Some(entry) = entry {
            entry.branch = branch.map(|branch| {
                branch
                    .strip_prefix("refs/heads/")
                    .unwrap_or(branch)
                    .to_owned()
            });
        }
    }

    /// The hold it keeps on its repository.
    pub fn hold(&self) -> &Hold {
        &self.hold
    }

    /// How long `part` waits before it looks again (see [`look_interval`]).
    pub fn look_every(&self, part: &str) -> Duration {
        self.hold.look_every(part)
    }

    /// Where another agent's events for it go, as a boss sends a worker's pull request step
    /// those it heard (see [`Hub::hold_relayed`]).
    pub fn relayed(&self) -> Relayed {
        Relayed {
            hub: self.hold.hub.clone(),
            repo: self.hold.repo.clone(),
            id: self.id,
            wake: self.wake.clone(),
        }
    }
}

/// Where another agent's events for a subscription go ([`Subscription::relayed`]); it holds
/// nothing, and once the subscription is dropped, they go nowhere.
#[derive(Clone)]
pub struct Relayed {
    hub: Hub,
    repo: String,
    id: u64,
    wake: Arc<Notify>,
}

impl Relayed {
    /// Queues `event` for the subscription and wakes its holder, as if this agent had heard
    /// it, if it is about the subscription's repository and subject and names an event it
    /// wants; whether it did. The repository's count of events heard doesn't change, as this
    /// agent didn't hear it.
    pub fn deliver(&self, event: &GithubEvent) -> bool {
        if key(&event.repo) != self.repo {
            return false;
        }
        let mut inner = self.hub.lock();
        let entry = (inner.repos.get_mut(&self.repo))
            .and_then(|held| held.subs.iter_mut().find(|entry| entry.id == self.id))
            .filter(|entry| entry.wants(event));
        entry.map(|entry| entry.hear(event)).is_some()
    }

    /// Wakes the subscription's holder, so it reads again and looks at how often to look.
    pub fn wake(&self) {
        self.wake.notify_one();
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let mut inner = self.hold.hub.lock();
        if let Some(held) = inner.repos.get_mut(&self.hold.repo) {
            held.subs.retain(|entry| entry.id != self.id);
        }
    }
}

#[cfg(test)]
mod tests;
