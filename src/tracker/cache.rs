//! The board's items kept in memory per repository and project ([`ItemCache`]), so GET
//! /api/tracker/items answers at once. The first load reads them a page at a time, and the
//! answers have the items read so far until the last page arrives. Then refreshes read
//! only the items changed since the last read, in the background: soon after an issue of the
//! repository changes, as its GitHub event subscription hears (#2522); on a timer, every
//! minute while that subscription is down and every 5 to 10 minutes while it is up; and after
//! Proofkin files, plans or closes an issue ([`items_changed`]). Each time the subscription
//! connects, the next refresh reads every item, for what it may have missed. An answer never
//! waits for a refresh.

use super::*;
use crate::github_events::{Hub, Subject};
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use futures_util::future::BoxFuture;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use tokio::sync::watch;
use tokio::time::Instant;

/// Opens the tracker a read of the items uses; none if the profile has none.
pub type Connect = Arc<dyn Fn() -> BoxFuture<'static, Result<Option<Tracker>>> + Send + Sync>;

/// The most pages of items one read takes.
pub(super) const MAX_PAGES: usize = 50;
/// The most items whose sub-issue trees a refresh reads again because an issue in them
/// changed.
const MAX_TREES: usize = 20;
/// How long before the last read a refresh reads changes from, for clocks that differ.
const SINCE_MARGIN_SECS: i64 = 120;

/// The mutations after which items read before may be out of date: issues filed, planned
/// (made, placed under their run's issue and on the board), closed or reopened, and what
/// the board says of them.
const CHANGES: [&str; 13] = [
    "createIssue",
    "closeIssue",
    "reopenIssue",
    "updateIssue",
    "updateIssueIssueType",
    "addSubIssue",
    "addBlockedBy",
    "removeBlockedBy",
    "addLabelsToLabelable",
    "removeLabelsFromLabelable",
    "addAssigneesToAssignable",
    "addProjectV2ItemById",
    "updateProjectV2ItemFieldValue",
];

/// Whether mutation `field` changes what the board's items show.
pub(super) fn changes_items(field: &str) -> bool {
    CHANGES.contains(&field)
}

/// Tells the items kept of `config`'s repository and board that they changed, so they are
/// refreshed in the background.
pub(super) fn items_changed(config: &TrackerConfig) {
    item_cache().changed(config);
}

/// The items GET /api/tracker/items answers from.
pub fn item_cache() -> &'static ItemCache {
    static CACHE: OnceLock<ItemCache> = OnceLock::new();
    CACHE.get_or_init(|| ItemCache::new(CacheTiming::default()))
}

/// When [`ItemCache`] reads the items again.
#[derive(Debug, Clone, Copy)]
pub struct CacheTiming {
    /// How often items asked for are refreshed while their repository's GitHub event
    /// subscription is down; while it is up, every 5 to 10 minutes (see
    /// [`crate::github_events::look_interval`]).
    pub every: Duration,
    /// How often a refresh reads every item instead of those changed: one changed since
    /// can't say it was removed from the board.
    pub full_every: Duration,
    /// How long after the items were last asked for they are no longer refreshed.
    pub idle: Duration,
    /// How long a first load's answer waits for its first page.
    pub first_page: Duration,
    /// How long after a change the refresh starts, so changes made together are read
    /// together.
    pub after_change: Duration,
}

impl Default for CacheTiming {
    fn default() -> Self {
        CacheTiming {
            every: crate::github_events::LOOK_DOWN,
            full_every: Duration::from_secs(30 * 60),
            idle: Duration::from_secs(10 * 60),
            first_page: Duration::from_secs(20),
            after_change: Duration::from_millis(if cfg!(test) { 0 } else { 2_000 }),
        }
    }
}

/// Whose items, of which repository and board, read how ([`ItemsRead`]'s `state`, `closed`
/// and `depth`): each such has its own.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CacheKey {
    profile: String,
    host: String,
    /// In lowercase, as are the project's owner.
    repo: String,
    project: Option<(String, u64)>,
    state: Option<ItemState>,
    closed: bool,
    depth: usize,
}

impl CacheKey {
    /// The items profile `profile` reads with `config` as `read` says (but for where and
    /// since when, which the cache decides).
    pub fn new(profile: &str, config: &TrackerConfig, read: &ItemsRead) -> Self {
        CacheKey {
            profile: profile.to_owned(),
            host: config.host.to_ascii_lowercase(),
            repo: config.repo.to_ascii_lowercase(),
            project: project_of(config),
            state: read.state,
            closed: read.closed,
            depth: read.depth,
        }
    }

    /// A read of one page of the items, from the first.
    fn read(&self) -> ItemsRead {
        ItemsRead {
            state: self.state,
            closed: self.closed,
            depth: self.depth,
            since: None,
            after: None,
            pages: 1,
        }
    }

    /// Whether a change made with `config` may change these items: it is in their
    /// repository, or on their board.
    fn about(&self, config: &TrackerConfig) -> bool {
        self.host.eq_ignore_ascii_case(&config.host)
            && (self.repo.eq_ignore_ascii_case(&config.repo)
                || (self.project.is_some() && self.project == project_of(config)))
    }

    /// Their repository, as `host/owner/name`, whose GitHub events wake their refreshes.
    fn events_repo(&self) -> String {
        format!("{}/{}", self.host, self.repo)
    }
}

fn project_of(config: &TrackerConfig) -> Option<(String, u64)> {
    config
        .project
        .as_ref()
        .map(|p| (p.owner.to_ascii_lowercase(), p.number))
}

