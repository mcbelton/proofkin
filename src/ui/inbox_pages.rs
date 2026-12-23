//! The Inbox's requests in pages (#3182, see [`super::pages`]): `GET /api/inbox` with
//! `limit`, `cursor`, `q` or a filter answers a page of the requests the filters and the search
//! keep, each as its row's summary (see [`summary`]), with the Inbox's other fields as the
//! whole answer has them. `GET /api/inbox/requests/{id}` gives one request in full.
//!
//! The filters, each a comma-separated list of the values it keeps:
//!
//! - `state`: `new`, `waiting`, `triaged`, `done`, `done_elsewhere`, `ignored`, `archived`;
//! - `snoozed`: `true`, the requests snoozed now, or `false`, the others (the whole answer
//!   lists them apart);
//! - `ask`: why the request is the owner's: `mention`, `review_request`, `direct_message`,
//!   `assignment`;
//! - `verdict`: triage's verdict, `act`, `fyi`, `none`, or `untriaged`, none yet;
//! - `kind`: the kind triage named, as `kinds` lists them, or, for a triage that named none,
//!   its verdict (`act`, `fyi`, `none`), as the tallies count it;
//! - `repo`: the repository (`owner/name`) triage named, or the connected repository it came
//!   from (`account`), case aside;
//! - `source`: where it was asked, any of its places: `teams`, `mail`, `github`,
//!   `azure-boards`;
//! - `grade`: the owner's grade of its triage now: `right` (its kind and repository), `wrong`
//!   (either), or `ungraded`; a request not triaged has none.
//!
//! The panel's toolbar asks for its chips by these (#3182), so they find every request, not
//! only those read.
//!
//! `q` searches the headline, who sent the newest message and its text, where each message was
//! asked, the request's references, its repository, and triage's kind, repository, model,
//! summary and why, as the page's find looked in them.

use std::collections::HashMap;

use serde_json::{Value, json};

use super::ApiError;
use super::inbox_changes::Listing;
use super::pages::{Page, filter, keeps};
use super::versioned::Reading;

/// The Inbox's filters.
pub(super) const FILTERS: [&str; 8] = [
    "state", "snoozed", "ask", "verdict", "kind", "repo", "source", "grade",
];
const STATES: [&str; 7] = [
    "new",
    "waiting",
    "triaged",
    "done",
    "done_elsewhere",
    "ignored",
    "archived",
];
const ASKS: [&str; 4] = ["mention", "review_request", "direct_message", "assignment"];
const VERDICTS: [&str; 4] = ["act", "fyi", "none", "untriaged"];
const SOURCES: [&str; 4] = ["teams", "mail", "github", "azure-boards"];
const GRADES: [&str; 3] = ["right", "wrong", "ungraded"];

/// What the Inbox's filters keep: each `None` keeps every request.
#[derive(Debug, Default)]
pub(super) struct Filters {
    states: Option<Vec<String>>,
    snoozed: Option<Vec<String>>,
    asks: Option<Vec<String>>,
    verdicts: Option<Vec<String>>,
    kinds: Option<Vec<String>>,
    repos: Option<Vec<String>>,
    sources: Option<Vec<String>>,
    grades: Option<Vec<String>>,
}

impl Filters {
    /// The filters `query` names, refused naming the filter with a value it doesn't know.
    pub fn of(query: &HashMap<String, String>) -> Result<Self, ApiError> {
        Ok(Self {
            states: filter(query, "state", Some(&STATES))?,
            snoozed: filter(query, "snoozed", Some(&["true", "false"]))?,
            asks: filter(query, "ask", Some(&ASKS))?,
            verdicts: filter(query, "verdict", Some(&VERDICTS))?,
            kinds: filter(query, "kind", None)?,
            repos: filter(query, "repo", None)?,
            sources: filter(query, "source", Some(&SOURCES))?,
            grades: filter(query, "grade", Some(&GRADES))?,
        })
    }

