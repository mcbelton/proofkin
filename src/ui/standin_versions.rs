//! The stand-in's log, its queue and its digest, kept in step by their changes (#3181): each is
//! a collection (see [`super::versioned`]), `standin-log`, `standin-queue` and
//! `standin-digest`, with a version, `?since=<version>` answers of what changed, the version's
//! `ETag` and a `collection` event on `/api/events` when one changes.
//!
//! The log is a file every process of the profile writes (the agent's stand-in, `proofkin
//! standin` commands, the web UI), and what each entry shows depends on the time too (whether
//! it still waits, whether the log keeps it). So no writer records its changes: each answer, and
//! the watcher while a page is open, reads the collection and compares each item with what the
//! last read saw, and records the items added, changed and removed since. An answer is the
//! items of that read, at the version that recorded them.
//!
//! # The answers
//!
//! - `GET /api/standin/log`: items are the log's entries, newest first, by their `id`. With no
//!   `since`, the whole log as before, `{"log": [...], "since": null, "retention", "queue_days"}`,
//!   with the collection's `collection`, `version` and `full: true` beside it. With
//!   `?since=<version>`, the collection's answer (`added`, `changed`, `removed`, or `items` when
//!   `full`) with `retention` and `queue_days`; a change to either, such as a new retention
//!   period, gets the whole log. `?since=<time>` (a number and a unit, like `2d`) still asks for
//!   the questions of that time, answered whole, without a version.
//! - `GET /api/standin/queue`: items are the messages waiting for the owner, oldest first, by
//!   their `id`, and the reactions the stand-in suggested that wait, oldest first, by
//!   `reaction:<id>`, so one question can be both. With no `since`, `{"queue": [...],
//!   "reactions": [...]}` as before, with `collection`, `version` and `full: true`. With
//!   `?since=<version>`, the collection's answer for the queue (`added`, `changed`, `removed`
//!   of the queue's entries by ID, or `items` when `full`), and `reactions`: when `full`, the
//!   whole list; else `{"added", "changed", "removed"}` of the reactions, `removed` by their
//!   question's ID. The event names a reaction's item `reaction:<id>`.
//! - `GET /api/standin/digest`: one item, `digest`, the digest as before (`period`, `digest`,
//!   `last`, `daily`, `notices`, `shown`). With no `since`, its fields as before with
//!   `collection`, `version` and `full: true`. With `?since=<version>`, the collection's answer
//!   with the digest in `added`, `changed` or `items`. While the owner is away the digest runs
//!   to now: its end (`digest.to`, and `shown`, which says it) moving on is no change, so two
//!   answers of one version can differ in it; anything else is. `?since=<time>` still asks for
//!   the digest of that time, without a version. `?summary=1` omits `shown` and replaces the
//!   digest's lists with counts, including in deltas. It shares the details' version, but not
//!   their `ETag`.
//!
//! The log and the queue also answer in pages of row summaries, filtered and searched here,
//! with `limit`, `cursor`, `q` or a filter (#3182, see [`super::standin_pages`]).

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::{Value, json};

use super::pages::Page;
use super::standin::{digest_of, entry_of, queue_of, refused, suggested_of, summarize_digest};
use super::standin_pages::{Filters, List, open_questions, summary};
use super::versioned::{Change, Collection, Reading};
use super::{ApiError, AppState, Shared, internal};
use crate::profile::Profile;
use crate::standin::StandIn;
use crate::standin::log;

pub(super) const LOG: &str = "standin-log";
pub(super) const QUEUE: &str = "standin-queue";
pub(super) const DIGEST: &str = "standin-digest";
/// The prefix of a suggested reaction's item ID in the queue's collection.
const REACTION: &str = "reaction:";
/// The digest's one item ID.
const DIGEST_ID: &str = "digest";
/// How often the watcher looks whether the stand-in's files changed, while a page is open.
const LOOK_EVERY: Duration = Duration::from_secs(2);
/// How often the watcher reads the collections again though no file changed: what an entry
/// shows changes with the time too.
const READ_EVERY: Duration = Duration::from_secs(60);

/// The stand-in's three collections.
pub(super) struct Versions {
    log: Tracked,
    queue: Tracked,
    digest: Tracked,
}

impl Versions {
    /// The three collections, each keeping in folder `dir` the version its next start begins
    /// at (see [`Collection::kept_in`]).
    pub fn kept_in(dir: &Path, now: u64) -> Self {
        Self {
            log: Tracked::new(Collection::kept_in(LOG, dir, now)),
            queue: Tracked::new(Collection::kept_in(QUEUE, dir, now)),
            digest: Tracked::new(Collection::kept_in(DIGEST, dir, now)),
        }
    }
}

/// A collection and what its last read saw.
struct Tracked {
    collection: Collection,
    seen: Mutex<Option<Seen>>,
}

/// Each item's key by ID, and the key of the answer's other fields.
struct Seen {
    items: HashMap<String, u64>,
    extras: u64,
}

/// A collection's items as read now, in its order, each with its ID and the key that tells
/// whether it changed; and the answer's other fields.
pub(super) struct Snapshot {
    items: Vec<(String, Value)>,
    keys: Vec<u64>,
    extras: Value,
}

impl Snapshot {
    fn new(items: Vec<(String, Value)>, extras: Value) -> Self {
        let keys = items.iter().map(|(_, item)| key(item)).collect();
        Self {
            items,
            keys,
            extras,
        }
    }
}

/// Whether `value` changed: its key (a hash of its JSON), which a row's summary carries as its
/// revision too.
pub(super) fn key(value: &Value) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.to_string().hash(&mut hasher);
    hasher.finish()
}

impl Tracked {
    fn new(collection: Collection) -> Self {
        Self {
            collection,
            seen: Mutex::new(None),
        }
    }

    /// Reads the collection with `read`, records what changed since the last read, and gives
    /// what a request for the changes since `since` answers, the items read, and the event to
    /// send, if anything changed. The read, the record and the answer's version go together.
    fn read(
        &self,
        since: Option<u64>,
        read: impl FnOnce() -> Result<Snapshot, ApiError>,
    ) -> Result<(Reading, Snapshot, Option<Value>), ApiError> {
        let mut seen = self.seen.lock().unwrap();
        let now = read()?;
        let event = self.note(&mut seen, &now);
        Ok((self.collection.reading(since), now, event))
    }