/// What [`ItemCache::items`] answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CachedItems {
    pub items: Vec<Item>,
    pub notes: Vec<String>,
    /// The board the items are on; none without one, or before the tracker was opened.
    pub board: Option<BoardLink>,
    /// When the read the items come from started (RFC 3339): those changed later may not
    /// show yet. None before a read started.
    pub read_at: Option<String>,
    /// The first load is still reading pages: more items are coming.
    pub more: bool,
    /// A refresh is reading what changed since `read_at`.
    pub refreshing: bool,
    /// Why the last read failed, if it did.
    pub refresh_error: Option<String>,
}

/// A board's title and address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BoardLink {
    pub title: String,
    pub url: String,
}

/// The board's items as they were last read, per [`CacheKey`].
pub struct ItemCache {
    timing: CacheTiming,
    /// The GitHub event subscriptions that wake the refreshes.
    hub: Hub,
    entries: Mutex<HashMap<CacheKey, Arc<Entry>>>,
}

impl ItemCache {
    /// Check the few suggested issues against the latest board without starting a read.
    pub(crate) fn retain_ready(&self, key: &CacheKey, picks: &mut Suggested) {
        let Some(entry) = guard(&self.entries).get(key).cloned() else {
            return;
        };
        let state = guard(&entry.state);
        picks.retain(|repo, number| {
            let repo = repo.unwrap_or(&key.repo);
            let item = state.items.iter().find(|i| {
                i.kind == "issue"
                    && i.number == Some(number)
                    && i.repo
                        .as_deref()
                        .unwrap_or(&key.repo)
                        .eq_ignore_ascii_case(repo)
            });
            item.map_or(!state.loaded, |i| i.ready_to_plan(state.board.is_some()))
        });
    }

    /// One whose refreshes the agent's GitHub event subscriptions wake (see
    /// [`crate::github_events::hub`]).
    pub fn new(timing: CacheTiming) -> Self {
        Self::with_hub(timing, crate::github_events::hub().clone())
    }

    /// One whose refreshes `hub`'s subscriptions wake.
    pub fn with_hub(timing: CacheTiming, hub: Hub) -> Self {
        ItemCache {
            timing,
            hub,
            entries: Mutex::new(HashMap::new()),
        }
    }

    /// The items `key` names, as last read, at once. A first load (or one that failed)
    /// starts, reading with the tracker `connect` opens, and the answer waits for its
    /// first page at most [`CacheTiming::first_page`]; items read before are refreshed in
    /// the background when `refresh` asks or they are older than their refresh interval
    /// (see [`CacheTiming::every`]), and the answer doesn't wait. Fails only when the first
    /// load read nothing and failed.
    pub async fn items(
        &self,
        key: CacheKey,
        connect: Connect,
        refresh: bool,
    ) -> Result<CachedItems> {
        let entry = guard(&self.entries)
            .entry(key.clone())
            .or_insert_with(|| {
                let hub = self.hub.clone();
                Arc::new(Entry::new(key, self.timing, connect.clone(), hub))
            })
            .clone();
        *guard(&entry.connect) = connect;
        let mut seen = entry.version.subscribe();
        let every = entry.every();
        let start = {
            let mut s = guard(&entry.state);
            s.asked = Instant::now();
            let old = s.refreshed.is_none_or(|at| at.elapsed() >= every);
            !s.running && (!s.loaded || refresh || old)
        };
        if start {
            Entry::kick(&entry, Duration::ZERO);
        }
        Entry::keep_timer(&entry);
        let until = Instant::now() + self.timing.first_page;
        loop {
            {
                let s = guard(&entry.state);
                if s.loaded || !s.items.is_empty() || !s.running {
                    break;
                }
            }
            match tokio::time::timeout_at(until, seen.changed()).await {
                Ok(Ok(())) => {}
                _ => break,
            }
        }
        let s = guard(&entry.state);
        if !s.loaded
            && s.items.is_empty()
            && !s.running
            && let Some(e) = &s.error
        {
            bail!("{e}");
        }
        Ok(s.answer())
    }

    /// Refreshes, in the background, the items asked for lately that a change made with
    /// `config` may have changed (see [`CacheKey`]), [`CacheTiming::after_change`] from
    /// now; a refresh in progress reads again when it is done.
    pub fn changed(&self, config: &TrackerConfig) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let entries: Vec<Arc<Entry>> = guard(&self.entries)
            .values()
            .filter(|e| e.key.about(config))
            .cloned()
            .collect();
        for entry in entries {
            let asked = guard(&entry.state).asked.elapsed() < self.timing.idle;
            if asked {
                Entry::kick(&entry, self.timing.after_change);
            }
        }
    }
}

/// The items of one [`CacheKey`], and how reading them goes.
struct Entry {
    key: CacheKey,
    timing: CacheTiming,
    hub: Hub,
    connect: Mutex<Connect>,
    state: Mutex<State>,
    /// Counts the changes to `state`, for answers waiting for a first page.
    version: watch::Sender<u64>,
}

struct State {
    items: Vec<Item>,
    notes: Vec<String>,
    board: Option<BoardLink>,
    /// When the last complete read started.
    read_at: Option<DateTime<Utc>>,
    /// When the first load started.
    loading_since: Option<DateTime<Utc>>,
    /// Whether the first load read every page.
    loaded: bool,
    /// A read is waiting to start or reading.
    running: bool,
    /// The items changed during the read: it reads again when it is done.
    again: bool,
    error: Option<String>,
    /// When the last read of every item, and the last read, ended.
    full_at: Option<Instant>,
    refreshed: Option<Instant>,
    /// When the items were last asked for.
    asked: Instant,
    /// Whether the timer refreshing them runs.
    timer: bool,
}

impl State {
    fn answer(&self) -> CachedItems {
        CachedItems {
            items: self.items.clone(),
            notes: self.notes.clone(),
            board: self.board.clone(),
            read_at: self
                .read_at
                .or(self.loading_since)
                .map(|t| t.to_rfc3339_opts(SecondsFormat::Secs, true)),
            more: !self.loaded && self.running,
            refreshing: self.loaded && self.running,
            refresh_error: self.error.clone(),
        }
    }
}