    /// Whether they keep `request`, as the API shows it.
    fn keep(&self, request: &Value) -> bool {
        let text = |field: &Value| field.as_str().unwrap_or_default().to_owned();
        let snoozed = if request["snoozed"].is_null() {
            "false"
        } else {
            "true"
        };
        let triage = &request["triage"];
        let verdict = if triage.is_null() {
            "untriaged".to_owned()
        } else {
            text(&triage["verdict"])
        };
        let repo = |kept: &Vec<String>| {
            [&triage["repo"], &request["account"]]
                .into_iter()
                .filter_map(Value::as_str)
                .any(|repo| kept.iter().any(|kept| kept.eq_ignore_ascii_case(repo)))
        };
        let kind = match text(&triage["kind"]) {
            kind if kind.is_empty() => text(&triage["verdict"]),
            kind => kind,
        };
        let source = |kept: &Vec<String>| {
            request["places"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|place| place["source"].as_str())
                .any(|source| kept.iter().any(|kept| kept == source))
        };
        let graded = &request["graded"];
        let grade = if triage.is_null() {
            ""
        } else if graded.is_null() {
            "ungraded"
        } else if graded["kind_right"] == true && graded["repo_right"] == true {
            "right"
        } else {
            "wrong"
        };
        keeps(&self.states, &text(&request["state"]))
            && keeps(&self.snoozed, snoozed)
            && keeps(&self.asks, &text(&request["ask"]))
            && keeps(&self.verdicts, &verdict)
            && keeps(&self.kinds, &kind)
            && self.repos.as_ref().is_none_or(repo)
            && self.sources.as_ref().is_none_or(source)
            && keeps(&self.grades, grade)
    }
}

/// The fields of `request` a search looks in.
fn searched(request: &Value) -> Vec<&str> {
    let mut fields: Vec<&str> = ["headline", "from", "text", "account"]
        .iter()
        .filter_map(|field| request[field].as_str())
        .collect();
    let list = |field: &str| request[field].as_array().into_iter().flatten();
    fields.extend(list("places").filter_map(|place| place["where"].as_str()));
    fields.extend(list("refs").filter_map(Value::as_str));
    let triage = &request["triage"];
    fields.extend(
        ["kind", "repo", "model", "summary", "why"]
            .iter()
            .filter_map(|field| triage[field].as_str()),
    );
    fields
}

/// `request`'s row in a page, from the request as the API shows it (see
/// [`crate::inbox::view::request_json`]): its `id`, `state`, `revision`, `asked_ms`,
/// `headline`, `from`, `standing`, `ask`, `item_count`, `link`, `account`, `back`,
/// `done_at`, `done_by`, `done_elsewhere` and `snoozed` as they are; its newest place (`place`:
/// `source`, `source_name`, `where`, `link`, `at_ms`); triage's `verdict`, `kind`, `repo`, `model` and
/// whether it is `current`, without why; the handler that holds it and since when (`held`,
/// without why); how many hidden characters its newest text holds (`hidden`, see
/// [`hidden_count`]), for the row's warning; and a `stamp` of the whole request, which moves
/// whenever any of it does (its triage, its grades), as its `revision` doesn't, so the page
/// knows when the request's own read it keeps is old (#3182). Its text, places, references,
/// grades, context and triage's reasons are in the request's own read.
pub(super) fn summary(request: &Value) -> Value {
    let place = request["places"]
        .as_array()
        .into_iter()
        .flatten()
        .max_by_key(|place| place["at_ms"].as_u64().unwrap_or_default());
    let triage = &request["triage"];
    let held = &request["held"];
    json!({
        "id": request["id"],
        "state": request["state"],
        "revision": request["revision"],
        "asked_ms": request["asked_ms"],
        "headline": request["headline"],
        "from": request["from"],
        "standing": request["standing"],
        "ask": request["ask"],
        "item_count": request["item_count"],
        "place": place,
        "link": request["link"],
        "account": request["account"],
        "triage": if triage.is_null() {
            Value::Null
        } else {
            json!({
                "verdict": triage["verdict"],
                "kind": triage["kind"],
                "repo": triage["repo"],
                "model": triage["model"],
                "current": triage["current"],
            })
        },
        "held": if held.is_null() {
            Value::Null
        } else {
            json!({ "handler": held["handler"], "at_ms": held["at_ms"] })
        },
        "back": request["back"],
        "done_at": request["done_at"],
        "done_by": request["done_by"],
        "done_elsewhere": request["done_elsewhere"],
        "snoozed": request["snoozed"],
        "hidden": hidden_count(request["text"].as_str().unwrap_or_default()),
        "stamp": stamp(request),
    })
}

