//! Collections the page keeps in step by their changes, not by reading them whole again
//! (#3181). A [`Collection`] is the record of one collection's changes, such as the Inbox's
//! requests or the stand-in's log: a version that moves on each change, and the recent changes
//! by item. Its endpoint answers what changed since the page's version, or `304 Not Modified`
//! when nothing did, and each change tells the open pages over `/api/events`.
//!
//! # The contract
//!
//! **Version.** A collection's version is a whole number that grows by one on each recorded
//! change (one call of [`Collection::record`], [`Collection::fields_changed`] or
//! [`Collection::replaced`], which may change several items). It starts, when the agent starts,
//! at the time in ms since the Unix epoch, or later: a collection kept in the profile
//! ([`Collection::kept_in`]) saves a version beyond any it gave, and starts at the later of the
//! two, so a version from before a restart is older than any after it, even when the clock went
//! back or the last start recorded more changes than ms went by. The page keeps it as it is and
//! sends it back; it never does arithmetic on it.
//!
//! **Query.** `GET <endpoint>?since=<version>` asks for what changed since `version`. No
//! `since` (or an empty one) asks for the whole collection. A `since` that isn't a whole number
//! is refused with `400` and `{"error": ...}`.
//!
//! **Answer.** A JSON object; the endpoint may add fields of its own beside these:
//!
//! ```json
//! { "collection": "<name>", "version": 42, "since": 40, "full": false,
//!   "added": [ { item }, ... ], "changed": [ { item }, ... ], "removed": [ "<id>", ... ] }
//! ```
//!
//! - `added`: items made since `since`, whole, in the collection's order.
//! - `changed`: items the page had at `since` that changed since, whole, in the collection's
//!   order. An item removed and made again is `changed`.
//! - `removed`: the IDs of items the page should drop, if it has them. An item made and removed
//!   again since `since` is in none of the lists.
//! - `since` equal to `version`: the three lists are empty.
//!
//! When the record can't answer `since` (it is older than the oldest change kept, from before
//! a restart, before a [`Collection::replaced`], or ahead of `version`), or no `since` was
//! asked, the answer is the whole collection, and says so with `full: true`:
//!
//! ```json
//! { "collection": "<name>", "version": 42, "since": 3, "full": true, "items": [ { item }, ... ] }
//! ```
//!
//! `since` is the version asked, or `null`. The page replaces what it has with `items`.
//!
//! **ETag.** Each answer carries the weak `ETag` `W/"<name>-<version>"`, the collection's
//! version, with `Cache-Control: private, no-cache` and `Vary: accept-encoding`. A request
//! whose `If-None-Match` names it (or `*`) gets `304 Not Modified`, with no body and the same
//! headers, whatever its `since`: the page has that version already. The browser sends it by
//! itself for a URL it has a copy of; for `?since=`, the page sends the `ETag` of the version it
//! has. The body-hash `ETag` of [`super::caching`] (#3183) leaves an answer that has this one
//! alone. An answer that other query parameters shape, such as a page of the list (see
//! [`super::pages`]), adds their shape to it: `W/"<name>-<version>-<shape>"`, so it answers
//! `304` only to a request of the same shape.
//!
//! **Event.** Each recorded change sends one event on `/api/events`:
//!
//! ```json
//! { "type": "collection", "collection": "<name>", "version": 43,
//!   "changes": [ { "id": "<id>", "kind": "added" | "changed" | "removed" }, ... ],
//!   "truncated": false, "seq": 1234 }
//! ```
//!
//! `changes` lists the items that change changed, in order. `truncated: true` means it doesn't
//! list them, with `changes` empty: more than [`MAX_EVENT_CHANGES`] changed, or
//! [`Collection::replaced`] said the whole collection may have. `changes` empty and `truncated:
//! false` means no item changed, only the endpoint's own fields beside them (see
//! [`Collection::fields_changed`]). Either way, a page whose version
//! is older than the event's reads `?since=<its version>`, and one at that version or newer has
//! it already. A page that reconnects does the same for each collection it keeps.
//!
//! # Using it
//!
//! The endpoint takes its [`Collection::reading`] before it reads the collection's items, and
//! code that changes the collection calls [`Collection::record`] after the change is saved, and
//! sends its event (`Shared::send`). Then an answer is never older than the version it gives:
//! at worst it shows a change the page will be told of again, which applies the same twice.
//! Everything the answer's items show must change through a recorded change; an endpoint whose
//! other query parameters shape its answer adds their shape to the `ETag` (see
//! [`Reading::shape`]), as every paged list does (see [`super::pages`]).

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use axum::Json;
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::ApiError;

