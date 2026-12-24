//! The Inbox's requests as a collection the page keeps in step by its changes (#3181, see
//! [`super::versioned`]), named `inbox`, one item per request, by its ID.
//!
//! The requests change in many places: the sources' looks, triage and the handlers in this
//! agent, the Inbox's routes, and `proofkin inbox` commands in other processes. So the changes
//! aren't recorded where they are made: each read of the Inbox (see [`InboxChanges::sync`])
//! compares each request as the API shows it with the last read's, by a hash of its JSON, and
//! records the requests added, changed and removed since, or that only the answer's other
//! fields changed (its counts, sources, kinds) or what the handlers did (their runs and
//! follows, which pages read with the Inbox, see [`handled`]). A read starts with its turn,
//! before it reads a file, and one older than the last read synced answers from that one
//! instead: the version never goes back to older files.
//!
//! What reads the Inbox: `GET /api/inbox` before it answers, so an answer is never older than
//! its version; the routes that change a request, once they did (see
//! [`super::inbox::changed`]); and, while a page listens on `/api/events`, a watch that looks
//! at the Inbox's files each [`TICK`] and reads them when one changed, when a snooze ended
//! (its request comes back to the list), and each [`RESYNC`] anyway (see [`watch`]). Then a
//! new request moves one event and that request's data, not the whole Inbox.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Map, Value, json};

use super::AppState;
use super::versioned::{Change, Collection, Reading};
use crate::profile::Profile;
use crate::repo_account::RepoAccounts;

/// The collection's name, in its answers, events and `ETag`.
pub(super) const NAME: &str = "inbox";
/// How often the watch looks at the Inbox's files while a page listens.
const TICK: Duration = Duration::from_secs(1);
/// How often the watch reads the Inbox while a page listens, though no file seemed to change:
/// a change within a file's time stamp's resolution that kept its length.
const RESYNC: Duration = Duration::from_secs(60);

/// The Inbox as one read found it.
pub(super) struct Listing {
    /// Each request by its ID, as the API shows it, in the Inbox's order: those snoozed now
    /// too, with their `snoozed` set.
    pub items: Vec<(String, Value)>,
    /// The answer's fields besides the requests: `on`, `counts`, `tallies`, `sources`...
    pub fields: Map<String, Value>,
    /// When the first snooze that holds now ends, in seconds since the Unix epoch: its request
    /// comes back to the list then.
    pub snooze_ends: Option<u64>,
    /// A hash of what the handlers did, which `/api/inbox/runs` and `/api/inbox/follows`
    /// answer and no event of their own tells of: it changing moves the version as the other
    /// fields do, so the open pages read those again too (see [`handled`]).
    pub handled: u64,
}

/// A hash of the files the Inbox's handlers write as they work: their runs, with the proposals
/// that wait for the owner, their follows, and the handlers themselves, which their runs are
/// shown with. A file that can't be read hashes as missing.
pub(super) fn handled(profile: &Profile) -> u64 {
    use crate::inbox::actions::{Follows, Handlers, Runs};
    let files: Vec<Option<Vec<u8>>> = [
        Runs::path(profile),
        Follows::path(profile),
        Handlers::path(profile),
    ]
    .iter()
    .map(|path| std::fs::read(path).ok())
    .collect();
    hash_of(&files)
}

/// The Inbox's version, and the last read it was synced with.
pub(super) struct InboxChanges {
    collection: Collection,
    turns: AtomicU64,
    synced: Mutex<Synced>,
}

#[derive(Default)]
struct Synced {
    /// The turn of the read synced last: 0 before the first.
    turn: u64,
    listing: Option<Arc<Listing>>,
    /// Each request's hash in `listing`, by its ID.
    items: HashMap<String, u64>,
    /// The hash of `listing`'s other fields.
    fields: u64,
}

/// A read's place in line, taken before it reads anything.
#[derive(Debug, Clone, Copy)]
pub(super) struct Turn(u64);

/// What a read of the Inbox answers.
pub(super) struct Answer {
    /// The event that tells the open pages what changed, if anything did.
    pub event: Option<Value>,
    pub reading: Reading,
    /// The Inbox at `reading`'s version.
    pub listing: Arc<Listing>,
    since: Option<u64>,
}