impl Entry {
    fn new(key: CacheKey, timing: CacheTiming, connect: Connect, hub: Hub) -> Self {
        Entry {
            key,
            timing,
            hub,
            connect: Mutex::new(connect),
            state: Mutex::new(State {
                items: Vec::new(),
                notes: Vec::new(),
                board: None,
                read_at: None,
                loading_since: None,
                loaded: false,
                running: false,
                again: false,
                error: None,
                full_at: None,
                refreshed: None,
                asked: Instant::now(),
                timer: false,
            }),
            version: watch::Sender::new(0),
        }
    }

    fn bump(&self) {
        self.version.send_modify(|v| *v += 1);
    }

    /// Starts a read after `delay`, in the background; if one is waiting or reading, it
    /// reads again when it is done.
    fn kick(entry: &Arc<Entry>, delay: Duration) {
        {
            let mut s = guard(&entry.state);
            if s.running {
                s.again = true;
                return;
            }
            s.running = true;
        }
        entry.bump();
        let entry = entry.clone();
        tokio::spawn(async move {
            let mut stopped = Stopped(Some(entry.clone()));
            tokio::time::sleep(delay).await;
            entry.run().await;
            stopped.0 = None;
        });
    }

    /// How often the items are refreshed: [`CacheTiming::every`] while their repository's
    /// GitHub event subscription is down, else as [`crate::github_events::look_interval`]
    /// says. Those of a board keep [`CacheTiming::every`]: its cards may be other
    /// repositories' issues, and moving one sends no event of their repository.
    fn every(&self) -> Duration {
        let repo = self.key.events_repo();
        if self.key.project.is_none() && self.hub.listening(&repo) {
            crate::github_events::look_interval(true, &format!("tracker-items:{repo}"))
        } else {
            self.timing.every
        }
    }

    /// Starts the timer that refreshes the items, unless it runs: soon after an issue of their
    /// repository changes, as its GitHub event subscription hears, else every [`Entry::every`].
    /// Once the subscription connects again, the next refresh reads every item. The timer
    /// stops once they weren't asked for in [`CacheTiming::idle`].
    fn keep_timer(entry: &Arc<Entry>) {
        {
            let mut s = guard(&entry.state);
            if s.timer {
                return;
            }
            s.timer = true;
        }
        let mut sub =
            (entry.hub.hold(&entry.key.events_repo())).subscribe(&["issues"], Subject::Repository);
        let entry = Arc::downgrade(entry);
        tokio::spawn(async move {
            loop {
                let Some(every) = entry.upgrade().map(|e| e.every()) else {
                    return;
                };
                let woken = tokio::select! {
                    () = tokio::time::sleep(every) => false,
                    () = sub.woken() => true,
                };
                let Some(entry) = entry.upgrade() else {
                    return;
                };
                {
                    // Only that it was woken matters: what it heard is let go, so its queue
                    // doesn't fill and report a reconnect that didn't happen.
                    let _ = sub.heard();
                    let mut s = guard(&entry.state);
                    if s.asked.elapsed() >= entry.timing.idle {
                        s.timer = false;
                        return;
                    }
                    if sub.reconnected() {
                        s.full_at = None;
                    }
                }
                let delay = if woken {
                    entry.timing.after_change
                } else {
                    Duration::ZERO
                };
                Entry::kick(&entry, delay);
            }
        });
    }

    /// Reads the items: every page the first time, else those changed since the last
    /// read (every one now and then), and again while they changed during the read.
    async fn run(self: Arc<Self>) {
        loop {
            let started = Utc::now();
            let (loaded, since, full) = {
                let mut s = guard(&self.state);
                s.again = false;
                let full = s
                    .full_at
                    .is_none_or(|at| at.elapsed() >= self.timing.full_every);
                (s.loaded, s.read_at, full)
            };
            let outcome = async {
                let connect = guard(&self.connect).clone();
                let tracker = connect().await?.context("this agent has no tracker")?;
                guard(&self.state).board = tracker.board.as_ref().map(|b| BoardLink {
                    title: b.title.clone(),
                    url: b.url.clone(),
                });
                match since {
                    Some(since) if loaded && !full => {
                        self.read_since(&tracker, since, started).await
                    }
                    _ => self.read_all(&tracker, started, !loaded).await,
                }
            }
            .await;
            let again = {
                let mut s = guard(&self.state);
                s.error = outcome.err().map(|e| format!("{e:#}"));
                s.refreshed = Some(Instant::now());
                if !s.again {
                    s.running = false;
                }
                s.again
            };
            self.bump();
            if !again {
                return;
            }
            tokio::time::sleep(self.timing.after_change).await;
        }
    }

    /// Reads every item; on a first load (`first`) each page joins the items as it
    /// arrives, else they change once all are read.
    async fn read_all(&self, tracker: &Tracker, started: DateTime<Utc>, first: bool) -> Result<()> {
        if first {
            guard(&self.state).loading_since = Some(started);
        }
        let (items, notes) = self.read_pages(tracker, self.key.read(), first).await?;
        let mut s = guard(&self.state);
        s.items = items;
        fill_statuses(&mut s.items, &self.key.repo);
        s.notes = notes;
        s.loaded = true;
        s.read_at = Some(started);
        s.full_at = Some(Instant::now());
        Ok(())
    }