/// The `type` of the event a recorded change sends.
pub(super) const EVENT_TYPE: &str = "collection";
/// How many changed items a collection keeps by default.
const DEFAULT_CAPACITY: usize = 1024;
/// The most changes an event lists: beyond it, the event says it is truncated.
pub(super) const MAX_EVENT_CHANGES: usize = 100;
/// An answer belongs to whoever signed in: kept only by the browser, and revalidated.
const CACHE_CONTROL: &str = "private, no-cache";
/// How far beyond its version a kept collection saves the version its next start begins at:
/// it saves again once its version gets there.
const RESERVE: u64 = 1 << 20;

/// How an item changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Change {
    Added,
    Changed,
    Removed,
}

/// The query of an endpoint that answers by its collection's changes: `?since=<version>`.
#[derive(Debug, Default, Deserialize)]
pub(super) struct Since {
    since: Option<String>,
}

impl Since {
    /// The `since` of `query`, all of a request's query parameters.
    pub fn of(query: &HashMap<String, String>) -> Self {
        Self {
            since: query.get("since").cloned(),
        }
    }

    /// The version asked for, or `None` for the whole collection.
    pub fn version(&self) -> Result<Option<u64>, ApiError> {
        match self.since.as_deref().map(str::trim) {
            None | Some("") => Ok(None),
            Some(text) => text.parse().map(Some).map_err(|_| {
                super::bad_request("since must be a collection's version, a whole number")
            }),
        }
    }
}

/// One collection's version and the record of its recent changes.
pub(super) struct Collection {
    name: &'static str,
    capacity: usize,
    log: Mutex<Log>,
    /// The file that keeps the version the next start begins at, and how far beyond the
    /// version it saves it: none for a collection kept nowhere.
    kept: Option<(PathBuf, u64)>,
}

/// A published version and its delta history, never shared with the writer.
pub(super) struct Frozen {
    name: &'static str,
    log: Log,
}

impl Frozen {
    pub fn version(&self) -> u64 {
        self.log.version
    }

    pub fn reading(&self, since: Option<u64>) -> Reading {
        self.log.reading(self.name, since)
    }
}

#[derive(Clone)]
struct Log {
    version: u64,
    /// The version `kept` holds: no version from here on was given before it was saved.
    reserved: u64,
    /// The oldest version a `since` is answered from: every change after it is in `changes`.
    floor: u64,
    /// The changes after `floor`, oldest first.
    changes: VecDeque<Entry>,
}

#[derive(Clone)]
struct Entry {
    version: u64,
    id: String,
    change: Change,
}

impl Collection {
    #[cfg(test)]
    pub fn new(name: &'static str) -> Self {
        Self::at(name, 1_738_324_800_000)
    }

    /// A collection named `name` (in its answers, events and `ETag`: letters, digits, `-` and
    /// `_`), that keeps its last [`DEFAULT_CAPACITY`] changed items.
    pub fn at(name: &'static str, now: u64) -> Self {
        Self::open(name, DEFAULT_CAPACITY, None, now)
    }

    /// [`Collection::at`], whose versions go on after its last start's: it keeps in folder
    /// `dir` (the file `<name>.version`) a version beyond any it gave, and starts at the later
    /// of that and the time. A file that can't be read or written leaves the time.
    pub fn kept_in(name: &'static str, dir: &Path, now: u64) -> Self {
        let file = dir.join(format!("{name}.version"));
        Self::open(name, DEFAULT_CAPACITY, Some((file, RESERVE)), now)
    }