/// A stamp of `request` as the API shows it, the same for the same request.
fn stamp(request: &Value) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    request.to_string().hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// The page `page` of `listing`'s requests the `filters` and the search keep, as `reading`
/// answers it (see [`super::pages`]). Unlike `views`, `fold_matches` counts only the
/// requests the query kept, including those beyond this page.
pub(super) fn body(page: &Page, filters: &Filters, reading: &Reading, listing: &Listing) -> Value {
    let mut kept = Vec::new();
    let (mut done, mut ignored, mut archived, mut snoozed) = (0usize, 0usize, 0usize, 0usize);
    for (id, request) in &listing.items {
        if !filters.keep(request) || !page.matches(searched(request)) {
            continue;
        }
        match request["state"].as_str() {
            Some("done") => done += 1,
            Some("ignored") => ignored += 1,
            Some("archived") => archived += 1,
            _ if !request["snoozed"].is_null() => snoozed += 1,
            _ => {}
        }
        kept.push((id.clone(), request));
    }
    let mut body = page.body(reading, kept, summary);
    body["fold_matches"] = json!({
        "done": done, "ignored": ignored, "archived": archived, "snoozed": snoozed,
    });
    for (field, value) in &listing.fields {
        body[field] = value.clone();
    }
    body
}

/// How many hidden characters `text` holds: text direction controls, zero-width and other
/// invisible characters, as the page's `mdHiddenCount` counts them (`MD_HIDDEN`, in
/// `ui/markdown.js`), but for one approximation: what counts as an emoji, before a variation
/// selector or around a zero-width joiner, is a fixed list of ranges here, not Unicode's
/// `Emoji` and `Extended_Pictographic` properties, which the page's regular expression reads.
pub(super) fn hidden_count(text: &str) -> usize {
    let chars: Vec<char> = text.chars().collect();
    (0..chars.len())
        .filter(|&at| {
            let c = chars[at];
            let before = at.checked_sub(1).map(|i| chars[i]);
            match c {
                '\u{FE0E}' | '\u{FE0F}' => !before.is_some_and(emoji),
                '\u{200D}' => {
                    // A joiner in an emoji sequence: after a pictograph or a skin tone, with an
                    // emoji presentation selector between them or not, and before a pictograph.
                    let mut back = at;
                    if back > 0 && chars[back - 1] == '\u{FE0F}' {
                        back -= 1;
                    }
                    let joined = back > 0 && (pictograph(chars[back - 1]) || tone(chars[back - 1]));
                    let next = chars.get(at + 1).copied().is_some_and(pictograph);
                    !(joined && next)
                }
                _ => always_hidden(c),
            }
        })
        .count()
}

fn always_hidden(c: char) -> bool {
    matches!(
        c as u32,
        0x061C
            | 0x200E
            | 0x200F
            | 0x202A..=0x202E
            | 0x2066..=0x2069
            | 0x00AD
            | 0x034F
            | 0x115F
            | 0x1160
            | 0x17B4
            | 0x17B5
            | 0x180E
            | 0x200B
            | 0x200C
            | 0x2060..=0x2064
            | 0x206A..=0x206F
            | 0x3164
            | 0xFE00..=0xFE0D
            | 0xFEFF
            | 0xFFA0
            | 0xFFF9..=0xFFFB
            | 0xE0000..=0xE007F
            | 0xE0100..=0xE01EF
    )
}

/// A skin tone modifier.
fn tone(c: char) -> bool {
    matches!(c as u32, 0x1F3FB..=0x1F3FF)
}