    /// Reads the items changed since `since`, and the sub-issue trees they are in, into
    /// those read before.
    async fn read_since(
        &self,
        tracker: &Tracker,
        since: DateTime<Utc>,
        started: DateTime<Utc>,
    ) -> Result<()> {
        let open_only = self.key.state == Some(ItemState::Open);
        let mut read = self.key.read();
        read.since = Some(since - TimeDelta::seconds(SINCE_MARGIN_SECS));
        // The open ones closed since then, to take them out.
        if open_only {
            read.state = Some(ItemState::All);
        }
        let (changed, notes) = self.read_pages(tracker, read, false).await?;
        {
            let mut s = guard(&self.state);
            let (gone, kept): (Vec<Item>, Vec<Item>) =
                changed.iter().cloned().partition(|i| open_only && !i.open);
            let gone: HashSet<String> = gone.iter().map(item_key).collect();
            s.items.retain(|i| !gone.contains(&item_key(i)));
            merge(&mut s.items, kept);
            add_notes(&mut s.notes, notes);
        }
        let notes = self.read_trees(tracker, &changed).await;
        let mut s = guard(&self.state);
        fill_statuses(&mut s.items, &self.key.repo);
        add_notes(&mut s.notes, notes);
        s.read_at = Some(started);
        Ok(())
    }

    /// Reads `read`'s pages, from its first: their items and notes. When `show`, each
    /// page's items join the items kept as it arrives.
    async fn read_pages(
        &self,
        tracker: &Tracker,
        mut read: ItemsRead,
        show: bool,
    ) -> Result<(Vec<Item>, Vec<String>)> {
        let (mut items, mut notes) = (Vec::new(), Vec::new());
        for _ in 0..MAX_PAGES {
            let page = tracker.read_items(&read).await?;
            add_notes(&mut notes, page.notes);
            if show {
                {
                    let mut s = guard(&self.state);
                    merge(&mut s.items, page.items.clone());
                    fill_statuses(&mut s.items, &self.key.repo);
                    s.notes.clone_from(&notes);
                }
                self.bump();
            }
            merge(&mut items, page.items);
            match page.next {
                Some(next) => read.after = Some(next),
                None => return Ok((items, notes)),
            }
        }
        notes.push(format!(
            "Only the first {MAX_PAGES} pages of items were read"
        ));
        Ok((items, notes))
    }

    /// Reads again the sub-issue trees of the items kept that hold an issue in `changed`
    /// (or are its parent), but for those in it: the notes on what it couldn't read.
    async fn read_trees(&self, tracker: &Tracker, changed: &[Item]) -> Vec<String> {
        let repo = &self.key.repo;
        let fresh: HashSet<(String, u64)> = changed
            .iter()
            .filter_map(|i| Some(issue_key(i.repo.as_deref(), i.number?, repo)))
            .collect();
        let parents: HashSet<(String, u64)> = changed
            .iter()
            .filter_map(|i| Some(issue_key(i.repo.as_deref(), i.parent?, repo)))
            .collect();
        let wanted: Vec<((String, u64), String)> = guard(&self.state)
            .items
            .iter()
            .filter(|i| i.kind == "issue")
            .filter_map(|i| {
                let key = issue_key(i.repo.as_deref(), i.number?, repo);
                let holds = parents.contains(&key) || holds_any(&i.children, &fresh, repo);
                (holds && !fresh.contains(&key)).then_some((key, i.id.clone()?))
            })
            .take(MAX_TREES)
            .collect();
        let mut notes = Vec::new();
        for (key, id) in wanted {
            let mut tree = match tracker.sub_issue_tree(&id, self.key.closed).await {
                Ok(tree) => tree,
                Err(e) => {
                    notes.push(format!("Couldn't read the sub-issues of #{}: {e:#}", key.1));
                    continue;
                }
            };
            cut(&mut tree.children, 1, self.key.depth);
            add_notes(&mut notes, tree.notes);
            let mut s = guard(&self.state);
            let item = s.items.iter_mut().find(|i| {
                i.number
                    .is_some_and(|n| issue_key(i.repo.as_deref(), n, repo) == key)
            });
            if let Some(item) = item {
                let closed = tree.children.iter().filter(|c| c.state == "closed").count();
                let closed = closed as u64 + tree.more_closed;
                let total = tree.children.len() as u64 + tree.more_children;
                item.sub_issues = (total > 0).then_some((closed, total));
                item.children = tree.children;
                item.more_children = tree.more_children;
                item.more_closed = tree.more_closed;
            }
        }
        notes
    }
}

/// Ends the read of an entry whose task stopped before it was done (it panicked, or its
/// runtime ended), so the items aren't said to be read for ever and later reads start.
struct Stopped(Option<Arc<Entry>>);

impl Drop for Stopped {
    fn drop(&mut self) {
        let Some(entry) = self.0.take() else {
            return;
        };
        {
            let mut s = guard(&entry.state);
            s.running = false;
            s.again = false;
            s.error = Some(STOPPED.to_owned());
        }
        entry.bump();
    }
}

/// What a read that stopped before it was done says.
const STOPPED: &str = "The read of the board's items stopped before it was done";

fn guard<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What an item is known by among the items kept: its repository and number, else its
/// GitHub id, else (a draft) its title.
fn item_key(item: &Item) -> String {
    match (item.number, &item.id) {
        (Some(n), _) => format!(
            "{}#{n}",
            item.repo
                .as_deref()
                .unwrap_or_default()
                .to_ascii_lowercase()
        ),
        (None, Some(id)) => id.clone(),
        (None, None) => format!("draft:{}", item.title),
    }
}

/// An issue's repository (`repo`, the tracker's, if it names none) and number, as a key.
fn issue_key(other: Option<&str>, number: u64, repo: &str) -> (String, u64) {
    (other.unwrap_or(repo).to_ascii_lowercase(), number)
}