    /// Records how `now` differs from what the last read saw; the event to send, if it does.
    /// The first read has nothing to compare with: no answer was made before it.
    fn note(&self, seen: &mut Option<Seen>, now: &Snapshot) -> Option<Value> {
        let items: HashMap<String, u64> = now
            .items
            .iter()
            .map(|(id, _)| id.clone())
            .zip(now.keys.iter().copied())
            .collect();
        let before = seen.replace(Seen {
            items,
            extras: key(&now.extras),
        })?;
        let after = seen.as_ref()?;
        if before.extras != after.extras {
            return Some(self.collection.replaced());
        }
        let mut changes: Vec<(String, Change)> = Vec::new();
        let mut listed = HashSet::new();
        for ((id, _), key) in now.items.iter().zip(&now.keys) {
            if !listed.insert(id) {
                continue;
            }
            match before.items.get(id) {
                None => changes.push((id.clone(), Change::Added)),
                Some(old) if old != key => changes.push((id.clone(), Change::Changed)),
                Some(_) => {}
            }
        }
        let mut removed: Vec<&String> = before
            .items
            .keys()
            .filter(|id| !after.items.contains_key(*id))
            .collect();
        removed.sort();
        changes.extend(removed.into_iter().map(|id| (id.clone(), Change::Removed)));
        self.collection.record(changes)
    }
}

/// What a stand-in endpoint's `since` asks for.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Asked {
    /// The collection's changes since a version, or the whole of it (`None`).
    Version(Option<u64>),
    /// The questions of the last this many seconds, as before.
    Within(u64),
}

/// What `since` asks for: nothing, a collection's version (a whole number), or a time (a
/// number and a unit, like `2d`), refused naming the field `since`.
pub(super) fn asked(since: Option<&String>) -> Result<Asked, ApiError> {
    let text = since.map_or("", |text| text.trim());
    if text.is_empty() {
        return Ok(Asked::Version(None));
    }
    if text.bytes().all(|b| b.is_ascii_digit()) {
        return text.parse().map(|v| Asked::Version(Some(v))).map_err(|_| {
            refused(
                "since",
                "since is a collection's version, a whole number, or a time like 2d",
            )
        });
    }
    log::parse_since(text)
        .map(Asked::Within)
        .map_err(|e| refused("since", e))
}

/// The answer of a collection's endpoint: reads it, sends the event of what changed since the
/// last read, and answers `304` when `headers` name the version and the query's shape as
/// `tag` sets it, else `shape`'s body.
fn answer(
    s: &Shared,
    tracked: &Tracked,
    since: Option<u64>,
    tag: impl FnOnce(&mut Reading),
    headers: &HeaderMap,
    read: impl FnOnce() -> Result<Snapshot, ApiError>,
    shape: impl FnOnce(&Reading, Snapshot) -> Value,
) -> Result<Response, ApiError> {
    let (mut reading, now, event) = tracked.read(since, read)?;
    if let Some(event) = event {
        s.send(event);
    }
    tag(&mut reading);
    if let Some(res) = reading.not_modified(headers) {
        return Ok(res);
    }
    let body = shape(&reading, now);
    Ok(reading.respond(body))
}

/// Moves `body`'s field `from` to `to`.
fn rename(body: &mut Value, from: &str, to: &str) {
    if let Some(fields) = body.as_object_mut()
        && let Some(value) = fields.remove(from)
    {
        fields.insert(to.to_owned(), value);
    }
}

/// Adds `extra`'s fields to `body`.
fn merge(body: &mut Value, extra: Value) {
    if let (Some(fields), Value::Object(extra)) = (body.as_object_mut(), extra) {
        fields.extend(extra);
    }
}

/// `GET /api/standin/log` for the changes since `since`, or the whole log (see the module's
/// doc).
pub(super) fn log(
    s: &Shared,
    profile: &Profile,
    since: Option<u64>,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let read = || log_now(profile, s.clock.secs());
    answer(
        s,
        &s.standin_versions.log,
        since,
        |_| {},
        headers,
        read,
        |reading, now| {
            let mut body = reading.body(now.items);
            if since.is_none() {
                rename(&mut body, "items", "log");
            }
            merge(&mut body, now.extras);
            body
        },
    )
}

/// `GET /api/standin/log` paged: the page `page` of the entries `filters` keep, as row
/// summaries, or their changes since `since` (see [`super::standin_pages`]), with the
/// retention period and how long a taken message waits.
pub(super) fn log_page(
    s: &Shared,
    profile: &Profile,
    since: Option<u64>,
    (page, filters): (&Page, &Filters),
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let read = || log_now(profile, s.clock.secs());
    answer(
        s,
        &s.standin_versions.log,
        since,
        |reading| page.shape(reading),
        headers,
        read,
        |reading, now| {
            let kept = filters.kept(page, now.items);
            let mut body = page.body(reading, kept, |entry| summary(&entry));
            merge(&mut body, now.extras);
            body
        },
    )
}

/// `GET /api/standin/queue` paged: the page `page` of the list `filters` name, the waiting
/// messages or the suggested reactions, as row summaries, or its changes since `since` (see
/// [`super::standin_pages`]). The waiting messages' says how many of them, whatever the page's
/// filters and search, have questions for the owner still open (`with_questions`).
pub(super) fn queue_page(
    s: &Shared,
    profile: &Profile,
    since: Option<u64>,
    (page, filters): (&Page, &Filters),
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let read = || queue_now(profile, s.clock.secs());
    let reactions = filters.list == List::Reactions;
    answer(
        s,
        &s.standin_versions.queue,
        since,
        |reading| page.shape(reading),
        headers,
        read,
        |reading, now| {
            let items: Vec<_> = now
                .items
                .into_iter()
                .filter(|(id, _)| id.starts_with(REACTION) == reactions)
                .collect();
            let asking = items
                .iter()
                .filter(|(_, entry)| open_questions(entry) > 0)
                .count();
            let kept = filters.kept(page, items);
            let mut body = page.body(reading, kept, |entry| summary(&entry));
            // A delta's: the first page whole, when more changed than a page holds, has none.
            if body["full"] == false {
                body["removed"] = json!(own_removed(&body["removed"], reactions));
            }
            body["list"] = json!(if reactions { "reactions" } else { "waiting" });
            if !reactions {
                body["with_questions"] = json!(asking);
            }
            body
        },
    )
}

