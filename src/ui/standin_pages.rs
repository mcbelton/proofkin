//! The stand-in's log and its queue in pages (#3182, see [`super::pages`]):
//! `GET /api/standin/log` and `GET /api/standin/queue` with `limit`, `cursor`, `q` or a filter
//! answer a page of the questions the filters and the search keep, each as its row's summary
//! (see [`summary`]). `GET /api/standin/log/{id}` and `GET /api/standin/queue/{id}` give one
//! question in full.
//!
//! - `decision`: the stand-in's decisions to keep, comma-separated: `skip`, `take-message`,
//!   `answer-candidate`, `answer`, `clarify`.
//! - `list`, the queue's only: which of its lists the page is of, `waiting` (the messages
//!   waiting for the owner, when not given) or `reactions` (the reactions the stand-in
//!   suggested that wait). The changes since a version are that list's, `removed` by the
//!   question's ID.
//! - `questions`, the queue's only: `open` keeps only the messages waiting with questions for
//!   the owner still open (#3801).
//!
//! `q` searches who asked (their name and ID), where (the place's name and ID) and the
//! question.

use std::collections::HashMap;

use serde_json::{Value, json};

use super::ApiError;
use super::pages::{Page, filter, keeps, preview};
use super::standin::refused;
use super::standin_versions::key;

/// The log's filters.
pub(super) const LOG_FILTERS: [&str; 1] = ["decision"];
/// The queue's filters, and its list.
pub(super) const QUEUE_FILTERS: [&str; 3] = ["decision", "list", "questions"];
const DECISIONS: [&str; 5] = [
    "skip",
    "take-message",
    "answer-candidate",
    "answer",
    "clarify",
];
/// How many characters of the question a row's preview has at most.
const PREVIEW_CHARS: usize = 200;

/// Which of the queue's lists a page is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum List {
    Waiting,
    Reactions,
}

/// What a page of the log or the queue keeps.
#[derive(Debug)]
pub(super) struct Filters {
    decisions: Option<Vec<String>>,
    /// The queue's list.
    pub list: List,
    /// Only the messages waiting with questions for the owner still open.
    questions: bool,
}

impl Filters {
    /// The filters `query` names, refused naming the filter with a value it doesn't know.
    pub fn of(query: &HashMap<String, String>) -> Result<Self, ApiError> {
        let list = match filter(query, "list", Some(&["waiting", "reactions"]))?.as_deref() {
            None => List::Waiting,
            Some([one]) if one == "waiting" => List::Waiting,
            Some([one]) if one == "reactions" => List::Reactions,
            Some(_) => return Err(refused("list", "list is one of waiting or reactions")),
        };
        Ok(Self {
            decisions: filter(query, "decision", Some(&DECISIONS))?,
            list,
            questions: filter(query, "questions", Some(&["open"]))?.is_some(),
        })
    }

    /// The `items` they keep, each with its ID, with the search of `page`, in their order: the
    /// answer shows each as its row's [`summary`].
    pub fn kept(
        &self,
        page: &Page,
        items: impl IntoIterator<Item = (String, Value)>,
    ) -> Vec<(String, Value)> {
        items
            .into_iter()
            .filter(|(_, entry)| {
                keeps(
                    &self.decisions,
                    entry["decision"].as_str().unwrap_or_default(),
                ) && (!self.questions || open_questions(entry) > 0)
                    && page.matches(searched(entry))
            })
            .collect()
    }
}

/// How many questions for the owner `entry`, as the API shows it, still has open: 0 once it
/// doesn't wait.
pub(super) fn open_questions(entry: &Value) -> usize {
    if entry["waits"] != true {
        return 0;
    }
    entry["questions"].as_array().map_or(0, Vec::len)
}

/// The fields of `entry` a search looks in.
fn searched(entry: &Value) -> Vec<&str> {
    [
        &entry["asker"]["name"],
        &entry["asker"]["id"],
        &entry["chat_name"],
        &entry["where"],
        &entry["question_shown"],
    ]
    .into_iter()
    .filter_map(Value::as_str)
    .collect()
}

/// `entry`'s row in a page, from the entry as the API shows it (see
/// [`super::standin::entry_of`]): its `id`, `at_ms`, `asker`, `where`, `chat_name`,
/// `decision`, `topic`, `waits`, `done_ms` and `mark` as they are; the start of its question on
/// one line (`preview`); whether it is a practice answer (`practice`) and one not graded yet
/// (`to_grade`); whether a draft of the stand-in's waits for the owner (`held`); how many
/// questions for the owner are open while it waits (`open_questions`); its posting's
/// `result` alone (`posting`); its suggested reaction's emoji and whether it waits
/// (`reaction`); its revision (`rev`), which changes with anything in the question's own read, so
/// a page that kept that read reads it again; and in the queue, why the model gives it no draft
/// (`no_draft`). The question and its formatting, the reasons, the model's use, the drafts and
/// the answers are in the question's own read.
pub(super) fn summary(entry: &Value) -> Value {
    let question = entry["question_shown"]
        .as_str()
        .or_else(|| entry["question"].as_str())
        .unwrap_or_default();
    let practice = &entry["practice"];
    let posting = &entry["posting"];
    let reaction = &entry["reaction"];
    let mut row = json!({
        "id": entry["id"],
        "at_ms": entry["at_ms"],
        "asker": entry["asker"],
        "where": entry["where"],
        "chat_name": entry["chat_name"],
        "decision": entry["decision"],
        "topic": entry["topic"],
        "preview": preview(question, PREVIEW_CHARS),
        "waits": entry["waits"],
        "done_ms": entry["done_ms"],
        "mark": entry["mark"],
        "practice": !practice.is_null(),
        "to_grade": !practice.is_null() && practice["graded"].is_null(),
        "held": !entry["held_draft"].is_null(),
        "open_questions": open_questions(entry),
        "posting": if posting.is_null() {
            Value::Null
        } else {
            json!({ "result": posting["result"] })
        },
        "reaction": if reaction.is_null() {
            Value::Null
        } else {
            json!({ "emoji_shown": reaction["emoji_shown"], "waits": reaction["waits"] })
        },
        "rev": format!("{:016x}", key(entry)),
    });
    if let Some(no_draft) = entry.get("no_draft") {
        row["no_draft"] = no_draft.clone();
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A change to what only a question's own read shows (the questions a draft asks the owner
    /// and the answers kept) changes its row's revision, so a page that kept that read reads it
    /// again (#3505); the same entry keeps it.
    #[test]
    fn a_rows_revision_follows_what_only_its_own_read_shows() {
        let entry = json!({
            "id": "q1", "at_ms": 10, "asker": { "id": "u1", "name": "Ann" },
            "question": "Can it ship?", "decision": "answer-candidate", "waits": true,
            "questions": [{ "question": "Which release?", "from": "draft" }],
            "kept_answers": [],
        });
        let mut answered = entry.clone();
        answered["kept_answers"] = json!([{ "question": "Which release?", "answer": "0.57" }]);
        let (row, again, changed) = (summary(&entry), summary(&entry.clone()), summary(&answered));
        assert_eq!(row, again);
        assert_ne!(row["rev"], changed["rev"]);
        let without_rev = |mut row: Value| {
            row.as_object_mut().unwrap().remove("rev");
            row
        };
        assert_eq!(
            without_rev(row),
            without_rev(changed),
            "only the revision says so"
        );
    }
}
