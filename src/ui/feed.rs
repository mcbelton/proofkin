//! The activity feed by pages (#3182): `GET /api/feed` answers the feed's items newest first,
//! a page at a time, as every paged list does (see [`super::pages`]): `limit`, `cursor`, `q`
//! (words of an item's text or sender) and the filters `kind` and `level`, with `total` and
//! `next`. It has no whole answer: asked for none of them, it answers its first page.
//!
//! The feed is a [`Collection`] (#3181): each item added, and each trimmed or pruned, moves its
//! version, so `?since=<version>` answers only what changed, and the `ETag` names the version
//! and the query, so the same page asked again gets `304 Not Modified` while the feed is the
//! same. An item added is told by the `feed` event, which carries it and the version it made
//! (the items it trimmed past [`FEED_LIMIT`] go in that version too); items pruned as their
//! peer is ignored, by a `collection` event naming them (see [`retain`]).

use std::collections::{HashMap, VecDeque};

use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::Value;

use super::pages::{Page, filter, keeps};
use super::versioned::{Change, Collection, Since};
use super::{ApiError, AppState, FEED_LIMIT};

/// The feed's filters.
const FILTERS: [&str; 2] = ["kind", "level"];
/// The kinds of item the feed has.
const KINDS: [&str; 2] = ["system", "chat"];
/// The levels of the feed's system items.
const LEVELS: [&str; 6] = ["info", "warn", "error", "task", "join", "leave"];

/// What the feed's filters keep: each `None` keeps every item.
struct Filters {
    kinds: Option<Vec<String>>,
    levels: Option<Vec<String>>,
}

impl Filters {
    /// The filters `query` names, refused naming the filter with a value it doesn't know.
    fn of(query: &HashMap<String, String>) -> Result<Self, ApiError> {
        Ok(Self {
            kinds: filter(query, "kind", Some(&KINDS))?,
            levels: filter(query, "level", Some(&LEVELS))?,
        })
    }

    fn keep(&self, item: &Value) -> bool {
        let text = |field: &str| item[field].as_str().unwrap_or_default();
        keeps(&self.kinds, text("kind")) && keeps(&self.levels, text("level"))
    }
}

/// The fields of `item` a search looks in: its text and who sent it.
fn searched(item: &Value) -> impl Iterator<Item = &str> {
    ["text", "from", "shown_as", "display_name"]
        .into_iter()
        .filter_map(|field| item[field].as_str())
}

/// Item `item`'s id.
fn id_of(item: &Value) -> u64 {
    item["id"].as_u64().unwrap_or(0)
}

/// Adds `item` (its `id` set) to `feed`, trimming its oldest past [`FEED_LIMIT`], and records
/// the change in `changes`: the version after it. Call it with the feed locked.
pub(super) fn push(feed: &mut VecDeque<Value>, changes: &Collection, item: Value) -> u64 {
    let mut changed = vec![(id_of(&item).to_string(), Change::Added)];
    feed.push_back(item);
    while feed.len() > FEED_LIMIT {
        if let Some(old) = feed.pop_front() {
            changed.push((id_of(&old).to_string(), Change::Removed));
        }
    }
    changes.record(changed);
    changes.version()
}

/// Drops the items of `feed` that `keep` refuses, and records them in `changes` as removed:
/// the event to send the open pages once the feed is unlocked, none when none was dropped.
/// Call it with the feed locked.
#[must_use = "the open pages hear of the items dropped by the event"]
pub(super) fn retain(
    feed: &mut VecDeque<Value>,
    changes: &Collection,
    mut keep: impl FnMut(&Value) -> bool,
) -> Option<Value> {
    let mut removed = Vec::new();
    feed.retain(|item| {
        let kept = keep(item);
        if !kept {
            removed.push((id_of(item).to_string(), Change::Removed));
        }
        kept
    });
    changes.record(removed)
}

/// What `query` gets of `feed` (oldest first, as kept), whose changes `changes` records, for a
/// request with `headers`.
fn respond(
    feed: &VecDeque<Value>,
    changes: &Collection,
    query: &HashMap<String, String>,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let since = Since::of(query).version()?;
    let page = Page::of(query, &FILTERS, since)?;
    let filters = Filters::of(query)?;
    let mut reading = changes.reading(since);
    page.shape(&mut reading);
    if let Some(res) = reading.not_modified(headers) {
        return Ok(res);
    }
    let kept: Vec<(String, &Value)> = feed
        .iter()
        .rev()
        .filter(|item| filters.keep(item) && page.matches(searched(item)))
        .map(|item| (id_of(item).to_string(), item))
        .collect();
    Ok(reading.respond(page.body(&reading, kept, Value::clone)))
}

/// `GET /api/feed` (see the module).
pub(super) async fn list(
    State(s): State<AppState>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let feed = s.feed.lock().unwrap();
    respond(&feed, &s.feed_changes, &query, &headers)
}

