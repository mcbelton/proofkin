//! Pages of a long list the web UI reads (#3182): the Inbox's requests, the stand-in's log and
//! its queue, the activity feed and a lead session's messages; the evidence runs take the same
//! parameters (see [`super::runs::RunsQuery`]). A list answered whole grows with its owner's
//! history, and each read moves all of it: a page asks for `limit` items at a time, the server
//! filters and searches the list, and each item is the row's summary, its details read one at
//! a time.
//!
//! # The query
//!
//! A request pages its list when it names any of `limit`, `cursor`, `q` or one of the list's
//! filters; without them, the list answers whole, as before (the activity feed, new with its
//! pages, answers its first page).
//!
//! - `limit`: how many items a page has, [`DEFAULT_LIMIT`] when not given, [`MAX_LIMIT`] at
//!   most (more is cut to it). Not a whole number above 0: refused naming `limit`.
//! - `cursor`: where the page starts, as the last page's `next` said; the first page without
//!   it. A cursor names the last item the page before ended with, and the next page starts
//!   right after it, so an item removed or added before it since skips none; when that item
//!   is gone, the page starts again from the list's first item, repeating the items already
//!   seen rather than skipping one (where it was says nothing of what else went before it).
//!   One the server didn't give: refused naming `cursor`. A `cursor` with `since` is refused
//!   too: the changes since a version are of the whole filtered list, not of one page.
//! - `q`: a search, every word of which an item must have (case aside) in the fields the list
//!   searches.
//! - The list's filters, each a comma-separated list of the values it keeps: a value the
//!   filter doesn't know is refused naming the filter.
//!
//! # The answer
//!
//! A collection's answer (see [`super::versioned`]): without `since`, or when the collection
//! can't answer it, the page in `items` (`full: true`), with `total`, how many items the
//! filters and the search keep, `next`, the next page's `cursor`, or null on the last page,
//! and `limit`. With `since` it can answer, the changes since of the whole filtered list
//! (`added`, `changed`, `removed`: an item the filters no longer keep is removed), with
//! `total` and `limit`, and `next` null; but when more than `limit` of the items the filters
//! keep were added or changed, the first page whole (`full: true`), so a page's answer is never
//! longer than a page. The `ETag` adds the query's shape to the version (see
//! [`super::versioned::Reading::shape`]): a page answers `304` only to the same query. A list
//! that isn't a collection, such as a lead session's messages, answers its page with `total`,
//! `next` and `limit` beside its own fields.

use std::collections::{BTreeMap, HashMap};

use data_encoding::{BASE64URL_NOPAD, HEXLOWER};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::ApiError;
use super::standin::refused;
use super::versioned::Reading;

/// How many items a page has when the query doesn't say.
pub(super) const DEFAULT_LIMIT: usize = 30;
/// How many items a page has at most.
pub(super) const MAX_LIMIT: usize = 100;
/// The query parameters of every paged list.
const PAGING: [&str; 3] = ["limit", "cursor", "q"];

/// What a paged request asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Page {
    /// How many items the page has.
    pub limit: usize,
    cursor: Option<Cursor>,
    /// The search's words, in lower case: an item has every one.
    pub words: Vec<String>,
    /// The hash of the query's shape, for the `ETag`.
    shape: String,
}

/// Where a page starts: after the item `after`, which ended the page before.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Cursor {
    after: String,
}

impl Cursor {
    fn encode(after: &str) -> String {
        BASE64URL_NOPAD.encode(after.as_bytes())
    }

    fn decode(text: &str) -> Option<Self> {
        let after = BASE64URL_NOPAD.decode(text.as_bytes()).ok()?;
        let after = String::from_utf8(after).ok().filter(|id| !id.is_empty())?;
        Some(Self { after })
    }
}

impl Page {
    /// The page `query` asks for, when it names any of the paging parameters or of `filters`,
    /// the list's other parameters that shape its answer; else `None`, the whole list. Refuses
    /// a bad `limit` or `cursor`, and a `cursor` asked with `since` a version.
    pub fn asked(
        query: &HashMap<String, String>,
        filters: &[&str],
        since: Option<u64>,
    ) -> Result<Option<Self>, ApiError> {
        let named = |key: &str| PAGING.contains(&key) || filters.contains(&key);
        if !query.keys().any(|key| named(key)) {
            return Ok(None);
        }
        Self::of(query, filters, since).map(Some)
    }