    fn open(name: &'static str, capacity: usize, kept: Option<(PathBuf, u64)>, now: u64) -> Self {
        assert!(
            !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
            "a collection's name goes in its ETag: {name:?}"
        );
        let saved = kept
            .as_ref()
            .and_then(|(file, _)| std::fs::read_to_string(file).ok())
            .and_then(|text| text.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let start = now.max(saved);
        let collection = Self {
            name,
            capacity: capacity.max(1),
            log: Mutex::new(Log {
                version: start,
                reserved: start,
                floor: start,
                changes: VecDeque::new(),
            }),
            kept,
        };
        collection.keep(&mut collection.log.lock().unwrap());
        collection
    }

    /// Once `log`'s version gets to the one kept, keeps one further on, before the version is
    /// given: the next start begins after every version this one gave.
    fn keep(&self, log: &mut Log) {
        let Some((file, reserve)) = &self.kept else {
            return;
        };
        if log.version < log.reserved {
            return;
        }
        log.reserved = log.version.saturating_add(*reserve);
        // Unsaved, the next start begins at the time, as a collection kept nowhere does.
        let _ = crate::store::write_atomic(file, log.reserved.to_string().as_bytes());
    }

    pub fn name(&self) -> &'static str {
        self.name
    }

    /// The version now.
    pub fn version(&self) -> u64 {
        self.log.lock().unwrap().version
    }

    /// A read-only copy for a published snapshot. Its deltas stay at that snapshot's
    /// version while the next refresh records changes and reserves versions on disk.
    pub fn frozen(&self) -> Frozen {
        Frozen {
            name: self.name,
            log: self.log.lock().unwrap().clone(),
        }
    }

    /// Records that the items `changes` names changed, once that change is saved: the version
    /// moves on by one, and the answer is the event to send the open pages. Nothing changed,
    /// nothing moves: `None`.
    pub fn record<S: Into<String>>(
        &self,
        changes: impl IntoIterator<Item = (S, Change)>,
    ) -> Option<Value> {
        let changes: Vec<(String, Change)> = changes
            .into_iter()
            .map(|(id, change)| (id.into(), change))
            .collect();
        if changes.is_empty() {
            return None;
        }
        let version = {
            let mut log = self.log.lock().unwrap();
            log.version += 1;
            self.keep(&mut log);
            let version = log.version;
            log.changes.extend(changes.iter().map(|(id, change)| Entry {
                version,
                id: id.clone(),
                change: *change,
            }));
            log.trim(self.capacity);
            version
        };
        Some(self.event(version, &changes, false))
    }

    /// Records that the endpoint's own fields beside the items changed, and no item did, such
    /// as the Inbox's sources' last looks: the version moves on, so its `ETag` no longer
    /// matches, and a `since` before it gets the three lists empty, with the fields as they
    /// are now. The answer is the event to send, with no changes listed and not truncated.
    pub fn fields_changed(&self) -> Value {
        let version = {
            let mut log = self.log.lock().unwrap();
            log.version += 1;
            self.keep(&mut log);
            log.version
        };
        self.event(version, &[], false)
    }

    /// Records that the whole collection may have changed in ways no one recorded, such as a
    /// file replaced: the version moves on, every earlier one gets the whole collection, and
    /// the answer is the event to send, truncated.
    pub fn replaced(&self) -> Value {
        let version = {
            let mut log = self.log.lock().unwrap();
            log.version += 1;
            self.keep(&mut log);
            log.floor = log.version;
            log.changes.clear();
            log.version
        };
        self.event(version, &[], true)
    }

    fn event(&self, version: u64, changes: &[(String, Change)], whole: bool) -> Value {
        let truncated = whole || changes.len() > MAX_EVENT_CHANGES;
        let listed: Vec<Value> = if truncated {
            Vec::new()
        } else {
            changes
                .iter()
                .map(|(id, change)| json!({ "id": id, "kind": change }))
                .collect()
        };
        json!({
            "type": EVENT_TYPE,
            "collection": self.name,
            "version": version,
            "changes": listed,
            "truncated": truncated,
        })
    }