/// The feed's newest page as `GET /api/state` has it (#3182): its items oldest first, as the
/// page draws them, and `{total, next, limit, version}`, `next` the cursor `GET /api/feed`
/// takes for the items before them (null when the page holds the whole feed). Call it with the
/// feed locked.
pub(super) fn first_page(
    feed: &VecDeque<Value>,
    changes: &Collection,
) -> Result<(Value, Value), ApiError> {
    let page = Page::of(&HashMap::new(), &FILTERS, None)?;
    let newest = feed
        .iter()
        .rev()
        .map(|item| (id_of(item).to_string(), item))
        .collect();
    let slice = page.slice(newest);
    let items: Vec<Value> = slice
        .items
        .into_iter()
        .rev()
        .map(|(_, item)| item.clone())
        .collect();
    let mut about = serde_json::json!({ "version": changes.version() });
    page.fill(&mut about, slice.total, slice.next);
    Ok((Value::Array(items), about))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{StatusCode, header};
    use serde_json::json;

    fn system(level: &str, text: &str) -> Value {
        json!({ "kind": "system", "level": level, "text": text })
    }

    /// A feed of `n` items, ids 1 to `n`, each `text n`, a warning every third.
    fn fed(n: u64) -> (VecDeque<Value>, Collection) {
        let (mut feed, changes) = (VecDeque::new(), Collection::new("feed"));
        for id in 1..=n {
            let level = if id.is_multiple_of(3) { "warn" } else { "info" };
            let mut item = system(level, &format!("text {id}"));
            item["id"] = json!(id);
            push(&mut feed, &changes, item);
        }
        (feed, changes)
    }

    /// The status, `ETag` and body of what `pairs` get, sent with `etag` as `If-None-Match`.
    fn get(
        feed: &VecDeque<Value>,
        changes: &Collection,
        pairs: &[(&str, &str)],
        etag: Option<&str>,
    ) -> (StatusCode, String, Value) {
        let query: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        let mut headers = HeaderMap::new();
        if let Some(etag) = etag {
            headers.insert(header::IF_NONE_MATCH, etag.parse().unwrap());
        }
        let res = match respond(feed, changes, &query, &headers) {
            Ok(res) => res,
            Err((status, axum::Json(error))) => return (status, String::new(), error),
        };
        let status = res.status();
        let tag = res.headers()[header::ETAG].to_str().unwrap().to_owned();
        let bytes = futures_util::FutureExt::now_or_never(axum::body::to_bytes(
            res.into_body(),
            usize::MAX,
        ))
        .unwrap()
        .unwrap();
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        (status, tag, body)
    }

    fn ids(list: &Value) -> Vec<u64> {
        list.as_array().unwrap().iter().map(id_of).collect()
    }

    /// The state's feed (#3182) is the newest page, oldest first, and its `next` is the cursor
    /// `GET /api/feed` takes for the items just before it; a feed of one page has none.
    #[test]
    fn the_states_first_page_is_the_newest_oldest_first_with_the_cursor_to_the_earlier() {
        let (feed, changes) = fed(45);
        let (items, about) = first_page(&feed, &changes).unwrap();
        assert_eq!(ids(&items), (16..=45).collect::<Vec<_>>());
        assert_eq!(
            (about["total"].clone(), about["limit"].clone()),
            (json!(45), json!(30))
        );
        assert_eq!(about["version"], json!(changes.version()));
        let cursor = about["next"].as_str().unwrap();
        let (_, _, earlier) = get(&feed, &changes, &[("cursor", cursor)], None);
        assert_eq!(ids(&earlier["items"]), (1..=15).rev().collect::<Vec<_>>());
        assert_eq!(earlier["next"], Value::Null);

        let (short, short_changes) = fed(5);
        let (items, about) = first_page(&short, &short_changes).unwrap();
        assert_eq!(ids(&items), (1..=5).collect::<Vec<_>>());
        assert_eq!(about["next"], Value::Null);
    }

    #[test]
    fn the_feed_pages_newest_first_30_by_default_and_the_cursor_walks_every_item_once() {
        let (feed, changes) = fed(75);
        let (status, _, first) = get(&feed, &changes, &[], None);
        assert_eq!(status, StatusCode::OK);
        assert_eq!(ids(&first["items"]), (46..=75).rev().collect::<Vec<_>>());
        assert_eq!(
            (first["total"].clone(), first["limit"].clone()),
            (json!(75), json!(30))
        );
        assert!(first["next"].is_string(), "{}", first["next"]);
        assert_eq!(first["version"], json!(changes.version()));

        let mut seen = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut pairs = vec![("limit", "20")];
            if let Some(cursor) = &cursor {
                pairs.push(("cursor", cursor.as_str()));
            }
            let (_, _, page) = get(&feed, &changes, &pairs, None);
            assert!(page["items"].as_array().unwrap().len() <= 20);
            seen.extend(ids(&page["items"]));
            match page["next"].as_str() {
                Some(next) => cursor = Some(next.to_owned()),
                None => break,
            }
        }
        assert_eq!(seen, (1..=75).rev().collect::<Vec<_>>());

        let (long, long_changes) = fed(150);
        let (_, _, most) = get(&long, &long_changes, &[("limit", "1000")], None);
        assert_eq!(
            most["items"].as_array().unwrap().len(),
            super::super::pages::MAX_LIMIT
        );
        for (bad, field) in [
            (vec![("limit", "0")], json!("limit")),
            (vec![("cursor", "x")], json!("cursor")),
            (vec![("since", "x")], Value::Null),
            (vec![("kind", "nope")], json!("kind")),
            (vec![("since", "1"), ("cursor", "3.YQ")], json!("cursor")),
        ] {
            let (status, _, error) = get(&feed, &changes, &bad, None);
            assert_eq!(status, StatusCode::BAD_REQUEST, "{bad:?}");
            assert!(error["error"].is_string(), "{bad:?}");
            assert_eq!(error["field"], field, "{bad:?}");
        }
    }

    #[test]
    fn the_feed_is_searched_and_filtered_on_the_server() {
        let (mut feed, changes) = fed(30);
        let mut chat = json!({ "kind": "chat", "from": "Ada", "text": "Deploy done", "id": 31 });
        chat["self"] = json!(false);
        push(&mut feed, &changes, chat);
        let (_, _, warnings) = get(&feed, &changes, &[("level", "warn")], None);
        assert_eq!(
            ids(&warnings["items"]),
            (1..=10).rev().map(|n| n * 3).collect::<Vec<_>>()
        );
        assert_eq!(warnings["total"], 10);
        let (_, _, found) = get(&feed, &changes, &[("q", "TEXT 2")], None);
        assert_eq!(
            ids(&found["items"]),
            vec![29, 28, 27, 26, 25, 24, 23, 22, 21, 20, 12, 2]
        );
        let (_, _, chats) = get(&feed, &changes, &[("kind", "chat"), ("q", "ada")], None);
        assert_eq!(ids(&chats["items"]), vec![31]);
        assert_eq!(chats["total"], 1);
    }

    #[test]
    fn since_answers_the_newest_pages_changes_and_its_etag_gets_a_304_until_the_feed_changes() {
        let (mut feed, changes) = fed(40);
        let (_, tag, first) = get(&feed, &changes, &[("limit", "10")], None);
        let version = first["version"].as_u64().unwrap().to_string();
        let (status, again, body) = get(&feed, &changes, &[("limit", "10")], Some(&tag));
        assert_eq!(
            (status, again.as_str(), body),
            (StatusCode::NOT_MODIFIED, tag.as_str(), Value::Null)
        );
        // Another page has another tag, at the same version.
        let (status, other, _) = get(&feed, &changes, &[("limit", "5")], Some(&tag));
        assert_eq!(status, StatusCode::OK);
        assert_ne!(other, tag);

        let mut item = system("info", "text 41");
        item["id"] = json!(41);
        push(&mut feed, &changes, item);
        let event = retain(&mut feed, &changes, |item| id_of(item) != 39);
        let event = event.expect("a pruned item is told of");
        assert_eq!(
            (&event["collection"], &event["changes"]),
            (&json!("feed"), &json!([{ "id": "39", "kind": "removed" }]))
        );
        assert_eq!(event["version"], json!(changes.version()));
        assert_eq!(retain(&mut feed, &changes, |_| true), None, "none pruned");
        let asked = [("limit", "10"), ("since", version.as_str())];
        let (status, tag2, delta) = get(&feed, &changes, &asked, Some(&tag));
        assert_eq!(status, StatusCode::OK);
        assert_ne!(tag2, tag);
        assert_eq!(delta["full"], false);
        assert_eq!(ids(&delta["added"]), vec![41]);
        assert_eq!(delta["removed"], json!(["39"]));
        assert_eq!(delta["total"], 40);
        assert_eq!(delta["version"], json!(changes.version()));

        // More added than a page holds: the newest page, whole.
        for id in 42..=60 {
            let mut item = system("info", &format!("text {id}"));
            item["id"] = json!(id);
            push(&mut feed, &changes, item);
        }
        let (_, _, whole) = get(&feed, &changes, &asked, None);
        assert_eq!(whole["full"], true);
        assert_eq!(ids(&whole["items"]), (51..=60).rev().collect::<Vec<_>>());
        assert!(whole["next"].is_string());
    }

    #[test]
    fn items_trimmed_past_the_feeds_limit_are_recorded_as_removed() {
        let (mut feed, changes) = fed(FEED_LIMIT as u64);
        let version = changes.version().to_string();
        let mut item = system("info", "newest");
        let newest = FEED_LIMIT as u64 + 1;
        item["id"] = json!(newest);
        let after = push(&mut feed, &changes, item);
        assert_eq!(after, changes.version());
        assert_eq!(feed.len(), FEED_LIMIT);
        let (_, _, delta) = get(&feed, &changes, &[("since", version.as_str())], None);
        assert_eq!(ids(&delta["added"]), vec![newest]);
        assert_eq!(delta["removed"], json!(["1"]));
        assert_eq!(delta["total"], FEED_LIMIT);
    }
}