    /// The page `query` asks for, the first of [`DEFAULT_LIMIT`] items when it names none of
    /// the paging parameters: for a list that answers only by pages. Refuses as
    /// [`Page::asked`] does.
    pub fn of(
        query: &HashMap<String, String>,
        filters: &[&str],
        since: Option<u64>,
    ) -> Result<Self, ApiError> {
        let named = |key: &str| PAGING.contains(&key) || filters.contains(&key);
        let given = |key: &str| query.get(key).map(|v| v.trim()).filter(|v| !v.is_empty());
        let limit = match given("limit") {
            None => DEFAULT_LIMIT,
            Some(text) => match text.parse::<usize>() {
                Ok(0) | Err(_) => {
                    return Err(refused(
                        "limit",
                        format!("limit is how many items a page has, 1 to {MAX_LIMIT}"),
                    ));
                }
                Ok(limit) => limit.min(MAX_LIMIT),
            },
        };
        let cursor = match given("cursor") {
            None => None,
            Some(text) => Some(Cursor::decode(text).ok_or_else(|| {
                refused(
                    "cursor",
                    "cursor is the next page's, as the last page's next gave it",
                )
            })?),
        };
        if cursor.is_some() && since.is_some() {
            return Err(refused(
                "cursor",
                "the changes since a version are of the whole list, not of one page: ask \
                 since without a cursor",
            ));
        }
        let words = given("q")
            .map(|q| {
                q.to_lowercase()
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let shaped: BTreeMap<&str, &str> = query
            .iter()
            .filter(|(key, _)| key.as_str() != "limit" && named(key))
            .map(|(key, value)| (key.as_str(), value.trim()))
            .collect();
        let text = json!({ "limit": limit, "query": shaped }).to_string();
        let shape = HEXLOWER.encode(&Sha256::digest(text.as_bytes())[..8]);
        Ok(Self {
            limit,
            cursor,
            words,
            shape,
        })
    }

    /// Whether `fields` have each of the search's words, case aside.
    pub fn matches<'a>(&self, fields: impl IntoIterator<Item = &'a str>) -> bool {
        if self.words.is_empty() {
            return true;
        }
        let text = fields
            .into_iter()
            .collect::<Vec<_>>()
            .join("\n")
            .to_lowercase();
        self.words.iter().all(|word| text.contains(word.as_str()))
    }

    /// Adds the query's shape to `reading`'s `ETag`: call it before asking whether the request
    /// names it.
    pub fn shape(&self, reading: &mut Reading) {
        reading.shape(&self.shape);
    }

    /// The answer's body (see the module's doc) from the items the filters and the search
    /// keep, each with its ID, in the list's order, each shown in it as `show` makes it, such
    /// as its row's summary: only the items the answer has are shown.
    pub fn body<V>(
        &self,
        reading: &Reading,
        items: Vec<(String, V)>,
        show: impl Fn(V) -> Value,
    ) -> Value {
        let total = items.len();
        if let Some(listed) = reading.listed() {
            let changed = items
                .iter()
                .filter(|(id, _)| listed.contains(id.as_str()))
                .count();
            if changed <= self.limit {
                let mut body = reading.body(
                    items
                        .into_iter()
                        .filter(|(id, _)| listed.contains(id.as_str()))
                        .map(|(id, item)| (id, show(item))),
                );
                self.fill(&mut body, total, None);
                return body;
            }
            return self.body(&reading.whole(), items, show);
        }
        let page = self.slice(items);
        let mut body = reading.body(page.items.into_iter().map(|(id, item)| (id, show(item))));
        self.fill(&mut body, page.total, page.next);
        body
    }

    /// The page of `items` (each with its ID, in the list's order) the cursor and `limit` ask
    /// for, with how many there are and the next page's cursor.
    pub fn slice<V>(&self, items: Vec<(String, V)>) -> Slice<V> {
        let total = items.len();
        let start = match &self.cursor {
            None => 0,
            Some(cursor) => items
                .iter()
                .position(|(id, _)| *id == cursor.after)
                // Gone: from the first item again, as where it was can't say how many others
                // before it went too; repeating what was seen rather than skipping any.
                .map_or(0, |at| at + 1),
        };
        let end = (start + self.limit).min(total);
        let next = (end < total).then(|| Cursor::encode(&items[end - 1].0));
        let items = items.into_iter().skip(start).take(end - start).collect();
        Slice { items, total, next }
    }

    /// Puts a page's `total`, `next` and `limit` in `body`.
    pub fn fill(&self, body: &mut Value, total: usize, next: Option<String>) {
        body["total"] = json!(total);
        body["next"] = json!(next);
        body["limit"] = json!(self.limit);
    }
}

/// A page of a list (see [`Page::slice`]).
pub(super) struct Slice<V> {
    /// Its items, each with its ID.
    pub items: Vec<(String, V)>,
    /// How many items the list has.
    pub total: usize,
    /// The next page's cursor, none on the last page.
    pub next: Option<String>,
}

/// The values the filter `key` of `query` keeps, comma-separated, in lower case: `None` when
/// the query doesn't name it, or names no value. With `known`, a value not among them is
/// refused naming `key`.
pub(super) fn filter(
    query: &HashMap<String, String>,
    key: &str,
    known: Option<&[&str]>,
) -> Result<Option<Vec<String>>, ApiError> {
    let Some(text) = query.get(key) else {
        return Ok(None);
    };
    let values: Vec<String> = text
        .split(',')
        .map(|value| value.trim().to_lowercase())
        .filter(|value| !value.is_empty())
        .collect();
    if values.is_empty() {
        return Ok(None);
    }
    if let Some(known) = known
        && let Some(unknown) = values.iter().find(|value| !known.contains(&value.as_str()))
    {
        return Err(refused(
            key,
            format!(
                "{key} is one or more of {}, not {unknown:?}",
                known.join(", ")
            ),
        ));
    }
    Ok(Some(values))
}

/// Whether `value` is among `kept`, or `kept` keeps everything (`None`).
pub(super) fn keeps(kept: &Option<Vec<String>>, value: &str) -> bool {
    kept.as_ref()
        .is_none_or(|kept| kept.iter().any(|kept| kept.eq_ignore_ascii_case(value)))
}

/// `text` on one line, its runs of white space one space, cut to `max` characters with an
/// ellipsis: a row's preview.
pub(super) fn preview(text: &str, max: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= max {
        return line;
    }
    let cut: String = line.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

/// `GET path` from the web UI `s` over HTTP, as the page sends it, with `If-None-Match` set
/// to `etag`: its status, `ETag` and JSON.
#[cfg(test)]
pub(super) async fn http_get(
    s: &super::AppState,
    path: &str,
    etag: Option<&str>,
) -> (u16, String, Value) {
    let port = s.port.load(std::sync::atomic::Ordering::Relaxed);
    let client = crate::workiq::client::http_client_builder(std::time::Duration::from_secs(60))
        .unwrap()
        .no_proxy()
        .build()
        .unwrap();
    let mut request = client
        .get(format!("http://127.0.0.1:{port}{path}"))
        .bearer_auth(&s.token);
    if let Some(etag) = etag {
        request = request.header(axum::http::header::IF_NONE_MATCH, etag);
    }
    let reply = request.send().await.unwrap();
    let status = reply.status().as_u16();
    let tag = reply
        .headers()
        .get(axum::http::header::ETAG)
        .map(|v| v.to_str().unwrap().to_owned())
        .unwrap_or_default();
    let text = reply.text().await.unwrap();
    (
        status,
        tag,
        serde_json::from_str(&text).unwrap_or(Value::Null),
    )
}

#[cfg(test)]
mod tests {
    use super::super::versioned::Collection;
    use super::*;

    fn query(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn items(ids: &[&str]) -> Vec<(String, Value)> {
        ids.iter()
            .map(|id| (id.to_string(), json!({ "id": id })))
            .collect()
    }

    fn same(item: Value) -> Value {
        item
    }

    fn ids(list: &Value) -> Vec<&str> {
        list.as_array()
            .unwrap()
            .iter()
            .map(|item| item["id"].as_str().unwrap())
            .collect()
    }

    /// A query without the paging parameters or the list's filters asks for the whole list,
    /// as before; a `limit` is 30 when not given and 100 at most, and anything but a whole
    /// number above 0 is refused naming `limit`, as a cursor the server didn't give is naming
    /// `cursor`, and a cursor with `since`.
    #[test]
    fn a_page_is_asked_by_limit_cursor_search_or_a_filter_and_a_bad_one_is_refused() {
        let filters = ["state"];
        for whole in [query(&[]), query(&[("since", "4"), ("other", "x")])] {
            assert_eq!(Page::asked(&whole, &filters, None).unwrap(), None);
        }
        let limit = |q: &[(&str, &str)]| {
            Page::asked(&query(q), &filters, None)
                .unwrap()
                .unwrap()
                .limit
        };
        assert_eq!(limit(&[("q", "")]), DEFAULT_LIMIT);
        assert_eq!(limit(&[("state", "new")]), DEFAULT_LIMIT);
        assert_eq!(limit(&[("limit", "5")]), 5);
        assert_eq!(limit(&[("limit", "5000")]), MAX_LIMIT);
        for (q, field) in [
            (vec![("limit", "0")], "limit"),
            (vec![("limit", "-3")], "limit"),
            (vec![("limit", "ten")], "limit"),
            (vec![("cursor", "nope")], "cursor"),
            (vec![("cursor", "3.!!")], "cursor"),
        ] {
            let (status, body) = Page::asked(&query(&q), &filters, None).unwrap_err();
            assert_eq!((status.as_u16(), &body.0["field"]), (400, &json!(field)));
        }
        let cursor = Cursor::encode("c");
        let (status, body) =
            Page::asked(&query(&[("cursor", &cursor)]), &filters, Some(2)).unwrap_err();
        assert_eq!((status.as_u16(), &body.0["field"]), (400, &json!("cursor")));
    }

    /// Pages follow each other by `next` to the last, whose `next` is null, each with the
    /// filtered list's `total`. A cursor names the item the page before ended with: when an
    /// item before it is removed between two pages, the next page still starts right after
    /// it, repeating and skipping none; when that item itself is gone, from the first item
    /// again, repeating rather than skipping, even when others before it went too.
    #[test]
    fn pages_follow_by_their_cursor_and_an_item_removed_between_them_skips_none() {
        let list = Collection::new("list");
        let page = |q: &[(&str, &str)]| Page::asked(&query(q), &[], None).unwrap().unwrap();
        let all = items(&["a", "b", "c", "d", "e"]);
        let first = page(&[("limit", "2")]).body(&list.reading(None), all.clone(), same);
        assert_eq!(ids(&first["items"]), ["a", "b"]);
        assert_eq!((&first["total"], &first["limit"]), (&json!(5), &json!(2)));
        let next = first["next"].as_str().unwrap().to_owned();
        let second =
            page(&[("limit", "2"), ("cursor", &next)]).body(&list.reading(None), all, same);
        assert_eq!(ids(&second["items"]), ["c", "d"]);
        let last = second["next"].as_str().unwrap().to_owned();
        let third = page(&[("limit", "2"), ("cursor", &last)]).body(
            &list.reading(None),
            items(&["a", "b", "c", "d", "e"]),
            same,
        );
        assert_eq!(ids(&third["items"]), ["e"]);
        assert_eq!(third["next"], Value::Null);

        let fewer = page(&[("limit", "2"), ("cursor", &next)]).body(
            &list.reading(None),
            items(&["b", "c", "d", "e"]),
            same,
        );
        assert_eq!(
            ids(&fewer["items"]),
            ["c", "d"],
            "a removed before: none skipped"
        );
        assert_eq!(fewer["total"], 4);
        let gone = page(&[("limit", "2"), ("cursor", &next)]).body(
            &list.reading(None),
            items(&["a", "c", "d", "e"]),
            same,
        );
        assert_eq!(
            ids(&gone["items"]),
            ["a", "c"],
            "b gone: from the first again"
        );

        // Its anchor c gone with a before it: d, after where c was, still comes.
        let three = page(&[("limit", "3")]).body(
            &list.reading(None),
            items(&["a", "b", "c", "d", "e", "f"]),
            same,
        );
        assert_eq!(ids(&three["items"]), ["a", "b", "c"]);
        let after_c = three["next"].as_str().unwrap().to_owned();
        let left = items(&["b", "d", "e", "f"]);
        let again = page(&[("limit", "3"), ("cursor", &after_c)]).body(
            &list.reading(None),
            left.clone(),
            same,
        );
        assert_eq!(ids(&again["items"]), ["b", "d", "e"]);
        let rest = again["next"].as_str().unwrap().to_owned();
        let end = page(&[("limit", "3"), ("cursor", &rest)]).body(&list.reading(None), left, same);
        assert_eq!(ids(&end["items"]), ["f"]);
        assert_eq!(end["next"], Value::Null);
    }

    /// Asked `since` a version the collection can answer, a paged list answers the changes of
    /// the whole filtered list since, with its `total`, and only the changed items are shown;
    /// when more of them changed than a page holds, its first page whole. Its `ETag` names the
    /// query's shape, so a page answers `304` only to the same query.
    #[test]
    fn a_paged_answer_since_a_version_is_the_filtered_lists_changes_and_its_etag_its_shape() {
        use super::super::versioned::Change;
        let list = Collection::new("list");
        let seen = list.version();
        list.record([("c", Change::Added)]);
        let page = Page::asked(&query(&[("q", "x")]), &[], Some(seen))
            .unwrap()
            .unwrap();
        let shown = std::cell::RefCell::new(Vec::new());
        let show = |item: Value| {
            shown
                .borrow_mut()
                .push(item["id"].as_str().unwrap().to_owned());
            item
        };
        let body = page.body(&list.reading(Some(seen)), items(&["a", "c"]), show);
        assert_eq!(body["full"], false);
        assert_eq!(ids(&body["added"]), ["c"]);
        assert_eq!((&body["total"], &body["next"]), (&json!(2), &Value::Null));
        assert_eq!(*shown.borrow(), ["c"], "only the changed item is shown");

        list.record([("d", Change::Added), ("e", Change::Added)]);
        let small = Page::asked(&query(&[("limit", "2")]), &[], Some(seen))
            .unwrap()
            .unwrap();
        let all = items(&["a", "c", "d", "e"]);
        let body = small.body(&list.reading(Some(seen)), all, same);
        assert_eq!(body["full"], true, "3 changed, a page of 2: the first page");
        assert_eq!(ids(&body["items"]), ["a", "c"]);
        assert_eq!((&body["total"], &body["since"]), (&json!(4), &json!(seen)));
        assert!(body["next"].is_string());

        let tag = |q: &[(&str, &str)]| {
            let mut reading = list.reading(None);
            Page::asked(&query(q), &["state"], None)
                .unwrap()
                .unwrap()
                .shape(&mut reading);
            let res = reading.respond(json!({}));
            res.headers()[axum::http::header::ETAG]
                .to_str()
                .unwrap()
                .to_owned()
        };
        let one = tag(&[("q", "x"), ("state", "new")]);
        assert_eq!(one, tag(&[("state", "new"), ("q", "x"), ("since", "1")]));
        assert_ne!(one, tag(&[("q", "x"), ("state", "waiting")]));
        assert_ne!(one, tag(&[("q", "x"), ("state", "new"), ("limit", "5")]));
        assert!(one.starts_with(&format!("W/\"list-{}-", list.version())));
    }

    /// A search keeps an item with every word, case aside, in any of its fields; a filter
    /// refuses a value it doesn't know, naming itself.
    #[test]
    fn a_search_keeps_items_with_every_word_and_a_filter_refuses_an_unknown_value() {
        let page = Page::asked(&query(&[("q", " Login  SHIP ")]), &[], None)
            .unwrap()
            .unwrap();
        assert!(page.matches(["Ada", "can the login page ship?"]));
        assert!(page.matches(["Login page", "ships"]));
        assert!(!page.matches(["can the login page wait?"]));
        let q = query(&[("state", "New, waiting"), ("kind", "")]);
        assert_eq!(
            filter(&q, "state", Some(&["new", "waiting"])).unwrap(),
            Some(vec!["new".to_owned(), "waiting".to_owned()])
        );
        assert_eq!(filter(&q, "kind", None).unwrap(), None);
        let (status, body) = filter(&q, "state", Some(&["new"])).unwrap_err();
        assert_eq!((status.as_u16(), &body.0["field"]), (400, &json!("state")));
        assert_eq!(preview("a\n\n  b", 10), "a b");
        assert_eq!(preview("abcdefghijk", 5), "abcd…");
    }
}