    /// What a request for the changes since `since` answers, decided at the version now. Take
    /// it before reading the items (see the module's doc).
    pub fn reading(&self, since: Option<u64>) -> Reading {
        self.log.lock().unwrap().reading(self.name, since)
    }
}

impl Log {
    fn reading(&self, name: &'static str, since: Option<u64>) -> Reading {
        Reading {
            name,
            version: self.version,
            since,
            delta: since.and_then(|since| self.delta(since)),
            shape: None,
        }
    }

    /// Drops the oldest changes, a version's at a time, while more than `capacity` are kept.
    fn trim(&mut self, capacity: usize) {
        while self.changes.len() > capacity {
            let Some(oldest) = self.changes.front().map(|e| e.version) else {
                return;
            };
            while self.changes.front().is_some_and(|e| e.version == oldest) {
                self.changes.pop_front();
            }
            self.floor = oldest;
        }
    }

    /// Each item's change since `since`, or `None` when the record can't say.
    fn delta(&self, since: u64) -> Option<Delta> {
        if since < self.floor || since > self.version {
            return None;
        }
        let start = self.changes.partition_point(|e| e.version <= since);
        // Each item's first and last change, in the order it first changed.
        let mut net: Vec<(&str, Change, Change)> = Vec::new();
        let mut at: HashMap<&str, usize> = HashMap::new();
        for entry in self.changes.range(start..) {
            match at.get(entry.id.as_str()) {
                Some(&i) => net[i].2 = entry.change,
                None => {
                    at.insert(&entry.id, net.len());
                    net.push((&entry.id, entry.change, entry.change));
                }
            }
        }
        let mut delta = Delta::default();
        for (id, first, last) in net {
            let had = first != Change::Added;
            let has = last != Change::Removed;
            let list = match (had, has) {
                (false, true) => &mut delta.added,
                (true, true) => &mut delta.changed,
                (true, false) => &mut delta.removed,
                (false, false) => continue,
            };
            list.push(id.to_owned());
        }
        Some(delta)
    }
}

/// The items that changed since a version, by ID.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Delta {
    added: Vec<String>,
    changed: Vec<String>,
    removed: Vec<String>,
}

/// What one request answers: the collection's version, and what changed since the version it
/// asked for, or the whole collection.
#[derive(Debug, Clone)]
pub(super) struct Reading {
    name: &'static str,
    version: u64,
    since: Option<u64>,
    /// `None`: the whole collection.
    delta: Option<Delta>,
    /// The shape of the query parameters besides `since` that shape the answer, if any.
    shape: Option<String>,
}

impl Reading {
    /// Adds `shape`, the query parameters besides `since` that shape the answer (letters and
    /// digits), to its `ETag`: it answers `304` only to a request of the same shape.
    pub fn shape(&mut self, shape: &str) {
        self.shape = Some(shape.to_owned());
    }

    /// The collection's version the answer gives.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Whether the answer is the whole collection.
    pub fn full(&self) -> bool {
        self.delta.is_none()
    }

    /// The IDs the answer lists as added or changed, or `None` for the whole collection.
    pub fn listed(&self) -> Option<HashSet<&str>> {
        let delta = self.delta.as_ref()?;
        Some(
            delta
                .added
                .iter()
                .chain(&delta.changed)
                .map(String::as_str)
                .collect(),
        )
    }

    /// This reading, answering the whole collection rather than its changes since: the same
    /// version, `since` and `ETag`.
    pub fn whole(&self) -> Self {
        Self {
            delta: None,
            ..self.clone()
        }
    }

    /// The opaque tag of the version: `<name>-<version>`, then `-<shape>` when it is set.
    fn tag(&self) -> String {
        match &self.shape {
            Some(shape) => format!("{}-{}-{shape}", self.name, self.version),
            None => format!("{}-{}", self.name, self.version),
        }
    }