/// The IDs in `removed`, a list's answer of the queue's changes, of the suggested reactions'
/// items by their question's ID with `reaction`, else of the waiting messages': each list's
/// answer names the other's items as gone, and each keeps its own.
fn own_removed(removed: &Value, reaction: bool) -> Vec<String> {
    removed
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(|id| match id.strip_prefix(REACTION) {
            Some(question) => reaction.then(|| question.to_owned()),
            None => (!reaction).then(|| id.to_owned()),
        })
        .collect()
}

/// `GET /api/standin/queue` for the changes since `since`, or the whole queue (see the
/// module's doc).
pub(super) fn queue(
    s: &Shared,
    profile: &Profile,
    since: Option<u64>,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let read = || queue_now(profile, s.clock.secs());
    answer(
        s,
        &s.standin_versions.queue,
        since,
        |_| {},
        headers,
        read,
        |reading, now| {
            let (reactions, waiting): (Vec<_>, Vec<_>) = now
                .items
                .into_iter()
                .partition(|(id, _)| id.starts_with(REACTION));
            let mut body = reading.body(waiting);
            let mut suggested = reading.body(reactions);
            if reading.full() {
                rename(
                    &mut body,
                    "items",
                    if since.is_none() { "queue" } else { "items" },
                );
                body["reactions"] = suggested["items"].take();
                return body;
            }
            // Each list's answer names the other's items as gone: each keeps its own.
            body["removed"] = json!(own_removed(&body["removed"], false));
            body["reactions"] = json!({
                "added": suggested["added"].take(),
                "changed": suggested["changed"].take(),
                "removed": own_removed(&suggested["removed"], true),
            });
            body
        },
    )
}

/// `GET /api/standin/digest` for its summary or its details, optionally since a version.
pub(super) fn digest(
    s: &Shared,
    profile: &Profile,
    since: Option<u64>,
    summary: bool,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    answer(
        s,
        &s.standin_versions.digest,
        since,
        |reading| {
            if summary {
                reading.shape("summary");
            }
        },
        headers,
        || digest_now(profile, summary, s.clock.secs()),
        |reading, now| {
            let mut body = reading.body(now.items);
            if since.is_none()
                && let Some(Value::Array(mut items)) =
                    body.as_object_mut().and_then(|b| b.remove("items"))
                && let Some(digest) = items.pop()
            {
                merge(&mut body, digest);
            }
            body
        },
    )
}

/// The log's entries now, newest first, with its retention period and how long a taken
/// message waits.
fn log_now(profile: &Profile, now: u64) -> Result<Snapshot, ApiError> {
    let standin = StandIn::load(&profile.standin_path()).map_err(|e| internal(format!("{e:#}")))?;
    let mut entries = log::entries(profile, now, standin.retention_secs(), None)
        .map_err(|e| internal(format!("{e:#}")))?;
    entries.reverse();
    let items = entries
        .iter()
        .map(|entry| (entry.id.clone(), entry_of(entry, now)))
        .collect();
    let extras = json!({
        "retention": {
            "days": standin.retention(),
            "shown": standin.describe_retention(),
        },
        "queue_days": log::QUEUE_DAYS,
    });
    Ok(Snapshot::new(items, extras))
}

/// The messages waiting for the owner now, then the suggested reactions that wait.
fn queue_now(profile: &Profile, now: u64) -> Result<Snapshot, ApiError> {
    let id = |entry: &Value| entry["id"].as_str().unwrap_or_default().to_owned();
    let mut items: Vec<(String, Value)> = queue_of(profile, now)?
        .into_iter()
        .map(|entry| (id(&entry), entry))
        .collect();
    items.extend(
        suggested_of(profile, now)?
            .into_iter()
            .map(|entry| (format!("{REACTION}{}", id(&entry)), entry)),
    );
    Ok(Snapshot::new(items, Value::Null))
}

/// The digest now. Both shapes track the details: a changed answer can leave every count
/// unchanged. The end moving on while the owner is away is no change, nor is `shown`.
fn digest_now(profile: &Profile, summary: bool, now: u64) -> Result<Snapshot, ApiError> {
    let mut digest = digest_of(profile, None, summary, now as i64)?;
    let shown = digest.as_object_mut().and_then(|d| d.remove("shown"));
    let to = (digest["period"] == "away").then(|| digest["digest"]["to"].take());
    let version_key = key(&digest);
    if let Some(to) = to {
        digest["digest"]["to"] = to;
    }
    if let Some(shown) = shown {
        digest["shown"] = shown;
    }
    if summary {
        summarize_digest(&mut digest);
    }
    Ok(Snapshot {
        keys: vec![version_key],
        items: vec![(DIGEST_ID.to_owned(), digest)],
        extras: Value::Null,
    })
}

/// Reads a collection as it is now.
type Read = fn(&Profile, u64) -> Result<Snapshot, ApiError>;

/// Reads the three collections again, sending the events of what changed. Says what failed.
fn refresh(s: &Shared) -> Result<(), String> {
    let profile = s.profile_now();
    let versions = &s.standin_versions;
    let reads: [(&Tracked, Read); 3] = [
        (&versions.log, log_now),
        (&versions.queue, queue_now),
        (&versions.digest, |profile, now| {
            digest_now(profile, true, now)
        }),
    ];
    let mut failed = Vec::new();
    for (tracked, read) in reads {
        match tracked.read(None, || read(&profile, s.clock.secs())) {
            Ok((_, _, Some(event))) => s.send(event),
            Ok(_) => {}
            Err((_, error)) => failed.push(format!(
                "{}: {}",
                tracked.collection.name(),
                error["error"].as_str().unwrap_or_default()
            )),
        }
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(failed.join("; "))
    }
}