fn hash_of(value: &impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

impl InboxChanges {
    /// The Inbox's version, kept in folder `dir` for its next start, if given (see
    /// [`Collection::kept_in`]).
    pub fn new(dir: Option<&Path>, now: u64) -> Self {
        Self {
            collection: dir.map_or_else(
                || Collection::at(NAME, now),
                |dir| Collection::kept_in(NAME, dir, now),
            ),
            turns: AtomicU64::new(0),
            synced: Mutex::default(),
        }
    }

    /// A read's turn: take it before reading the Inbox's files.
    pub fn turn(&self) -> Turn {
        Turn(self.turns.fetch_add(1, Ordering::SeqCst) + 1)
    }

    /// Syncs the version with `listing`, read in its `turn`: records what changed since the
    /// last read synced, unless that one was read later, and answers a request for the changes
    /// since `since` from the newer of the two. The first read of the agent records nothing:
    /// every version before it is from before the agent started.
    pub fn sync(&self, turn: Turn, listing: Listing, since: Option<u64>) -> Answer {
        let listing = Arc::new(listing);
        let mut synced = self.synced.lock().unwrap();
        let mut event = None;
        if turn.0 > synced.turn {
            let items: HashMap<String, u64> = listing
                .items
                .iter()
                .map(|(id, item)| (id.clone(), hash_of(&item.to_string())))
                .collect();
            let fields = hash_of(&(
                Value::Object(listing.fields.clone()).to_string(),
                listing.handled,
            ));
            if let Some(before) = &synced.listing {
                let mut changes: Vec<(String, Change)> = listing
                    .items
                    .iter()
                    .filter_map(|(id, _)| match synced.items.get(id) {
                        None => Some((id.clone(), Change::Added)),
                        Some(was) if *was != items[id] => Some((id.clone(), Change::Changed)),
                        Some(_) => None,
                    })
                    .collect();
                changes.extend(
                    before
                        .items
                        .iter()
                        .filter(|(id, _)| !items.contains_key(id))
                        .map(|(id, _)| (id.clone(), Change::Removed)),
                );
                event = self.collection.record(changes).or_else(|| {
                    (fields != synced.fields).then(|| self.collection.fields_changed())
                });
                if let (Some(event), Some(counts)) = (&mut event, listing.fields.get("attention")) {
                    event["inbox_counts"] = counts.clone();
                }
            }
            *synced = Synced {
                turn: turn.0,
                listing: Some(listing.clone()),
                items,
                fields,
            };
        }
        let reading = self.collection.reading(since);
        let listing = synced.listing.clone().unwrap_or(listing);
        Answer {
            event,
            reading,
            listing,
            since,
        }
    }

    /// When the first snooze of the last read synced ends, in seconds since the Unix epoch.
    fn snooze_ends(&self) -> Option<u64> {
        let synced = self.synced.lock().unwrap();
        synced.listing.as_ref().and_then(|l| l.snooze_ends)
    }
}

impl Answer {
    /// The `200` answer's body. Asked `since` a version, as [`super::versioned`] says, with the
    /// Inbox's other fields beside it. Asked no `since`, the whole Inbox as it was answered
    /// before it had versions: the requests not snoozed now in `requests` and those snoozed in
    /// `snoozed`, with `collection`, `version`, `since` (null) and `full` (true), and no
    /// `items`, so a page that doesn't keep the Inbox by its version reads each request once.
    pub fn body(&self) -> Value {
        let mut body = match self.since {
            Some(_) => self.reading.body(self.listing.items.iter().cloned()),
            None => {
                let (snoozed, shown): (Vec<&Value>, Vec<&Value>) = self
                    .listing
                    .items
                    .iter()
                    .map(|(_, item)| item)
                    .partition(|item| !item["snoozed"].is_null());
                json!({
                    "collection": NAME,
                    "version": self.reading.version(),
                    "since": null,
                    "full": true,
                    "requests": shown,
                    "snoozed": snoozed,
                })
            }
        };
        for (field, value) in &self.listing.fields {
            body[field] = value.clone();
        }
        body
    }
}

/// The files an Inbox's answer is read from, each with when it last changed and its length:
/// those in the Inbox's folder, the profile's settings (the owner's mail domain), its
/// repositories' accounts and the stand-in's settings (the kinds triage knows).
type Stamps = Vec<(PathBuf, Option<SystemTime>, u64)>;

fn stamps(profile: &Profile) -> Stamps {
    let mut paths: Vec<PathBuf> = match std::fs::read_dir(profile.inbox_dir()) {
        Ok(entries) => entries
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .collect(),
        // None yet, or unreadable: a read of the Inbox says why, if anything is wrong.
        Err(_) => Vec::new(),
    };
    paths.sort();
    paths.extend([
        profile.dir.join("profile.json"),
        RepoAccounts::path(&profile.dir),
        profile.standin_path(),
    ]);
    paths
        .into_iter()
        .map(|path| {
            let meta = std::fs::metadata(&path).ok();
            let modified = meta.as_ref().and_then(|meta| meta.modified().ok());
            let len = meta.map_or(0, |meta| meta.len());
            (path, modified, len)
        })
        .collect()
}

/// Watches the Inbox's files while a page listens on `/api/events`, and tells it what changed
/// (see the module's doc). A digital worker has no Inbox: there is nothing to watch.
pub(super) fn watch(s: &AppState) {
    if s.info.profile.config.owner.is_some() {
        return;
    }
    let weak = Arc::downgrade(s);
    let agent = s.agent.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut seen: Option<Stamps> = None;
        let mut read_at: Option<Instant> = None;
        let mut said: Option<String> = None;
        loop {
            tokio::select! {
                () = agent.wait_stopped() => return,
                _ = tick.tick() => {}
            }
            let Some(s) = weak.upgrade() else { return };
            if s.tx.receiver_count() == 0 {
                // No page listens: the next one reads the Inbox, which syncs it.
                continue;
            }
            let was = seen.take();
            let due = read_at.is_none_or(|at| at.elapsed() >= RESYNC);
            let looked = tokio::task::spawn_blocking(move || look(&s, was, due)).await;
            let (stamps, read) = match looked {
                Ok(looked) => looked,
                Err(e) => {
                    eprintln!("Inbox: watching its changes failed: {e}");
                    continue;
                }
            };
            seen = Some(stamps);
            match read {
                None => {}
                Some(Ok(())) => {
                    read_at = Some(Instant::now());
                    said = None;
                }
                Some(Err(why)) => {
                    // Tried again once a file changes, or at the next resync.
                    read_at = Some(Instant::now());
                    if said.as_ref() != Some(&why) {
                        eprintln!("Inbox: reading its changes failed: {why}");
                        said = Some(why);
                    }
                }
            }
        }
    });
}