/// `items` with `new` in them: each in the place of the one it is, else after them.
fn merge(items: &mut Vec<Item>, new: Vec<Item>) {
    let mut at: HashMap<String, usize> = items
        .iter()
        .enumerate()
        .map(|(i, item)| (item_key(item), i))
        .collect();
    for item in new {
        let key = item_key(&item);
        match at.get(&key) {
            Some(&i) => items[i] = item,
            None => {
                at.insert(key, items.len());
                items.push(item);
            }
        }
    }
}

fn add_notes(notes: &mut Vec<String>, new: Vec<String>) {
    for note in new {
        if !notes.contains(&note) {
            notes.push(note);
        }
    }
}

/// Gives the sub-issues of `items` the status their own item has on the board.
fn fill_statuses(items: &mut [Item], repo: &str) {
    fn fill(subs: &mut [SubIssue], statuses: &HashMap<(String, u64), String>, repo: &str) {
        for sub in subs {
            if let Some(status) = statuses.get(&issue_key(sub.repo.as_deref(), sub.number, repo)) {
                sub.status = Some(status.clone());
            }
            fill(&mut sub.children, statuses, repo);
        }
    }
    let statuses: HashMap<(String, u64), String> = items
        .iter()
        .filter_map(|i| {
            Some((
                issue_key(i.repo.as_deref(), i.number?, repo),
                i.status.clone()?,
            ))
        })
        .collect();
    for item in items {
        fill(&mut item.children, &statuses, repo);
    }
}

/// Whether `subs` or theirs hold one of the issues `keys`.
fn holds_any(subs: &[SubIssue], keys: &HashSet<(String, u64)>, repo: &str) -> bool {
    subs.iter().any(|s| {
        keys.contains(&issue_key(s.repo.as_deref(), s.number, repo))
            || holds_any(&s.children, keys, repo)
    })
}