/// The files the collections are read from: the log, the stand-in's configuration, and the
/// digest's, polls' and away state's.
fn files(profile: &Profile) -> Vec<PathBuf> {
    use crate::standin::{away, digest, polls};
    vec![
        profile.standin_log_path(),
        profile.standin_path(),
        digest::path(profile),
        polls::path(profile),
        away::path(profile),
    ]
}

type Stamp = Option<(u64, Option<SystemTime>)>;

fn stamps(files: &[PathBuf]) -> Vec<Stamp> {
    files.iter().map(|path| stamp(path)).collect()
}

/// `path`'s size and when it changed, or none while it can't be read.
pub(super) fn stamp(path: &Path) -> Stamp {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()))
}

/// While a page follows `/api/events`, reads the collections again when one of their files
/// changes, and every [`READ_EVERY`] for what the time changes, so the pages hear of each
/// change within [`LOOK_EVERY`], whichever process made it. A failed read is reported once,
/// until it changes or reads pass again.
pub(super) fn watch(s: &AppState) {
    let shared = Arc::downgrade(s);
    let agent = s.agent.clone();
    let files = files(&s.info.profile);
    tokio::spawn(async move {
        let mut look = tokio::time::interval(LOOK_EVERY);
        look.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut seen: Option<Vec<Stamp>> = None;
        let mut read_at: Option<Instant> = None;
        let mut failing: Option<String> = None;
        loop {
            tokio::select! {
                () = agent.wait_stopped() => return,
                _ = look.tick() => {}
            }
            let Some(s) = shared.upgrade() else { return };
            if s.tx.receiver_count() == 0 {
                continue;
            }
            let now = stamps(&files);
            let stale = read_at.is_none_or(|at| at.elapsed() >= READ_EVERY);
            if !stale && seen.as_ref() == Some(&now) {
                continue;
            }
            seen = Some(now);
            read_at = Some(Instant::now());
            let failed = match tokio::task::spawn_blocking(move || refresh(&s)).await {
                Ok(Ok(())) => None,
                Ok(Err(error)) => Some(error),
                Err(error) => Some(error.to_string()),
            };
            if let Some(error) = &failed
                && failing.as_ref() != Some(error)
            {
                eprintln!("warning: could not read the stand-in's log for the open pages: {error}");
            }
            failing = failed;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::super::{UiInfo, UiServer, start};
    use super::*;
    use crate::agent::{Agent, AgentConfig, Network};
    use crate::llm::Access;
    use axum::extract::{Query, State};
    use axum::http::{HeaderValue, StatusCode, header};

    struct Fixture {
        _root: tempfile::TempDir,
        server: UiServer,
        profile: Profile,
    }

    async fn fixture() -> Fixture {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "boss").unwrap();
        let mut config = AgentConfig::new("boss", profile.identity().unwrap());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        let (agent, events) = Agent::bind(config).await.unwrap();
        let server = start(
            agent,
            events,
            UiInfo {
                profile: profile.clone(),
                network: Network::Local,
                serving: false,
                access: Access::Full,
                workspace: root.path().to_path_buf(),
                providers: Vec::new(),
                accounts: Vec::new(),
                workers: None,
            },
            None,
            "127.0.0.1:0".parse().unwrap(),
        )
        .await
        .unwrap();
        Fixture {
            _root: root,
            server,
            profile,
        }
    }

    /// Logs a taken message from `who`, asked a minute ago, as the agent's stand-in would;
    /// its ID.
    fn taken(profile: &Profile, who: &str) -> String {
        let at = crate::runs::unix_now() - 60;
        let entry = json!({
            "id": "", "at": at,
            "asker": { "id": format!("{who}@example.com"), "name": who },
            "where": "19:design@thread.v2",
            "question": format!("{who} asks: can the login page ship this week? {}", "x".repeat(1500)),
            "decision": "take-message", "rule": 7, "reason": "no topic covers it",
            "reply": "Alice is away: I took a message.",
        });
        log::record_entry(profile, serde_json::from_value(entry).unwrap())
            .unwrap()
            .id
    }

    fn query(since: &str) -> Query<HashMap<String, String>> {
        Query(HashMap::from([("since".to_owned(), since.to_owned())]))
    }

    fn if_none_match(etag: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(header::IF_NONE_MATCH, HeaderValue::from_str(etag).unwrap());
        headers
    }

    /// A response's status, `ETag`, body size and body.
    async fn read(res: Result<Response, ApiError>) -> (StatusCode, String, usize, Value) {
        let res = res.unwrap_or_else(|(status, body)| panic!("{status}: {}", body.0));
        let status = res.status();
        let etag = res
            .headers()
            .get(header::ETAG)
            .map(|v| v.to_str().unwrap().to_owned())
            .unwrap_or_default();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, etag, bytes.len(), body)
    }

    async fn get_log(
        s: &AppState,
        since: &str,
        headers: HeaderMap,
    ) -> (StatusCode, String, usize, Value) {
        read(super::super::standin::log_list(State(s.clone()), query(since), headers).await).await
    }

    async fn get_queue(
        s: &AppState,
        since: &str,
        headers: HeaderMap,
    ) -> (StatusCode, String, usize, Value) {
        read(super::super::standin::queue_list(State(s.clone()), query(since), headers).await).await
    }

    async fn get_digest(
        s: &AppState,
        since: &str,
        headers: HeaderMap,
    ) -> (StatusCode, String, usize, Value) {
        read(super::super::standin::digest_view(State(s.clone()), query(since), headers).await)
            .await
    }

    /// The `collection` events sent since, by collection: each one's changes.
    fn collection_events(rx: &mut tokio::sync::broadcast::Receiver<String>) -> Vec<Value> {
        let mut events = Vec::new();
        while let Ok(text) = rx.try_recv() {
            let event: Value = serde_json::from_str(&text).unwrap();
            if event["type"] == "collection" {
                events.push(event);
            }
        }
        // The watcher may be the one to tell of a change: its order is no answer's.
        events.sort_by(|a, b| a["collection"].as_str().cmp(&b["collection"].as_str()));
        events
    }

    fn ids(list: &Value) -> Vec<&str> {
        list.as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().or_else(|| v["id"].as_str()).unwrap())
            .collect()
    }

    /// Issue #3181: a new stand-in message moves one entry's data, not the whole log: one
    /// event for each collection it changes (the log and the queue, not the digest, with the
    /// owner not away) naming it as added, and `?since=` the page's version answers only that
    /// entry. Marking it done changes it in the log and removes it from the queue, as
    /// `?since=` then says; the answers without `since` stay as they were, whole.
    #[tokio::test]
    async fn one_new_standin_message_moves_one_entry_and_one_event_per_collection_it_changes() {
        let f = fixture().await;
        let s = f.server.shared.clone();
        for i in 0..40 {
            taken(&f.profile, &format!("asker{i}"));
        }
        let (status, _, whole_size, whole) = get_log(&s, "", HeaderMap::new()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(whole["log"].as_array().unwrap().len(), 40);
        assert_eq!(
            (&whole["collection"], &whole["full"]),
            (&json!(LOG), &json!(true))
        );
        assert_eq!(whole["since"], Value::Null);
        assert_eq!(whole["queue_days"], log::QUEUE_DAYS);
        let log_at = whole["version"].as_u64().unwrap();
        let (_, _, _, queue) = get_queue(&s, "", HeaderMap::new()).await;
        assert_eq!(queue["queue"].as_array().unwrap().len(), 40);
        assert_eq!(queue["reactions"], json!([]));
        let queue_at = queue["version"].as_u64().unwrap();
        let (_, _, _, digest) = get_digest(&s, "", HeaderMap::new()).await;
        assert_eq!(digest["period"], Value::Null, "{digest}");
        let digest_at = digest["version"].as_u64().unwrap();

        let mut rx = s.tx.subscribe();
        let new = taken(&f.profile, "megan");
        refresh(&s).unwrap();
        let events = collection_events(&mut rx);
        let changes: Vec<(&str, &Value)> = events
            .iter()
            .map(|e| (e["collection"].as_str().unwrap(), &e["changes"]))
            .collect();
        let added = json!([{ "id": new, "kind": "added" }]);
        assert_eq!(changes, [(LOG, &added), (QUEUE, &added)], "{events:?}");
        assert_eq!(events[0]["version"], json!(log_at + 1));

        let (status, _, size, since) = get_log(&s, &log_at.to_string(), HeaderMap::new()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            (&since["full"], &since["since"]),
            (&json!(false), &json!(log_at))
        );
        assert_eq!(ids(&since["added"]), [new.as_str()]);
        assert_eq!(
            (&since["changed"], &since["removed"]),
            (&json!([]), &json!([]))
        );
        assert_eq!(since["retention"]["days"], 30);
        assert!(since.get("log").is_none());
        assert!(
            size * 20 < whole_size,
            "one entry's data ({size} bytes), not the whole log's ({whole_size})"
        );
        let (_, _, _, queue) = get_queue(&s, &queue_at.to_string(), HeaderMap::new()).await;
        assert_eq!(ids(&queue["added"]), [new.as_str()]);
        let none = json!({ "added": [], "changed": [], "removed": [] });
        assert_eq!(queue["reactions"], none);
        let (_, _, _, digest) = get_digest(&s, &digest_at.to_string(), HeaderMap::new()).await;
        assert_eq!(
            (&digest["added"], &digest["changed"], &digest["removed"]),
            (&json!([]), &json!([]), &json!([]))
        );
        assert!(
            collection_events(&mut rx).is_empty(),
            "nothing more changed"
        );

        let log_at = since["version"].as_u64().unwrap();
        let queue_at = queue["version"].as_u64().unwrap();
        log::mark_done(&f.profile, &new, crate::runs::unix_now()).unwrap();
        let (_, _, _, queue) = get_queue(&s, &queue_at.to_string(), HeaderMap::new()).await;
        assert_eq!(
            (&queue["added"], &queue["changed"]),
            (&json!([]), &json!([]))
        );
        assert_eq!(queue["removed"], json!([new]));
        let (_, _, _, since) = get_log(&s, &log_at.to_string(), HeaderMap::new()).await;
        assert_eq!(ids(&since["changed"]), [new.as_str()]);
        assert_eq!(since["changed"][0]["waits"], false);
        let events = collection_events(&mut rx);
        let kinds: Vec<(&str, &Value)> = events
            .iter()
            .map(|e| (e["collection"].as_str().unwrap(), &e["changes"]))
            .collect();
        let gone = json!([{ "id": new, "kind": "removed" }]);
        let changed = json!([{ "id": new, "kind": "changed" }]);
        assert_eq!(
            kinds,
            [(LOG, &changed), (QUEUE, &gone)],
            "the answers told the pages"
        );

        let (_, _, _, whole) = get_log(&s, "", HeaderMap::new()).await;
        assert_eq!(whole["log"].as_array().unwrap().len(), 41);
        let (_, _, _, recent) = get_log(&s, "1d", HeaderMap::new()).await;
        assert_eq!(
            recent["since"], 86_400,
            "a time still asks for that time's questions"
        );
        assert_eq!(recent.get("version"), None);
    }

    /// Issue #3181: each of the log, the queue and the digest answers with its version's
    /// `ETag`, and `If-None-Match` naming it gets `304` with no body, with or without
    /// `since`, until that collection changes: a new message changes the log and the queue,
    /// and turning the daily digest on changes the digest only.
    #[tokio::test]
    async fn if_none_match_with_the_version_answers_304_until_the_log_queue_or_digest_changes() {
        use super::super::pages::http_get;
        use crate::standin::digest;

        let f = fixture().await;
        let s = f.server.shared.clone();
        taken(&f.profile, "adele");
        let (_, log_tag, _, log_body) = get_log(&s, "", HeaderMap::new()).await;
        let (_, queue_tag, _, _) = get_queue(&s, "", HeaderMap::new()).await;
        let (_, digest_tag, _, digest) = get_digest(&s, "", HeaderMap::new()).await;
        let digest_at = digest["version"].as_u64().unwrap();
        let version = log_body["version"].as_u64().unwrap();
        assert_eq!(log_tag, format!("W/\"standin-log-{version}\""));
        assert!(queue_tag.starts_with("W/\"standin-queue-"), "{queue_tag}");
        assert!(
            digest_tag.starts_with("W/\"standin-digest-"),
            "{digest_tag}"
        );

        let (status, tag, size, _) = get_log(&s, "", if_none_match(&log_tag)).await;
        assert_eq!(
            (status, tag.as_str(), size),
            (StatusCode::NOT_MODIFIED, log_tag.as_str(), 0)
        );
        let since = version.to_string();
        assert_eq!(
            get_log(&s, &since, if_none_match(&log_tag)).await.0,
            StatusCode::NOT_MODIFIED
        );
        assert_eq!(
            get_queue(&s, "", if_none_match(&queue_tag)).await.0,
            StatusCode::NOT_MODIFIED
        );
        assert_eq!(
            get_digest(&s, "", if_none_match(&digest_tag)).await.0,
            StatusCode::NOT_MODIFIED
        );

        taken(&f.profile, "bob");
        let (status, log_tag, _, _) = get_log(&s, "", if_none_match(&log_tag)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            get_queue(&s, "", if_none_match(&queue_tag)).await.0,
            StatusCode::OK
        );
        assert_eq!(
            get_digest(&s, "", if_none_match(&digest_tag)).await.0,
            StatusCode::NOT_MODIFIED
        );

        let daily = json!({ "digest_daily": true });
        let _ = super::super::standin::change(State(s.clone()), axum::Json(daily))
            .await
            .unwrap();
        let (status, _, _, digest) = get_digest(&s, "", if_none_match(&digest_tag)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(digest["daily"], true);
        assert_eq!(
            get_log(&s, "", if_none_match(&log_tag)).await.0,
            StatusCode::NOT_MODIFIED
        );
        let (_, _, _, since) = get_digest(&s, &digest_at.to_string(), HeaderMap::new()).await;
        assert_eq!(since["changed"][0]["daily"], true, "{since}");
        assert_eq!(since["changed"][0]["period"], Value::Null, "{since}");

        // #3505: the card and its details track the same digest, but never share an ETag.
        let path = "/api/standin/digest";
        let card = "/api/standin/digest?summary=1";
        let (status, empty_tag, empty) = http_get(&s, card, None).await;
        assert_eq!(status, 200);
        assert_eq!(empty["digest"], Value::Null);
        assert_eq!(empty["daily"], true);
        assert!(empty.get("shown").is_none());

        let now = chrono::Local::now().timestamp();
        digest::State {
            away_since: Some(now - 3600),
            ..Default::default()
        }
        .save(&digest::path(&f.profile))
        .unwrap();
        let (status, tag, brief) = http_get(&s, card, Some(&empty_tag)).await;
        assert_eq!(status, 200);
        assert_eq!(brief["period"], "away");
        assert_eq!(brief["summary"], true);
        assert_eq!(brief["digest"]["counts"]["taken"], 2);
        assert_eq!(brief["digest"]["waiting_count"], 2);
        assert!(brief.get("shown").is_none());
        assert!(
            brief["digest"]
                .as_object()
                .unwrap()
                .values()
                .all(|v| !v.is_array())
        );
        assert!(!brief.to_string().contains("login page"));
        assert_eq!(http_get(&s, card, Some(&tag)).await.0, 304);

        let (status, detail_tag, details) = http_get(&s, path, Some(&tag)).await;
        assert_eq!(status, 200);
        assert_ne!(tag, detail_tag);
        assert_eq!(brief["version"], details["version"]);
        assert_eq!(brief["digest"]["counts"], details["digest"]["counts"]);
        assert_eq!(details["digest"]["waiting"].as_array().unwrap().len(), 2);
        assert!(details["shown"].as_str().unwrap().contains("login page"));
        assert_eq!(http_get(&s, card, Some(&detail_tag)).await.0, 200);

        taken(&f.profile, "megan");
        let delta = format!("{card}&since={}", brief["version"]);
        let (status, _, body) = http_get(&s, &delta, Some(&tag)).await;
        assert_eq!(status, 200);
        assert_eq!(body["changed"][0]["digest"]["waiting_count"], 3);
        assert!(!body.to_string().contains("login page"));
        let (_, _, recent) = http_get(&s, &format!("{card}&since=1d"), None).await;
        assert_eq!(recent["period"], "since");
        assert_eq!(recent["digest"]["waiting_count"], 3);
        assert!(recent.get("version").is_none());
        assert!(!recent.to_string().contains("login page"));
        let (status, _, bad) = http_get(&s, &format!("{path}?summary=maybe"), None).await;
        assert_eq!((status, &bad["field"]), (400, &json!("summary")));

        let too_big = query("99999999999999999999999");
        let refused = super::super::standin::log_list(State(s.clone()), too_big, HeaderMap::new());
        let Err((status, bad)) = refused.await else {
            panic!("a version past u64 is refused");
        };
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(bad.0["field"], "since");
    }

    /// Issue #3181: while a page follows `/api/events`, a change another process makes to the
    /// stand-in's log, as `proofkin standin` commands and the agent's stand-in write it, is
    /// told to the page within moments, with no request from it.
    #[tokio::test]
    async fn the_open_pages_hear_of_a_change_another_process_made_to_the_log() {
        let f = fixture().await;
        let s = f.server.shared.clone();
        taken(&f.profile, "adele");
        // What the page read when it opened.
        refresh(&s).unwrap();
        let mut rx = s.tx.subscribe();
        let new = taken(&f.profile, "bob");
        let heard = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let text = match rx.recv().await {
                    Ok(text) => text,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(e) => panic!("{e}"),
                };
                let event: Value = serde_json::from_str(&text).unwrap();
                if event["collection"] == LOG {
                    return event;
                }
            }
        })
        .await
        .expect("the page hears of it");
        assert_eq!(heard["changes"], json!([{ "id": new, "kind": "added" }]));
    }

    /// `GET /api/standin/log`, or `/api/standin/queue` with `queue`, with the query `pairs`.
    async fn get_page(
        s: &AppState,
        queue: bool,
        pairs: &[(&str, &str)],
        headers: HeaderMap,
    ) -> Result<(StatusCode, String, usize, Value), ApiError> {
        use super::super::standin::{log_list, queue_list};
        let query: HashMap<String, String> = pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        let res = if queue {
            queue_list(State(s.clone()), Query(query), headers).await
        } else {
            log_list(State(s.clone()), Query(query), headers).await
        };
        Ok(read(Ok(res?)).await)
    }

    /// #3801: a waiting message's row says how many of its questions for the owner are open,
    /// `questions=open` keeps only the messages with some, and every page of the waiting
    /// messages says how many messages have some, whatever it keeps. Once the last is
    /// answered, a page of those with open questions drops the message.
    #[tokio::test]
    async fn the_queue_counts_open_questions_and_keeps_only_the_messages_that_have_them() {
        use crate::standin::drafting::{Answering, save_answers};
        let f = fixture().await;
        let s = f.server.shared.clone();
        let megan = taken(&f.profile, "megan");
        let adele = taken(&f.profile, "adele");
        let save = |question: &str, answer: &str| {
            let given = [Answering {
                question: question.to_owned(),
                answer: answer.to_owned(),
            }];
            save_answers(&f.profile, &megan, &given, crate::runs::unix_now()).unwrap();
        };
        for question in ["Which day?", "Did you move it?"] {
            save(question, "yes");
            save(question, "");
        }

        let open = [("limit", "10"), ("questions", "open")];
        let (_, _, _, page) = get_page(&s, true, &[("limit", "10")], HeaderMap::new())
            .await
            .unwrap();
        let open_of = |id: &str| {
            let rows = page["items"].as_array().unwrap();
            rows.iter().find(|row| row["id"] == id).unwrap()["open_questions"].clone()
        };
        assert_eq!((open_of(&megan), open_of(&adele)), (json!(2), json!(0)));
        assert_eq!(page["with_questions"], 1);
        let (_, _, _, page) = get_page(&s, true, &open, HeaderMap::new()).await.unwrap();
        assert_eq!(ids(&page["items"]), [megan.as_str()]);
        assert_eq!(
            (&page["total"], &page["with_questions"]),
            (&json!(1), &json!(1))
        );
        let (_, _, _, others) = get_page(&s, true, &[("q", "adele")], HeaderMap::new())
            .await
            .unwrap();
        assert_eq!(ids(&others["items"]), [adele.as_str()]);
        assert_eq!(others["with_questions"], 1, "whatever the page keeps");

        save("Which day?", "Thursday");
        save("Did you move it?", "yes");
        let since = page["version"].to_string();
        let changes = [open[0], open[1], ("since", since.as_str())];
        let (_, _, _, delta) = get_page(&s, true, &changes, HeaderMap::new())
            .await
            .unwrap();
        assert_eq!(delta["removed"], json!([megan]), "{delta}");
        assert_eq!(
            (&delta["total"], &delta["with_questions"]),
            (&json!(0), &json!(0))
        );

        let refused = get_page(&s, true, &[("questions", "all")], HeaderMap::new()).await;
        let (status, body) = refused.unwrap_err();
        assert_eq!(
            (status, &body.0["field"]),
            (StatusCode::BAD_REQUEST, &json!("questions"))
        );
    }

    /// #3182: with `limit`, the stand-in's log and its queue answer pages of row summaries,
    /// with the total and the next page's cursor, which reach every entry once and in the
    /// whole answer's order; `decision` and `q` narrow them on the server, and an unknown
    /// decision or list is refused naming it. A row leaves out the question, its formatting,
    /// the reasons, the model's use and the drafts; `GET /api/standin/log/{id}` and
    /// `/api/standin/queue/{id}` give them, with a 304 for their ETag, and 404 for a question
    /// they don't have. A page's `ETag` names its query, and `since` a version answers the
    /// changes of the filtered list.
    #[tokio::test]
    async fn the_standin_log_and_queue_answer_pages_of_row_summaries_and_one_entry_in_full() {
        let f = fixture().await;
        let s = f.server.shared.clone();
        for i in 0..35 {
            taken(&f.profile, &format!("asker{i}"));
        }
        let skip = json!({
            "id": "", "at": crate::runs::unix_now() - 30,
            "asker": { "id": "zed@example.com", "name": "Zed" },
            "where": "19:design@thread.v2", "question": "thanks all",
            "decision": "skip", "rule": 1, "reason": "no question",
        });
        let skipped = log::record_entry(&f.profile, serde_json::from_value(skip).unwrap())
            .unwrap()
            .id;
        let (_, whole_tag, whole_size, whole) = get_log(&s, "", HeaderMap::new()).await;
        assert_eq!(whole["log"].as_array().unwrap().len(), 36);
        assert_eq!(whole.get("total"), None, "no paging parameter: as before");
        let version = whole["version"].as_u64().unwrap();

        let mut seen = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut pairs = vec![("limit", "10")];
            if let Some(cursor) = &cursor {
                pairs.push(("cursor", cursor));
            }
            let (status, _, size, page) =
                get_page(&s, false, &pairs, HeaderMap::new()).await.unwrap();
            assert_eq!(status, StatusCode::OK);
            assert_eq!((&page["total"], &page["limit"]), (&json!(36), &json!(10)));
            assert_eq!(
                page["queue_days"],
                log::QUEUE_DAYS,
                "with the log's other fields"
            );
            assert!(size * 10 < whole_size, "{size} of {whole_size} bytes");
            for row in page["items"].as_array().unwrap() {
                for left_out in [
                    "question",
                    "question_html",
                    "question_shown",
                    "reason",
                    "reasons",
                    "model_use",
                    "draft",
                    "held_draft",
                    "reply",
                ] {
                    assert_eq!(row.get(left_out), None, "{left_out}");
                }
                assert_eq!(
                    (&row["held"], &row["practice"]),
                    (&json!(false), &json!(false))
                );
            }
            seen.extend(ids(&page["items"]).into_iter().map(str::to_owned));
            match page["next"].as_str() {
                Some(next) => cursor = Some(next.to_owned()),
                None => break,
            }
        }
        assert_eq!(seen, ids(&whole["log"]), "every entry once, in order");

        let (_, _, _, page) = get_page(&s, false, &[("q", "ASKER7")], HeaderMap::new())
            .await
            .unwrap();
        assert_eq!(page["total"], 1);
        let row = &page["items"][0];
        assert_eq!(row["asker"]["name"], "asker7");
        let preview = row["preview"].as_str().unwrap();
        assert!(preview.starts_with("asker7 asks: can the login page ship this week?"));
        assert!(
            preview.ends_with('…') && preview.chars().count() <= 200,
            "{preview}"
        );
        let asker7 = row["id"].as_str().unwrap().to_owned();
        let (_, _, _, page) = get_page(&s, false, &[("decision", "skip")], HeaderMap::new())
            .await
            .unwrap();
        assert_eq!(ids(&page["items"]), [skipped.as_str()]);
        for (queue, pairs, field) in [
            (false, vec![("decision", "maybe")], "decision"),
            (false, vec![("limit", "5"), ("since", "1d")], "since"),
            (true, vec![("list", "all")], "list"),
            (true, vec![("cursor", "!")], "cursor"),
        ] {
            let Err((status, body)) = get_page(&s, queue, &pairs, HeaderMap::new()).await else {
                panic!("{pairs:?} is refused");
            };
            assert_eq!(
                (status, &body.0["field"]),
                (StatusCode::BAD_REQUEST, &json!(field))
            );
        }

        use super::super::pages::http_get;
        let (status, queue_tag, queue) = http_get(&s, "/api/standin/queue?limit=5", None).await;
        assert_eq!(status, 200);
        assert_eq!(
            (&queue["total"], &queue["list"]),
            (&json!(35), &json!("waiting"))
        );
        assert!(queue["items"][0].get("no_draft").is_some(), "{queue}");
        assert_eq!(queue["items"][0].get("question"), None);
        let cursor = queue["next"].as_str().unwrap();
        let next = format!("/api/standin/queue?cursor={cursor}");
        let (status, _, rest) = http_get(&s, &next, Some(&queue_tag)).await;
        assert_eq!(status, 200);
        assert_eq!(rest["total"], queue["total"]);
        assert_eq!(rest["next"], Value::Null);
        let (_, _, _, waiting) = get_queue(&s, "", HeaderMap::new()).await;
        let mut seen = ids(&queue["items"]);
        assert_eq!(seen.len(), 5);
        seen.extend(ids(&rest["items"]));
        assert_eq!(seen, ids(&waiting["queue"]));
        let id = rest["items"][0]["id"].as_str().unwrap();
        let (_, _, detail) = http_get(&s, &format!("/api/standin/queue/{id}"), None).await;
        assert_eq!(detail, waiting["queue"][5]);
        assert!(detail["question"].as_str().unwrap().len() > 1500);
        assert!(rest["items"][0].get("question").is_none());
        let (_, _, _, reactions) = get_page(&s, true, &[("list", "reactions")], HeaderMap::new())
            .await
            .unwrap();
        assert_eq!(
            (&reactions["total"], &reactions["items"]),
            (&json!(0), &json!([]))
        );

        let (_, page_tag, _, _) = get_page(&s, false, &[("limit", "5")], HeaderMap::new())
            .await
            .unwrap();
        assert!(
            page_tag.starts_with(&format!("W/\"standin-log-{version}-")),
            "{page_tag}"
        );
        assert_ne!(page_tag, whole_tag);
        let (status, _, _, _) = get_page(&s, false, &[("limit", "5")], if_none_match(&page_tag))
            .await
            .unwrap();
        assert_eq!(status, StatusCode::NOT_MODIFIED);
        let (status, _, _, _) = get_page(
            &s,
            false,
            &[("limit", "5"), ("q", "x")],
            if_none_match(&page_tag),
        )
        .await
        .unwrap();
        assert_eq!(status, StatusCode::OK, "another query: another page");

        let path = format!("/api/standin/log/{asker7}");
        let (status, tag, entry) = http_get(&s, &path, None).await;
        assert_eq!(status, 200, "{entry}");
        assert!(entry["question"].as_str().unwrap().len() > 1500);
        assert_eq!(entry["reason"], "no topic covers it");
        assert_eq!(http_get(&s, &path, Some(&tag)).await.0, 304);
        let path = format!("/api/standin/queue/{asker7}");
        let (status, tag, waiting) = http_get(&s, &path, None).await;
        assert_eq!(status, 200, "{waiting}");
        assert!(waiting.get("no_draft").is_some() && waiting["question"].is_string());
        assert_eq!(http_get(&s, &path, Some(&tag)).await.0, 304);
        let (status, _, gone) = http_get(&s, &format!("/api/standin/queue/{skipped}"), None).await;
        assert_eq!((status, &gone["field"]), (404, &json!("id")));
        assert_eq!(http_get(&s, "/api/standin/log/nope", None).await.0, 404);

        let new = taken(&f.profile, "megan");
        let since = version.to_string();
        let (_, _, _, delta) = get_page(
            &s,
            false,
            &[("since", &since), ("decision", "take-message")],
            HeaderMap::new(),
        )
        .await
        .unwrap();
        assert_eq!(delta["full"], false);
        assert_eq!(ids(&delta["added"]), [new.as_str()]);
        assert_eq!(delta["added"][0].get("question"), None, "a summary");
        assert_eq!(
            (&delta["total"], &delta["next"]),
            (&json!(36), &Value::Null)
        );

        // A message can leave the queue while its suggested reaction still waits.
        let reaction = json!({
            "emoji": "eyes", "why": "a mention", "reacted": { "state": "suggested" }
        });
        log::record_reaction(
            &f.profile,
            &asker7,
            serde_json::from_value(reaction).unwrap(),
        )
        .unwrap();
        log::mark_done(&f.profile, &asker7, crate::runs::unix_now()).unwrap();
        let (status, _, suggestion) = http_get(&s, &path, None).await;
        assert_eq!(status, 200);
        assert_eq!(suggestion["reaction"]["waits"], true);
        assert!(suggestion.get("no_draft").is_none());
        log::dismiss_reaction(&f.profile, &asker7, crate::runs::unix_now()).unwrap();
        assert_eq!(http_get(&s, &path, None).await.0, 404);
    }
}