/// Roughly Unicode's `Extended_Pictographic`.
fn pictograph(c: char) -> bool {
    matches!(
        c as u32,
        0x00A9
            | 0x00AE
            | 0x203C
            | 0x2049
            | 0x2122
            | 0x2139
            | 0x2194..=0x2199
            | 0x21A9..=0x21AA
            | 0x231A..=0x231B
            | 0x2328
            | 0x2388
            | 0x23CF
            | 0x23E9..=0x23F3
            | 0x23F8..=0x23FA
            | 0x24C2
            | 0x25AA..=0x25AB
            | 0x25B6
            | 0x25C0
            | 0x25FB..=0x25FE
            | 0x2600..=0x27BF
            | 0x2934..=0x2935
            | 0x2B05..=0x2B07
            | 0x2B1B..=0x2B1C
            | 0x2B50
            | 0x2B55
            | 0x3030
            | 0x303D
            | 0x3297
            | 0x3299
            | 0x1F000..=0x1F1E5
            | 0x1F200..=0x1F3FA
            | 0x1F400..=0x1FAFF
            | 0x1FC00..=0x1FFFD
    )
}

/// Roughly Unicode's `Emoji`: the pictographs, skin tones, regional indicators, and the
/// digits, `#` and `*` of keycaps.
fn emoji(c: char) -> bool {
    pictograph(c)
        || tone(c)
        || matches!(c, '0'..='9' | '#' | '*')
        || matches!(c as u32, 0x1F1E6..=0x1F1FF)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A row's hidden-character count counts text direction controls and zero-width
    /// characters, as the page's warning does, but not the joiners and presentation selectors
    /// of emoji sequences, such as a family or a keycap.
    #[test]
    fn a_rows_hidden_count_counts_invisible_characters_but_not_emoji_sequences() {
        assert_eq!(hidden_count("plain text"), 0);
        assert_eq!(hidden_count("pay\u{202E}moc.exe\u{200B}"), 2);
        assert_eq!(hidden_count("a\u{200D}b\u{FE0F}"), 2);
        assert_eq!(
            hidden_count("\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}"),
            0
        );
        assert_eq!(
            hidden_count("\u{2764}\u{FE0F}\u{200D}\u{1F525} 1\u{FE0F}\u{20E3}"),
            0
        );
        assert_eq!(hidden_count("\u{1F44D}\u{1F3FD}\u{200D}x"), 1);
    }

    /// A search finds a request by triage's why, as the page's find did before the server
    /// searched for it, as well as by its text and triage's summary.
    #[test]
    fn a_search_finds_a_request_by_triages_why_as_the_pages_find_did() {
        let request = json!({
            "headline": "Review #12", "from": "Ada", "text": "can you look?",
            "triage": { "kind": "review", "summary": "a small fix", "why": "it names the owner" },
        });
        let found = |q: &str| {
            let query = HashMap::from([("q".to_owned(), q.to_owned())]);
            let page = Page::asked(&query, &FILTERS, None).unwrap().unwrap();
            page.matches(searched(&request))
        };
        assert!(found("NAMES the owner"));
        assert!(found("small look"));
        assert!(!found("names the reviewer"));
    }

    #[test]
    fn a_search_counts_each_folds_matches_even_past_the_first_page() {
        let query = HashMap::from([
            ("q".to_owned(), "review".to_owned()),
            ("limit".to_owned(), "1".to_owned()),
        ]);
        let page = Page::asked(&query, &FILTERS, None).unwrap().unwrap();
        let reading = crate::ui::versioned::Collection::new("inbox").reading(None);
        let listing = Listing {
            items: [
                json!({"state": "waiting", "headline": "Review"}),
                json!({"state": "done", "headline": "Review"}),
                json!({"state": "done", "headline": "Digest"}),
                json!({"state": "ignored", "headline": "Review"}),
                json!({"state": "ignored", "headline": "Digest"}),
                json!({"state": "archived", "headline": "Review"}),
                json!({"state": "new", "headline": "Review", "snoozed": {"until_ms": null}}),
            ]
            .into_iter()
            .enumerate()
            .map(|(i, item)| (i.to_string(), item))
            .collect(),
            fields: Default::default(),
            snooze_ends: None,
            handled: 0,
        };
        let answer = body(&page, &Filters::default(), &reading, &listing);
        assert_eq!(answer["total"], 5);
        assert_eq!(answer["items"].as_array().unwrap().len(), 1);
        assert_eq!(
            answer["fold_matches"],
            json!({"done": 1, "ignored": 1, "archived": 1, "snoozed": 1})
        );
    }

    /// The filters the Inbox's toolbar asks for (#3182): `source` keeps a request asked in any
    /// of those sources; `grade` keeps by the owner's grade of its triage now, and a request not
    /// triaged by none; `kind` keeps by the kind triage named, or, when it named none, by its
    /// verdict. A value `source` or `grade` doesn't know is refused naming it.
    #[test]
    fn the_inbox_filters_keep_by_source_grade_and_a_kind_or_else_its_verdict() {
        let request = |source: &str, kind: Value, graded: Value| {
            json!({
                "state": "waiting", "places": [{ "source": "mail" }, { "source": source }],
                "triage": { "verdict": "act", "kind": kind }, "graded": graded,
            })
        };
        let right = json!({ "kind_right": true, "repo_right": true });
        let wrong = json!({ "kind_right": true, "repo_right": false });
        let review = request("github", json!("review"), right);
        let task = request("teams", Value::Null, wrong);
        let ungraded = request("azure-boards", json!(""), Value::Null);
        let untriaged =
            json!({ "state": "new", "places": [{ "source": "github" }], "triage": null });
        let all = [&review, &task, &ungraded, &untriaged];
        let kept = |pairs: &[(&str, &str)]| -> Vec<usize> {
            let query = pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect();
            let filters = Filters::of(&query).unwrap();
            (0..all.len()).filter(|&i| filters.keep(all[i])).collect()
        };
        assert_eq!(kept(&[("source", "github")]), [0, 3]);
        assert_eq!(kept(&[("source", "teams,azure-boards")]), [1, 2]);
        assert_eq!(kept(&[("source", "mail")]), [0, 1, 2]);
        assert_eq!(kept(&[("grade", "right")]), [0]);
        assert_eq!(kept(&[("grade", "wrong,ungraded")]), [1, 2]);
        assert_eq!(kept(&[("kind", "review")]), [0]);
        assert_eq!(kept(&[("kind", "act")]), [1, 2]);
        assert_eq!(kept(&[("kind", "review,act"), ("source", "github")]), [0]);
        for (filter, value) in [("source", "slack"), ("grade", "maybe")] {
            let query = HashMap::from([(filter.to_owned(), value.to_owned())]);
            let (status, body) = Filters::of(&query).unwrap_err();
            assert_eq!((status.as_u16(), &body.0["field"]), (400, &json!(filter)));
        }
    }

    /// A row's stamp moves when its request's triage or grades change, which don't move its
    /// revision, so the page reads the request's whole read again (#3182); the same request
    /// keeps its stamp.
    #[test]
    fn a_rows_stamp_moves_with_its_triage_and_grades_though_its_revision_doesnt() {
        let request = json!({
            "id": "r1", "revision": 3, "text": "can you look?",
            "triage": { "verdict": "act", "why": "it names the owner" }, "graded": null,
        });
        let stamp = |request: &Value| summary(request)["stamp"].clone();
        assert!(stamp(&request).is_string());
        assert_eq!(stamp(&request), stamp(&request.clone()));
        let mut triaged = request.clone();
        triaged["triage"]["why"] = json!("it asks the team");
        let mut graded = request.clone();
        graded["graded"] = json!({ "grade": "good" });
        for changed in [&triaged, &graded] {
            assert_eq!(summary(changed)["revision"], summary(&request)["revision"]);
            assert_ne!(stamp(changed), stamp(&request), "{changed}");
        }
    }
}