/// One look of [`watch`]: the files' stamps, and the read of the Inbox it made, if one was
/// `due`, a file changed since `seen` or a snooze ended.
fn look(s: &AppState, seen: Option<Stamps>, due: bool) -> (Stamps, Option<Result<(), String>>) {
    let now = stamps(&s.info.profile);
    let ended = s
        .inbox_changes
        .snooze_ends()
        .is_some_and(|end| s.clock.secs() >= end);
    if !due && !ended && seen.as_ref() == Some(&now) {
        return (now, None);
    }
    (now, Some(super::inbox::sync(s)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listing(items: &[(&str, &str)], sources: &str) -> Listing {
        Listing {
            items: items
                .iter()
                .map(|(id, text)| (id.to_string(), json!({ "id": id, "text": text })))
                .collect(),
            fields: Map::from_iter([("sources".to_owned(), json!(sources))]),
            snooze_ends: None,
            handled: 0,
        }
    }

    /// Each read compares each request with the last read's: one new request is one event,
    /// and the changes since answer that request alone; a change of the other fields alone
    /// moves the version too, with no request listed; an older read synced after a newer one
    /// answers from the newer one and records nothing, so the version never goes back.
    #[test]
    fn each_read_records_the_requests_that_changed_since_the_last_one() {
        let inbox = InboxChanges::new(None, 100);
        let first = inbox.sync(
            inbox.turn(),
            listing(&[("a", "hi"), ("b", "yo")], "x"),
            None,
        );
        assert_eq!(
            first.event, None,
            "the first read is where the version starts"
        );
        let seen = first.reading.version();

        let same = inbox.sync(
            inbox.turn(),
            listing(&[("a", "hi"), ("b", "yo")], "x"),
            None,
        );
        assert_eq!(same.event, None, "nothing changed");
        assert_eq!(same.reading.version(), seen);

        let older = inbox.turn();
        let newer = inbox.turn();
        let read = listing(&[("c", "new"), ("a", "hi!")], "x");
        let event = inbox.sync(newer, read, Some(seen)).event.unwrap();
        assert_eq!(
            event,
            json!({
                "type": "collection",
                "collection": "inbox",
                "version": seen + 1,
                "changes": [
                    { "id": "c", "kind": "added" },
                    { "id": "a", "kind": "changed" },
                    { "id": "b", "kind": "removed" },
                ],
                "truncated": false,
            })
        );
        let stale = inbox.sync(older, listing(&[("a", "hi"), ("b", "yo")], "x"), Some(seen));
        assert_eq!(stale.event, None, "an older read records nothing");
        assert_eq!(stale.reading.version(), seen + 1);
        let body = stale.body();
        assert_eq!(body["added"], json!([{ "id": "c", "text": "new" }]));
        assert_eq!(body["changed"], json!([{ "id": "a", "text": "hi!" }]));
        assert_eq!(body["removed"], json!(["b"]));
        assert_eq!(body["sources"], "x", "with the other fields");

        let event = inbox
            .sync(
                inbox.turn(),
                listing(&[("c", "new"), ("a", "hi!")], "y"),
                None,
            )
            .event
            .unwrap();
        assert_eq!(
            (&event["version"], &event["changes"], &event["truncated"]),
            (&json!(seen + 2), &json!([]), &json!(false)),
            "only the other fields changed"
        );
    }
}