/// Leaves out the sub-issues of `subs` (at `level` under an item) below level `depth`,
/// counting them as an item read `depth` levels deep does.
fn cut(subs: &mut [SubIssue], level: usize, depth: usize) {
    for sub in subs {
        if level < depth {
            cut(&mut sub.children, level + 1, depth);
            continue;
        }
        let total = sub.children.len() as u64 + sub.more_children;
        let closed =
            sub.children.iter().filter(|c| c.state == "closed").count() as u64 + sub.more_closed;
        sub.children.clear();
        sub.more_children = total;
        sub.more_closed = if closed >= total { total } else { 0 };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::testing::{Fake, config};
    use tokio::sync::Notify;

    /// An issue of acme/app, on the board (with a status) or not.
    #[derive(Clone)]
    struct Card {
        number: u64,
        title: String,
        open: bool,
        updated: String,
        status: Option<&'static str>,
        parent: Option<u64>,
        pull_state: Option<&'static str>,
    }

    /// An open issue, last changed long ago.
    fn card(number: u64, status: Option<&'static str>, parent: Option<u64>) -> Card {
        Card {
            number,
            title: format!("Issue {number}"),
            open: true,
            updated: "2026-01-01T00:00:00Z".into(),
            status,
            parent,
            pull_state: None,
        }
    }

    /// GitHub with a board of `cards`, one item a page, that filters its items as GitHub
    /// does (`is:open`, `-is:open`, `updated:>=day`), reads sub-issues and closes issues.
    /// The pages from the `hold_from`th on wait for `release`, saying so with `held`.
    #[derive(Default)]
    struct Board {
        cards: Mutex<Vec<Card>>,
        /// Each query asked: its name and text.
        asked: Mutex<Vec<(String, String)>>,
        hold_from: Mutex<Option<usize>>,
        held: Notify,
        release: Notify,
    }

    impl Board {
        fn issue(&self, c: &Card) -> Value {
            let cards = guard(&self.cards);
            let subs: Vec<&Card> = cards
                .iter()
                .filter(|s| s.parent == Some(c.number))
                .collect();
            let closed = subs.iter().filter(|s| !s.open).count();
            json!({ "__typename": "Issue", "id": format!("I-{}", c.number), "number": c.number,
                "title": c.title, "body": "", "updatedAt": c.updated,
                "url": format!("https://github.com/acme/app/issues/{}", c.number),
                "state": if c.open { "OPEN" } else { "CLOSED" },
                "repository": { "nameWithOwner": "acme/app" },
                "parent": c.parent.map(|p| json!({ "number": p })),
                "closedByPullRequestsReferences": { "nodes": c.pull_state.map(|state|
                    vec![json!({"number": 30, "state": state})]).unwrap_or_default() },
                "subIssuesSummary": { "total": subs.len(), "completed": closed } })
        }

        /// The queries asked since the `from`th: their names and texts.
        fn asked_from(&self, from: usize) -> Vec<(String, String)> {
            guard(&self.asked)[from..].to_vec()
        }

        /// Changes issue `number` now.
        fn change(&self, number: u64, change: impl FnOnce(&mut Card)) {
            let mut cards = guard(&self.cards);
            let card = cards.iter_mut().find(|c| c.number == number).unwrap();
            change(card);
            card.updated = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        }
    }

    /// Whether `c` passes GitHub's filter `filter` of a board's items.
    fn passes(c: &Card, filter: &str) -> bool {
        filter.split_whitespace().all(|part| match part {
            "is:open" => c.open,
            "-is:open" => !c.open,
            _ => match part.strip_prefix("updated:>=") {
                Some(day) => c.updated[..10] >= *day,
                None => panic!("unexpected filter {part}"),
            },
        })
    }

    #[async_trait]
    impl Api for Board {
        async fn graphql(&self, query: &str, variables: Value) -> Result<Reply> {
            let name = query
                .split(['(', '{'])
                .next()
                .unwrap()
                .split_whitespace()
                .nth(1)
                .unwrap_or_default()
                .to_owned();
            guard(&self.asked).push((name.clone(), query.to_owned()));
            let data = match name.as_str() {
                "Repo" | "Board" | "AgentField" => {
                    return Fake::default().graphql(query, variables).await;
                }
                "Items" => {
                    let index: usize = variables["after"]
                        .as_str()
                        .map_or(0, |after| after.parse().unwrap());
                    let hold = guard(&self.hold_from).is_some_and(|from| index >= from);
                    if hold {
                        self.held.notify_one();
                        self.release.notified().await;
                    }
                    let filter = query
                        .split("query: \"")
                        .nth(1)
                        .and_then(|f| f.split('"').next())
                        .unwrap_or_default();
                    let cards: Vec<Card> = guard(&self.cards)
                        .iter()
                        .filter(|c| c.status.is_some() && passes(c, filter))
                        .cloned()
                        .collect();
                    let nodes: Vec<Value> = cards
                        .get(index)
                        .map(|c| {
                            json!({ "isArchived": false, "updatedAt": c.updated,
                                "status": { "name": c.status }, "agent": null,
                                "content": self.issue(c) })
                        })
                        .into_iter()
                        .collect();
                    json!({ "node": { "items": { "nodes": nodes, "pageInfo": {
                        "hasNextPage": index + 1 < cards.len(),
                        "endCursor": (index + 1).to_string() } } } })
                }
                "SubIssues" => {
                    let nodes: Vec<Value> = variables["ids"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|id| {
                            let id = id.as_str().unwrap();
                            let number: u64 = id.trim_start_matches("I-").parse().unwrap();
                            let subs: Vec<Card> = guard(&self.cards)
                                .iter()
                                .filter(|c| c.parent == Some(number))
                                .cloned()
                                .collect();
                            let subs: Vec<Value> = subs.iter().map(|c| self.issue(c)).collect();
                            json!({ "id": id, "subIssues": { "totalCount": subs.len(),
                                "pageInfo": { "hasNextPage": false, "endCursor": null },
                                "nodes": subs } })
                        })
                        .collect();
                    json!({ "nodes": nodes })
                }
                _ if query.contains("closeIssue(") => {
                    let id = variables["m0"]["issueId"].as_str().unwrap();
                    let number = id.trim_start_matches("I-").parse().unwrap();
                    self.change(number, |c| c.open = false);
                    json!({ "m0": { "clientMutationId": null } })
                }
                other => panic!("unexpected query {other}"),
            };
            Ok(Reply::from_value(json!({ "data": data })))
        }
    }

    /// Epic #1 on the board as Todo, with #2 under it (In progress), and #3 (Todo).
    fn epic() -> Vec<Card> {
        vec![
            card(1, Some("Todo"), None),
            card(2, Some("In progress"), Some(1)),
            card(3, Some("Todo"), None),
        ]
    }

    /// GitHub with a board of `cards`, the tracker on it and what opens it for the cache.
    async fn board(cards: Vec<Card>) -> (Arc<Board>, Tracker, Connect) {
        let api = Arc::new(Board {
            cards: Mutex::new(cards),
            ..Board::default()
        });
        let tracker = Tracker::connect(api.clone(), config()).await.unwrap();
        let opened = tracker.clone();
        let connect: Connect = Arc::new(move || {
            let tracker = opened.clone();
            Box::pin(async move { Ok(Some(tracker)) })
        });
        (api, tracker, connect)
    }

    impl ItemCache {
        /// Warm the real Suggest next read with a fake GitHub board. Each test uses its
        /// own project because the cache is shared by all the test servers.
        pub(crate) async fn suggestion_board(&self, profile: &Profile, project: u64, busy: bool) {
            let mut cards: Vec<_> = (1..=4).map(|n| card(n, Some("Ready"), None)).collect();
            cards[0].pull_state = Some(if busy { "OPEN" } else { "CLOSED" });
            cards[3].pull_state = Some("OPEN");
            let (_, tracker, connect) = board(cards).await;
            let mut config = tracker.config;
            config.project.as_mut().unwrap().number = project;
            config.save(&Slot::Main.path(profile)).unwrap();
            let read = ItemsRead {
                state: Some(ItemState::Open),
                closed: false,
                depth: 1,
                ..Default::default()
            };
            let key = CacheKey::new(&profile.name, &config, &read);
            let entry = Arc::new(Entry::new(
                key.clone(),
                self.timing,
                connect,
                self.hub.clone(),
            ));
            entry.clone().run().await;
            assert!(guard(&entry.state).loaded);
            guard(&self.entries).insert(key, entry);
        }
    }

    /// The open items, with their sub-issues, of `profile`'s tracker.
    fn open_items(profile: &str) -> CacheKey {
        let read = ItemsRead {
            state: Some(ItemState::Open),
            ..ItemsRead::default()
        };
        CacheKey::new(profile, &config(), &read)
    }

    /// A cache that refreshes only when asked, or after a change, with its own GitHub event
    /// subscriptions.
    fn cache() -> ItemCache {
        cache_with(Hub::default())
    }

    /// A cache that refreshes only when asked, or after a change or a GitHub event `hub`
    /// publishes.
    fn cache_with(hub: Hub) -> ItemCache {
        let hour = Duration::from_secs(3600);
        let timing = CacheTiming {
            every: hour,
            full_every: hour,
            idle: hour,
            first_page: Duration::from_secs(10),
            after_change: Duration::ZERO,
        };
        ItemCache::with_hub(timing, hub)
    }

    /// The items `key` names once no read of them is going on.
    async fn settled(cache: &ItemCache, key: &CacheKey, connect: &Connect) -> CachedItems {
        for _ in 0..500 {
            let kept = cache
                .items(key.clone(), connect.clone(), false)
                .await
                .unwrap();
            if !kept.more && !kept.refreshing {
                return kept;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the items were still being read");
    }

    /// The items `key` names, answered within a second.
    async fn at_once(cache: &ItemCache, key: &CacheKey, connect: &Connect) -> CachedItems {
        tokio::time::timeout(
            Duration::from_secs(1),
            cache.items(key.clone(), connect.clone(), false),
        )
        .await
        .expect("the answer waited")
        .unwrap()
    }

    fn numbers(kept: &CachedItems) -> Vec<u64> {
        kept.items.iter().filter_map(|i| i.number).collect()
    }

    #[tokio::test]
    async fn a_second_open_of_board_items_answers_from_the_cache_without_asking_github() {
        let (api, _, connect) = board(epic()).await;
        let (cache, key) = (cache(), open_items("alice"));
        let first = settled(&cache, &key, &connect).await;
        assert_eq!(numbers(&first), [1, 2, 3]);
        // A sub-issue gets its status from its own item, though another page read it.
        assert_eq!(
            first.items[0].children[0].status.as_deref(),
            Some("In progress")
        );
        assert_eq!(first.board.as_ref().unwrap().title, "Tracker");
        let read_at = first.read_at.clone().expect("it says when it read them");
        assert!(DateTime::parse_from_rfc3339(&read_at).is_ok(), "{read_at}");

        let asked = guard(&api.asked).len();
        let second = at_once(&cache, &key, &connect).await;
        assert_eq!(second, first);
        tokio::task::yield_now().await;
        assert!(
            api.asked_from(asked).is_empty(),
            "{:?}",
            api.asked_from(asked)
        );
    }

    #[tokio::test]
    async fn a_refresh_after_an_issue_changes_brings_the_change() {
        let (api, tracker, connect) = board(epic()).await;
        // The cache the server answers from, which Proofkin's changes refresh.
        let cache = item_cache();
        let key = open_items("a-refresh-after-an-issue-changes");
        let first = settled(cache, &key, &connect).await;
        assert_eq!(numbers(&first), [1, 2, 3]);
        let asked = guard(&api.asked).len();

        // Someone retitles #3, then Proofkin closes #2.
        api.change(3, |c| c.title = "Renamed".into());
        let close = op(
            "closeIssue",
            "CloseIssueInput",
            json!({ "issueId": "I-2", "stateReason": "COMPLETED" }),
        );
        for r in tracker.run_ops("Settle", vec![close]).await {
            r.unwrap();
        }
        let now = settled(cache, &key, &connect).await;
        assert_eq!(numbers(&now), [1, 3]);
        assert_eq!(now.items[1].title, "Renamed");
        // #1's tree, read again because #2 is in it, shows #2 closed.
        let epic = &now.items[0];
        assert_eq!(epic.children[0].number, 2);
        assert_eq!(epic.children[0].state, "closed");
        assert_eq!(epic.sub_issues, Some((1, 1)));
        assert!(now.read_at >= first.read_at);

        // Only the items changed since the last read were read.
        let items: Vec<String> = api
            .asked_from(asked)
            .into_iter()
            .filter(|(name, _)| name == "Items")
            .map(|(_, query)| query)
            .collect();
        assert!(!items.is_empty());
        assert!(items.iter().all(|q| q.contains("updated:>=")), "{items:?}");
    }

    #[tokio::test]
    async fn an_answer_from_the_cache_does_not_wait_for_a_refresh_in_progress() {
        let (api, _, connect) = board(epic()).await;
        let (cache, key) = (cache(), open_items("alice"));
        let first = settled(&cache, &key, &connect).await;

        *guard(&api.hold_from) = Some(0);
        let asked = cache
            .items(key.clone(), connect.clone(), true)
            .await
            .unwrap();
        assert!(asked.refreshing);
        tokio::time::timeout(Duration::from_secs(5), api.held.notified())
            .await
            .expect("the refresh reads the board");
        let during = at_once(&cache, &key, &connect).await;
        assert!(during.refreshing);
        assert_eq!(during.items, first.items);
        assert_eq!(during.read_at, first.read_at);

        *guard(&api.hold_from) = None;
        api.release.notify_one();
        let after = settled(&cache, &key, &connect).await;
        assert!(!after.refreshing);
        assert_eq!(numbers(&after), [1, 2, 3]);
    }

    #[tokio::test]
    async fn a_read_that_stops_before_it_is_done_leaves_the_items_to_the_next_read() {
        let (api, _, connect) = board(epic()).await;
        let (cache, key) = (cache(), open_items("alice"));
        let first = settled(&cache, &key, &connect).await;

        // A refresh starts on a runtime that ends while it reads the board.
        *guard(&api.hold_from) = Some(0);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                runtime.block_on(async {
                    let asked = cache.items(key.clone(), connect.clone(), true).await;
                    assert!(asked.unwrap().refreshing);
                    api.held.notified().await;
                });
            });
        });
        *guard(&api.hold_from) = None;
        let stopped = settled(&cache, &key, &connect).await;
        assert_eq!(stopped.items, first.items);
        assert_eq!(stopped.refresh_error.as_deref(), Some(STOPPED));

        // The next refresh reads the board again.
        api.change(3, |c| c.title = "Renamed".into());
        cache
            .items(key.clone(), connect.clone(), true)
            .await
            .unwrap();
        let now = settled(&cache, &key, &connect).await;
        assert_eq!(now.items[2].title, "Renamed");
        assert_eq!(now.refresh_error, None);
    }

    #[tokio::test]
    async fn a_first_load_answers_with_items_before_the_last_page_is_read() {
        let (api, _, connect) = board(epic()).await;
        let (cache, key) = (cache(), open_items("alice"));
        *guard(&api.hold_from) = Some(1);
        let first = cache
            .items(key.clone(), connect.clone(), false)
            .await
            .unwrap();
        assert_eq!(numbers(&first), [1]);
        assert!(first.more, "it says more are coming");
        assert!(first.read_at.is_some());
        // Asked again while the next page is read: the same, at once.
        tokio::time::timeout(Duration::from_secs(5), api.held.notified())
            .await
            .expect("the first load reads the next page");
        let again = at_once(&cache, &key, &connect).await;
        assert_eq!(numbers(&again), [1]);
        assert!(again.more);

        *guard(&api.hold_from) = None;
        api.release.notify_one();
        let all = settled(&cache, &key, &connect).await;
        assert_eq!(numbers(&all), [1, 2, 3]);
        assert!(!all.more);
    }

    /// The `Items` queries asked since the `from`th, once one was (within 5 s).
    async fn items_asked(api: &Board, from: usize) -> Vec<String> {
        for _ in 0..500 {
            let items: Vec<String> = (api.asked_from(from).into_iter())
                .filter(|(name, _)| name == "Items")
                .map(|(_, query)| query)
                .collect();
            if !items.is_empty() {
                return items;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("no items were read");
    }

    /// #2522: an issue changed in the tracker's repository has its items refreshed at once,
    /// as its GitHub event subscription hears, with only what changed read; an event of
    /// another repository, or not about its issues, refreshes nothing. Each time the
    /// subscription connects every item is read again, and a board's refresh interval stays
    /// the cache's own (60 s by default) whether it is up or down.
    #[tokio::test]
    async fn an_issue_event_refreshes_the_board_items_and_a_reconnect_reads_them_all() {
        let hub = Hub::default();
        let (api, _, connect) = board(epic()).await;
        let (cache, key) = (cache_with(hub.clone()), open_items("alice"));
        settled(&cache, &key, &connect).await;
        let repo = "github.com/acme/app";
        let every = || guard(&cache.entries)[&key].every();
        assert_eq!(every(), Duration::from_secs(3600));
        assert!(!hub.listening(repo), "the hub has no forward in tests");

        // Events that aren't about the repository's issues read nothing.
        let asked = guard(&api.asked).len();
        let event = |repo: &str, event: &str| crate::github_events::GithubEvent {
            repo: repo.into(),
            event: event.into(),
            action: Some("edited".into()),
            issue: Some(3),
            ..Default::default()
        };
        assert_eq!(hub.publish(&event("github.com/acme/other", "issues")), 0);
        assert_eq!(hub.publish(&event(repo, "issue_comment")), 0);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            api.asked_from(asked).is_empty(),
            "{:?}",
            api.asked_from(asked)
        );

        // Someone retitles #3: the event has its change read, and only what changed.
        api.change(3, |c| c.title = "Renamed".into());
        assert_eq!(hub.publish(&event(repo, "issues")), 1);
        let items = items_asked(&api, asked).await;
        assert!(items.iter().all(|q| q.contains("updated:>=")), "{items:?}");
        let now = settled(&cache, &key, &connect).await;
        assert_eq!(now.items[2].title, "Renamed");

        // The subscription connects: every item is read again; a board's interval stays.
        let asked = guard(&api.asked).len();
        hub.connected(repo, 1);
        let items = items_asked(&api, asked).await;
        assert!(items.iter().all(|q| !q.contains("updated:>=")), "{items:?}");
        settled(&cache, &key, &connect).await;
        assert_eq!(every(), Duration::from_secs(3600));
        // It drops: the cache's own interval still.
        hub.looking(repo, crate::github_events::Why::NotStarted, None);
        assert_eq!(every(), Duration::from_secs(3600));
        assert_eq!(
            CacheTiming::default().every,
            crate::github_events::LOOK_DOWN
        );
    }

    /// #2522: a repository's items are refreshed every 5 to 10 minutes while its subscription
    /// is up, but a board's keep the cache's own interval: its cards may be other
    /// repositories' issues, and moving one sends no event of the repository.
    #[test]
    fn a_board_keeps_its_interval_while_its_repository_listens() {
        let hub = Hub::default();
        let repo = "github.com/acme/app";
        let _held = hub.hold(repo);
        hub.connected(repo, 1);
        let timing = CacheTiming {
            every: Duration::from_secs(3600),
            ..CacheTiming::default()
        };
        let connect: Connect = Arc::new(|| Box::pin(async { Ok(None) }));
        let entry = |config: &TrackerConfig| {
            let key = CacheKey::new("alice", config, &ItemsRead::default());
            Entry::new(key, timing, connect.clone(), hub.clone())
        };
        assert_eq!(entry(&config()).every(), Duration::from_secs(3600));
        let issues = TrackerConfig {
            project: None,
            ..config()
        };
        let up = entry(&issues).every();
        assert!(
            (crate::github_events::LOOK_UP_MIN..=crate::github_events::LOOK_UP_MAX).contains(&up),
            "{up:?}"
        );
    }

    /// #2522: the events the refresh timer hears are let go as it wakes, so however many come,
    /// one at a time, each reads only what changed: none counts as a reconnect.
    #[tokio::test]
    async fn many_issue_events_each_read_only_what_changed() {
        let hub = Hub::default();
        let (api, _, connect) = board(epic()).await;
        let (cache, key) = (cache_with(hub.clone()), open_items("alice"));
        settled(&cache, &key, &connect).await;
        let repo = "github.com/acme/app";
        let event = crate::github_events::GithubEvent {
            repo: repo.into(),
            event: "issues".into(),
            action: Some("edited".into()),
            issue: Some(3),
            ..Default::default()
        };
        for _ in 0..=crate::github_events::MAX_HEARD {
            let asked = guard(&api.asked).len();
            assert_eq!(hub.publish(&event), 1);
            let items = items_asked(&api, asked).await;
            assert!(items.iter().all(|q| q.contains("updated:>=")), "{items:?}");
            settled(&cache, &key, &connect).await;
        }
    }
}