    /// The headers every answer carries: its `ETag`, `Cache-Control` and `Vary`.
    fn headers(&self) -> HeaderMap {
        let mut headers = HeaderMap::new();
        if let Ok(etag) = HeaderValue::from_str(&format!("W/\"{}\"", self.tag())) {
            headers.insert(header::ETAG, etag);
        }
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static(CACHE_CONTROL),
        );
        super::compress::add_vary(&mut headers);
        headers
    }

    /// `304 Not Modified` when the request's `If-None-Match` (in `request`) names this version.
    pub fn not_modified(&self, request: &HeaderMap) -> Option<Response> {
        let tag = self.tag();
        request
            .get_all(header::IF_NONE_MATCH)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .any(|list| super::caching::matches(list, &tag))
            .then(|| super::caching::not_modified(&self.headers()))
    }

    /// The answer's body (see the module's doc) from the collection's items now, each with its
    /// ID, in the collection's order. An added or changed item that is no longer among them is
    /// listed as removed.
    pub fn body(&self, items: impl IntoIterator<Item = (String, Value)>) -> Value {
        let mut body = json!({
            "collection": self.name,
            "version": self.version,
            "since": self.since,
            "full": self.delta.is_none(),
        });
        let Some(delta) = &self.delta else {
            body["items"] = Value::Array(items.into_iter().map(|(_, item)| item).collect());
            return body;
        };
        let wanted: HashMap<&str, Change> = delta
            .added
            .iter()
            .map(|id| (id.as_str(), Change::Added))
            .chain(
                delta
                    .changed
                    .iter()
                    .map(|id| (id.as_str(), Change::Changed)),
            )
            .collect();
        let mut found: HashSet<&str> = HashSet::new();
        let (mut added, mut changed) = (Vec::new(), Vec::new());
        for (id, item) in items {
            let Some((&key, &change)) = wanted.get_key_value(id.as_str()) else {
                continue;
            };
            if !found.insert(key) {
                continue;
            }
            match change {
                Change::Added => added.push(item),
                _ => changed.push(item),
            }
        }
        let mut removed = delta.removed.clone();
        removed.extend(
            delta
                .added
                .iter()
                .chain(&delta.changed)
                .filter(|id| !found.contains(id.as_str()))
                .cloned(),
        );
        body["added"] = Value::Array(added);
        body["changed"] = Value::Array(changed);
        body["removed"] = json!(removed);
        body
    }

    /// `body` as the `200` answer, with the version's `ETag`.
    pub fn respond(&self, body: impl Serialize) -> Response {
        let mut res = Json(body).into_response();
        res.headers_mut().extend(self.headers());
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;

    fn items(ids: &[&str]) -> Vec<(String, Value)> {
        ids.iter()
            .map(|id| {
                (
                    id.to_string(),
                    json!({ "id": id, "text": format!("about {id}") }),
                )
            })
            .collect()
    }

    /// The IDs of a list of IDs or of items.
    fn ids(list: &Value) -> Vec<&str> {
        list.as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().or_else(|| v["id"].as_str()).unwrap())
            .collect()
    }

    fn if_none_match(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(header::IF_NONE_MATCH, HeaderValue::from_str(value).unwrap());
        headers
    }

    #[test]
    fn each_recorded_change_moves_the_version_and_sends_one_event_naming_its_items() {
        let log = Collection::new("standin-log");
        let start = log.version();
        assert!(
            start >= 1_700_000_000_000,
            "starts at the time, so it grows across restarts"
        );
        assert_eq!(log.record(Vec::<(String, Change)>::new()), None);
        assert_eq!(log.version(), start, "nothing changed, nothing moves");

        let event = log
            .record([("m1", Change::Added), ("m0", Change::Removed)])
            .unwrap();
        assert_eq!(
            log.version(),
            start + 1,
            "one change of two items: one version"
        );
        assert_eq!(
            event,
            json!({
                "type": "collection",
                "collection": "standin-log",
                "version": start + 1,
                "changes": [
                    { "id": "m1", "kind": "added" },
                    { "id": "m0", "kind": "removed" },
                ],
                "truncated": false,
            })
        );

        let many: Vec<(String, Change)> = (0..=MAX_EVENT_CHANGES)
            .map(|i| (format!("m{i}"), Change::Changed))
            .collect();
        let event = log.record(many).unwrap();
        assert_eq!(
            (&event["version"], &event["changes"], &event["truncated"]),
            (&json!(start + 2), &json!([]), &json!(true)),
            "too many to list: the page reads since its version"
        );
        let event = log.replaced();
        assert_eq!(
            (&event["version"], &event["truncated"]),
            (&json!(start + 3), &json!(true))
        );
    }

    #[test]
    fn since_answers_only_the_items_added_changed_and_removed_since_then() {
        let log = Collection::new("inbox");
        log.record([
            ("a", Change::Added),
            ("b", Change::Added),
            ("c", Change::Added),
        ]);
        let seen = log.version();
        log.record([("a", Change::Changed)]);
        log.record([("d", Change::Added), ("b", Change::Removed)]);
        log.record([("d", Change::Changed), ("e", Change::Added)]);
        log.record([("e", Change::Removed), ("c", Change::Removed)]);
        log.record([("c", Change::Added), ("f", Change::Added)]);
        log.record([("f", Change::Changed)]);

        let reading = log.reading(Some(seen));
        assert!(!reading.full());
        // "f" changed but is gone from the items: the page drops it.
        let body = reading.body(items(&["a", "c", "d"]));
        assert_eq!(body["collection"], "inbox");
        assert_eq!(body["version"], json!(log.version()));
        assert_eq!(body["since"], json!(seen));
        assert_eq!(body["full"], false);
        assert_eq!(body.get("items"), None);
        assert_eq!(ids(&body["added"]), ["d"], "added then changed: added");
        assert_eq!(
            ids(&body["changed"]),
            ["a", "c"],
            "in the collection's order; removed then made again: changed"
        );
        assert_eq!(
            ids(&body["removed"]),
            ["b", "f"],
            "added then removed since: in no list"
        );
        assert_eq!(body["added"][0], json!({ "id": "d", "text": "about d" }));

        let now = log
            .reading(Some(log.version()))
            .body(items(&["a", "c", "d"]));
        assert_eq!(
            (&now["added"], &now["changed"], &now["removed"]),
            (&json!([]), &json!([]), &json!([]))
        );
    }

    #[test]
    fn a_since_the_record_cant_answer_gets_the_whole_collection_and_says_so() {
        let log = Collection::open("standin-queue", 3, None, 100);
        let start = log.version();
        log.record([("a", Change::Added), ("b", Change::Added)]);
        let first = log.version();
        log.record([("c", Change::Added)]);
        assert!(!log.reading(Some(start)).full(), "all its changes kept");
        log.record([("d", Change::Added)]);
        // Four kept would be too many: the oldest version's two go together.
        assert!(log.reading(Some(start)).full(), "older than the record");
        assert!(!log.reading(Some(first)).full());

        let whole = items(&["a", "b", "c", "d"]);
        let body = log.reading(Some(start)).body(whole.clone());
        assert_eq!(body["full"], true);
        assert_eq!(body["since"], json!(start));
        assert_eq!(ids(&body["items"]), ["a", "b", "c", "d"]);
        assert_eq!(body.get("added"), None);

        assert!(log.reading(Some(start - 1)).full(), "from before a restart");
        assert!(log.reading(Some(log.version() + 1)).full(), "ahead");
        let body = log.reading(None).body(whole);
        assert_eq!(
            (&body["full"], &body["since"]),
            (&json!(true), &Value::Null)
        );

        let before = log.version();
        log.replaced();
        assert!(
            log.reading(Some(before)).full(),
            "replaced: no record before"
        );
        assert!(!log.reading(Some(log.version())).full());
    }

    #[test]
    fn if_none_match_with_the_versions_etag_answers_304_until_the_collection_changes() {
        let log = Collection::new("standin-digest");
        let reading = log.reading(None);
        let etag = format!("W/\"standin-digest-{}\"", log.version());
        let res = reading.respond(reading.body(items(&["digest"])));
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()[header::ETAG], etag.as_str());
        assert_eq!(res.headers()[header::CACHE_CONTROL], "private, no-cache");
        assert_eq!(res.headers()[header::VARY], "accept-encoding");
        assert!(
            !crate::ui::caching::taggable(&res),
            "the body-hash ETag (#3183) leaves the version's alone"
        );

        assert!(reading.not_modified(&HeaderMap::new()).is_none());
        assert!(
            reading
                .not_modified(&if_none_match("W/\"other\""))
                .is_none()
        );
        for asked in [etag.clone(), etag.trim_start_matches("W/").to_owned()] {
            let res = log.reading(Some(1)).not_modified(&if_none_match(&asked));
            let res = res.expect("the page has this version, whatever it asks since");
            assert_eq!(res.status(), StatusCode::NOT_MODIFIED);
            assert_eq!(res.headers()[header::ETAG], etag.as_str());
            assert_eq!(res.headers()[header::CACHE_CONTROL], "private, no-cache");
        }

        log.record([("digest", Change::Changed)]);
        let after = log.reading(None);
        assert!(
            after.not_modified(&if_none_match(&etag)).is_none(),
            "changed"
        );
    }

    #[test]
    fn fields_changed_moves_the_version_with_no_item_listed() {
        let log = Collection::new("inbox");
        log.record([("a", Change::Added)]);
        let seen = log.version();
        let event = log.fields_changed();
        assert_eq!(
            (&event["version"], &event["changes"], &event["truncated"]),
            (&json!(seen + 1), &json!([]), &json!(false))
        );
        let reading = log.reading(Some(seen));
        assert!(!reading.full(), "the record still answers since");
        let body = reading.body(items(&["a"]));
        assert_eq!(
            (&body["added"], &body["changed"], &body["removed"]),
            (&json!([]), &json!([]), &json!([]))
        );
        let etag = format!("W/\"inbox-{seen}\"");
        assert!(
            reading.not_modified(&if_none_match(&etag)).is_none(),
            "the old version's ETag no longer matches"
        );
        log.record([("a", Change::Changed)]);
        let body = log.reading(Some(seen)).body(items(&["a"]));
        assert_eq!(ids(&body["changed"]), ["a"]);
    }

    #[test]
    fn a_kept_collection_starts_after_every_version_its_last_start_gave() {
        let dir = tempfile::tempdir().unwrap();
        // The clock went back an hour since the last start, which saved a version ahead of it.
        let now = 1_738_324_800_000;
        let ahead = now + 3_600_000;
        std::fs::write(dir.path().join("inbox.version"), ahead.to_string()).unwrap();
        let first = Collection::kept_in("inbox", dir.path(), now);
        assert!(
            first.version() >= ahead,
            "starts at the version kept, not the time"
        );
        first.record([("a", Change::Added)]);
        let given = first.version();
        drop(first);
        assert!(
            Collection::kept_in("inbox", dir.path(), now).version() > given,
            "a restart, the clock still behind, starts after every version given"
        );

        // A start that records more changes than it kept room for keeps room again first.
        let file = dir.path().join("standin-log.version");
        std::fs::write(&file, ahead.to_string()).unwrap();
        let busy = Collection::open("standin-log", DEFAULT_CAPACITY, Some((file, 2)), now);
        for i in 0..5 {
            busy.record([(format!("m{i}"), Change::Added)]);
        }
        busy.fields_changed();
        busy.replaced();
        let given = busy.version();
        assert_eq!(given, ahead + 7);
        drop(busy);
        assert!(Collection::kept_in("standin-log", dir.path(), now).version() > given);
    }

    #[test]
    fn since_takes_a_whole_number_or_nothing() {
        let since = |text: Option<&str>| Since {
            since: text.map(str::to_owned),
        };
        assert_eq!(since(None).version().unwrap(), None);
        assert_eq!(since(Some("")).version().unwrap(), None);
        assert_eq!(since(Some("42")).version().unwrap(), Some(42));
        for bad in ["-1", "4.2", "abc"] {
            let (status, Json(error)) = since(Some(bad)).version().unwrap_err();
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert!(error["error"].as_str().unwrap().contains("since"), "{bad}");
        }
    }
}
