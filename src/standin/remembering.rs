//! Remember for later (#3799): the owner keeps their answer to a question the stand-in's draft
//! asked them (see [`super::drafting`]), also once its message is answered or done.
//!
//! - **Only on the owner's choice**: nothing is saved until the owner picks an answer to
//!   remember, one at a time, through their own web UI's route (see `src/ui/standin.rs`):
//!   nothing else calls [`remember`]. What is saved is the question and the answer as the
//!   stand-in's log keeps them, secrets redacted, never words the request gives; the question
//!   without what the draft said it had checked (see [`bare_question`]).
//! - **As a memory item**: the question and the answer, with the labels the owner picked, in
//!   [`FILE`] in the owner's profile, readable by the owner only, until the owner forgets it.
//!   The drafts of the owner's later answers use it for a like question, where they may use
//!   the owner's memory and the stand-in's askers may get its labels (see
//!   [`super::draft_lookups`]). No automatic answer reads it.
//! - **As an FAQ entry** of a topic the owner picks, as saving an answer to a topic adds one
//!   (see [`answers::faq_entry`]): the topic's knowledge gets the labels too, as its mark (see
//!   [`with_mark`]). Refused with labels the stand-in's askers may not get, which would keep
//!   the stand-in from answering from the topic, and where the topic's sharing would take it
//!   beyond its labels (see [`beyond_labels`]).
//!
//! The answer then records where it went (see [`Remembered`]), so it isn't saved twice.

use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::answers::{self, Refused};
use super::drafting::{bare_question, same_question};
use super::log::{self, AskedOwner, Entry, Remembered, Saved};
use super::topics::mark_not_allowed;
use super::{StandIn, owner_name};
use crate::attachments::topic::beyond_labels;
use crate::knowledge::scope::topic_sharing;
use crate::knowledge::{labels_of_mark, parse_mark, union_labels, with_mark};
use crate::plan::{Recipients, SquadStore};
use crate::profile::Profile;
use crate::workiq::content::UNKNOWN;

/// The memory items' file in the profile's folder.
pub const FILE: &str = "standin-memory.json";
/// The most memory items kept: past it, the owner forgets one first.
pub const MAX_ITEMS: usize = 500;
/// The most labels one remembered answer may have.
pub const MAX_LABELS: usize = 20;
/// The longest label name, in characters.
pub const MAX_LABEL: usize = 100;

/// Where the owner remembers an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum To {
    /// As a memory item.
    Memory,
    /// As an FAQ entry of the stand-in topic of this name.
    Topic(String),
}

/// What the owner chose to remember of a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remember {
    /// The question a draft asked them, whose answer to remember.
    pub question: String,
    /// The sensitivity labels they picked; empty for none.
    pub labels: Vec<String>,
    pub to: To,
}

/// A question a draft asked the owner and their answer, which they chose to remember.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub question: String,
    /// The owner's answer, their own fact.
    pub answer: String,
    /// The sensitivity labels the owner picked; empty when they picked none.
    pub labels: Vec<String>,
    /// The message it was asked about: its entry's ID in the stand-in's log.
    pub entry: String,
    /// When the owner chose to remember it, in seconds since the Unix epoch.
    pub at: u64,
}

/// What [`FILE`] keeps, oldest first.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Items {
    #[serde(default)]
    items: Vec<Item>,
}

impl Items {
    fn load(profile: &Profile) -> Result<Self> {
        let path = path(profile);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    /// Changes the items with `change`, holding their lock; nothing is saved when it fails.
    fn update<T>(profile: &Profile, change: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let path = path(profile);
        let _lock = crate::store::FileLock::acquire(&path)?;
        let mut items = Self::load(profile)?;
        let result = change(&mut items)?;
        let mut text = serde_json::to_string_pretty(&items)?;
        text.push('\n');
        crate::store::write_atomic_private(&path, text.as_bytes())?;
        Ok(result)
    }
}

/// Where `profile` keeps its memory items.
pub fn path(profile: &Profile) -> PathBuf {
    profile.dir.join(FILE)
}

/// The answers `profile`'s owner chose to remember as memory items, oldest first.
pub fn items(profile: &Profile) -> Result<Vec<Item>> {
    Ok(Items::load(profile)?.items)
}

/// Remembers the owner's answer to a question a draft asked them about the message `id` of
/// `profile`'s stand-in log, waiting, answered or done, as they chose at `now` (see the
/// module's documentation). `recipients` and `squads` say who the topic's sharing takes. A
/// memory item takes the place of the one an earlier answer to the same question of the same
/// message made; an FAQ entry is added after what the topic has. Fails with a [`Refused`],
/// changing nothing, naming the field: `id` for no such message; `question` for one no draft
/// asked, one still open, and an answer remembered already; `labels`; `topic`; and `to` when
/// [`MAX_ITEMS`] are kept. Returns the message's entry as changed.
pub fn remember(
    profile: &Profile,
    id: &str,
    chosen: &Remember,
    recipients: &Recipients,
    squads: &SquadStore,
    now: u64,
) -> Result<Entry> {
    let id = id.trim();
    let labels = checked_labels(&chosen.labels)?;
    let target = match &chosen.to {
        To::Memory => None,
        To::Topic(name) => Some(answers::save_target(profile, name)?),
    };
    if !log::all(profile)?.iter().any(|entry| entry.id == id) {
        return Err(Refused::error(
            "id",
            format!("the stand-in's log has no question {id:?}"),
        ));
    }
    log::change(profile, id, |entry| {
        let entry_id = entry.id.clone();
        let asked = answered(entry, &chosen.question)?;
        let answer = asked.answer.clone().unwrap_or_default();
        let question = bare_question(&asked.question).to_owned();
        let (item, saved) = match target {
            None => {
                let item = Item {
                    id: uuid::Uuid::new_v4().simple().to_string(),
                    question,
                    answer,
                    labels: labels.clone(),
                    entry: entry_id,
                    at: now,
                };
                let id = item.id.clone();
                add_item(profile, item)?;
                (Some(id), None)
            }
            Some(saved) => {
                let faq = answers::faq_entry(&question, &answer, &owner_name(profile), now);
                add_faq(profile, &saved, &faq, &labels, recipients, squads)?;
                (None, Some(saved))
            }
        };
        asked.remembered = Some(Remembered {
            at: now,
            labels,
            item,
            saved,
        });
        Ok(())
    })
}

/// Forgets the memory item `id` of `profile`, as the owner asks; its answer, while the
/// stand-in's log keeps it, can be remembered again. Fails with a [`Refused`] naming `id` for
/// no such item. Returns the item.
pub fn forget(profile: &Profile, id: &str) -> Result<Item> {
    let gone = Items::update(profile, |kept| {
        let at = kept.items.iter().position(|item| item.id == id);
        let at =
            at.ok_or_else(|| Refused::error("id", format!("no remembered answer is {id:?}")))?;
        Ok(kept.items.remove(at))
    })?;
    if log::all(profile)?
        .iter()
        .any(|entry| entry.id == gone.entry)
    {
        log::change(profile, &gone.entry, |entry| {
            for asked in &mut entry.asked_owner {
                asked
                    .remembered
                    .take_if(|remembered| remembered.item.as_deref() == Some(id));
            }
            Ok(())
        })?;
    }
    Ok(gone)
}

/// The question like `question` the drafts of `entry` asked the owner, answered and not
/// remembered yet.
fn answered<'a>(entry: &'a mut Entry, question: &str) -> Result<&'a mut AskedOwner> {
    let refused = |why: &str| Err(Refused::error("question", why));
    let asked = entry
        .asked_owner
        .iter_mut()
        .find(|asked| same_question(&asked.question, question));
    match asked {
        None => refused("the stand-in keeps no such question it asked you about this message"),
        Some(asked) if asked.answer.is_none() => {
            refused("you haven't answered this question yet, so there is nothing to remember")
        }
        Some(asked) if asked.remembered.is_some() => refused("this answer is remembered already"),
        Some(asked) => Ok(asked),
    }
}

/// The labels the owner picked, trimmed and each once whatever its case; none is fine.
fn checked_labels(labels: &[String]) -> Result<Vec<String>> {
    let refused = |why: String| Err(Refused::error("labels", why));
    if labels.is_empty() {
        return Ok(Vec::new());
    }
    for label in labels {
        let label = label.trim();
        if label.is_empty() || label.contains(',') || label.chars().any(char::is_control) {
            return refused(format!(
                "each label is the name of a sensitivity label, like General, not {label:?}"
            ));
        }
        if label.chars().count() > MAX_LABEL {
            return refused(format!("a label is at most {MAX_LABEL} characters"));
        }
        let not_names = ["*", "all", "off", UNKNOWN];
        if not_names.iter().any(|not| label.eq_ignore_ascii_case(not)) {
            return refused(format!(
                "the labels can't include '{label}': name each sensitivity label, or pick none"
            ));
        }
    }
    let labels = union_labels(&[], labels);
    if labels.len() > MAX_LABELS {
        return refused(format!("pick at most {MAX_LABELS} labels"));
    }
    Ok(labels)
}

/// Adds `item` to `profile`'s memory items, in place of the one for the same question of the
/// same message.
fn add_item(profile: &Profile, item: Item) -> Result<()> {
    Items::update(profile, |kept| {
        kept.items.retain(|known| {
            known.entry != item.entry || !same_question(&known.question, &item.question)
        });
        if kept.items.len() >= MAX_ITEMS {
            return Err(Refused::error(
                "to",
                format!("the stand-in remembers at most {MAX_ITEMS} answers: forget one first"),
            ));
        }
        kept.items.push(item);
        Ok(())
    })
}

/// Adds the FAQ entry `faq` to the knowledge `saved` names, marking it with `labels` besides
/// those it has; with none, its mark stays as it is.
fn add_faq(
    profile: &Profile,
    saved: &Saved,
    faq: &str,
    labels: &[String],
    recipients: &Recipients,
    squads: &SquadStore,
) -> Result<()> {
    if labels.is_empty() {
        return answers::save(profile, &saved.knowledge, faq);
    }
    let allowed = StandIn::load(&profile.standin_path())?.labels();
    if mark_not_allowed(&saved.knowledge, labels, &allowed).is_some() {
        return Err(Refused::error(
            "labels",
            format!(
                "the stand-in's askers may only get content labeled {}, so with {} the stand-in \
                 couldn't answer from the topic '{}' anymore: pick other labels, or remember it \
                 as a memory item",
                allowed.join(", "),
                labels.join(", "),
                saved.topic
            ),
        ));
    }
    let kb = profile.knowledge();
    let records = kb.scopes()?;
    kb.edit(&saved.knowledge, |text| {
        let Some(text) = text else {
            return Err(Refused::error(
                "topic",
                format!(
                    "the knowledge base has no topic '{}' anymore",
                    saved.knowledge
                ),
            ));
        };
        // Marked content without a label stays marked `unlabeled` beside the labels added.
        let had = parse_mark(text).map(|mark| labels_of_mark(&mark));
        let mark = union_labels(&had.unwrap_or_default(), labels);
        let sharing = topic_sharing(records.get(&saved.knowledge), Some(&mark));
        let beyond = beyond_labels(&sharing.scope, &labels_of_mark(&mark), recipients, squads);
        if let Some(why) = beyond {
            return Err(Refused::error(
                "labels",
                format!(
                    "content labeled {} goes only to peers granted it, but the knowledge base \
                     topic '{}' goes further: {why}. Change its sharing, or pick another topic",
                    mark.join(", "),
                    saved.knowledge
                ),
            ));
        }
        Ok((Some(with_mark(&answers::with_entry(text, faq), &mark)), ()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::knowledge::scope::Scope;
    use crate::standin::answers::tests::{CHAT, MESSAGE, NOW, alice, taken};

    const TOPIC: &str = "payments-release";
    const MOVED: &str = "Did you move the account review to Thursday?";
    const YES: &str = "yes, for the account plan";
    const APPROVER: &str = "Who approves it now?";
    const OPEN: &str = "Who else comes?";

    fn asked(question: &str, answer: Option<&str>) -> AskedOwner {
        AskedOwner {
            question: question.to_owned(),
            from: "the question".to_owned(),
            answer: answer.map(str::to_owned),
            kind: None,
            why: None,
            remembered: None,
        }
    }

    /// A message waiting in `profile`'s queue whose drafts asked Alice [`MOVED`] and
    /// [`APPROVER`], which she answered, and [`OPEN`], which she didn't: its entry's ID.
    fn asked_about(profile: &Profile) -> String {
        let entry = taken(profile, CHAT, MESSAGE);
        let all = [
            asked(MOVED, Some(YES)),
            asked(APPROVER, Some("Dana")),
            asked(OPEN, None),
        ];
        log::keep_asked(profile, &entry.id, |_| all.to_vec()).unwrap();
        entry.id
    }

    fn choose(
        profile: &Profile,
        id: &str,
        question: &str,
        labels: &[&str],
        to: To,
    ) -> Result<Entry> {
        let chosen = Remember {
            question: question.to_owned(),
            labels: labels.iter().map(|label| (*label).to_owned()).collect(),
            to,
        };
        let (recipients, squads) = (Recipients::default(), SquadStore::default());
        remember(profile, id, &chosen, &recipients, &squads, NOW)
    }

    fn topic() -> To {
        To::Topic(TOPIC.to_owned())
    }

    /// The field of the refusal `result` is, and its reason.
    #[track_caller]
    fn refusal<T: std::fmt::Debug>(result: Result<T>) -> (&'static str, String) {
        let error = result.unwrap_err();
        let refused = error.downcast_ref::<Refused>().expect("a refusal");
        (refused.field, refused.reason.clone())
    }

    /// What is kept: the memory items' file, the topic's text and the log.
    fn kept(profile: &Profile) -> (Option<String>, String, String) {
        (
            std::fs::read_to_string(path(profile)).ok(),
            profile.knowledge().read(TOPIC).unwrap(),
            std::fs::read_to_string(profile.standin_log_path()).unwrap(),
        )
    }

    /// Answers and a message marked done save nothing by themselves. Once the owner chooses
    /// one answer, that one alone becomes a memory item, with the labels picked, each once,
    /// and the log says where it went; choosing it again is refused.
    #[test]
    fn only_the_answer_the_owner_chooses_becomes_a_memory_item_once_with_its_labels() {
        let dir = tempfile::tempdir().unwrap();
        let profile = alice(&dir);
        let before = profile.knowledge().read(TOPIC).unwrap();
        let id = asked_about(&profile);
        log::mark_done(&profile, &id, NOW).unwrap();
        assert!(!path(&profile).exists(), "nothing saved yet");
        assert_eq!(profile.knowledge().read(TOPIC).unwrap(), before);

        let labels = [" Confidential ", "confidential", "General"];
        let question = "did you move the account review\nto Thursday?";
        let entry = choose(&profile, &id, question, &labels, To::Memory).unwrap();

        let items = items(&profile).unwrap();
        let labels = vec!["Confidential".to_owned(), "General".to_owned()];
        assert_eq!(
            items,
            [Item {
                id: items[0].id.clone(),
                question: MOVED.to_owned(),
                answer: YES.to_owned(),
                labels: labels.clone(),
                entry: id.clone(),
                at: NOW,
            }]
        );
        let remembered = Remembered {
            at: NOW,
            labels,
            item: Some(items[0].id.clone()),
            saved: None,
        };
        assert_eq!(entry.asked_owner[0].remembered, Some(remembered));
        assert_eq!(entry.asked_owner[1], asked(APPROVER, Some("Dana")));
        assert_eq!(profile.knowledge().read(TOPIC).unwrap(), before);

        let after = kept(&profile);
        for to in [To::Memory, topic()] {
            let (field, why) = refusal(choose(&profile, &id, MOVED, &[], to));
            assert_eq!(field, "question");
            assert_eq!(why, "this answer is remembered already");
        }
        assert_eq!(kept(&profile), after);
    }

    /// A draft that keeps an answer as it was keeps where it was remembered; one with another
    /// answer clears it, so the owner can remember the new one, which takes the old item's
    /// place. A forgotten item is gone, and its answer can be remembered again.
    #[test]
    fn a_changed_or_forgotten_answer_can_be_remembered_again() {
        let dir = tempfile::tempdir().unwrap();
        let profile = alice(&dir);
        let id = asked_about(&profile);
        choose(&profile, &id, MOVED, &[], To::Memory).unwrap();

        let keep =
            |answer| log::keep_asked(&profile, &id, |_| vec![asked(MOVED, Some(answer))]).unwrap();
        let same = keep(YES);
        assert!(same.asked_owner[0].remembered.is_some());
        let changed = keep("to Friday");
        assert_eq!(changed.asked_owner[0].remembered, None);

        choose(&profile, &id, MOVED, &["Public"], To::Memory).unwrap();
        let now = items(&profile).unwrap();
        assert_eq!(now.len(), 1, "{now:?}");
        assert_eq!(now[0].answer, "to Friday");

        assert_eq!(forget(&profile, &now[0].id).unwrap(), now[0]);
        assert_eq!(items(&profile).unwrap(), []);
        assert_eq!(refusal(forget(&profile, &now[0].id)).0, "id");
        choose(&profile, &id, MOVED, &[], To::Memory).unwrap();
        assert_eq!(items(&profile).unwrap().len(), 1);
    }

    /// Remembered in a topic, the question and the answer are an FAQ entry after what the
    /// topic has, and the topic is marked with the labels picked besides those it had; with
    /// no label its mark stays as it is. No memory item is made.
    #[test]
    fn an_answer_remembered_in_a_topic_is_an_faq_entry_and_marks_it_with_the_labels() {
        let dir = tempfile::tempdir().unwrap();
        let profile = alice(&dir);
        let id = asked_about(&profile);

        let entry = choose(&profile, &id, APPROVER, &[], topic()).unwrap();
        let text = profile.knowledge().read(TOPIC).unwrap();
        let approver = answers::faq_entry(APPROVER, "Dana", "Alice Smith", NOW);
        assert_eq!(
            text,
            format!("The payments release ships on Friday.\n\n{approver}")
        );
        let saved = Saved {
            topic: TOPIC.to_owned(),
            knowledge: TOPIC.to_owned(),
        };
        let remembered = entry.asked_owner[1].remembered.clone().unwrap();
        assert_eq!((remembered.item, remembered.saved), (None, Some(saved)));

        let marked = with_mark(&text, &["Public".to_owned()]);
        profile.knowledge().write(TOPIC, &marked, "").unwrap();
        choose(&profile, &id, MOVED, &["General"], topic()).unwrap();
        let text = profile.knowledge().read(TOPIC).unwrap();
        assert_eq!(parse_mark(&text).unwrap(), ["Public", "General"]);
        let moved = answers::faq_entry(MOVED, YES, "Alice Smith", NOW);
        assert!(text.ends_with(&format!("{approver}\n{moved}")), "{text}");
        assert_eq!(items(&profile).unwrap(), []);
    }

    /// A topic that holds Microsoft 365 content without a label keeps saying so once an answer
    /// with a label is remembered in it: askers who may not get such content still don't get
    /// the topic.
    #[test]
    fn a_label_remembered_in_a_topic_never_hides_its_unlabeled_content() {
        let dir = tempfile::tempdir().unwrap();
        let profile = alice(&dir);
        let id = asked_about(&profile);
        let marked = with_mark("The payments release ships on Friday.", &[]);
        profile.knowledge().write(TOPIC, &marked, "").unwrap();
        let labels = StandIn::load(&profile.standin_path()).unwrap().labels();
        let withheld = || {
            let text = profile.knowledge().read(TOPIC).unwrap();
            mark_not_allowed(TOPIC, &parse_mark(&text).unwrap(), &labels)
        };
        assert!(withheld().is_some(), "askers may not get unlabeled content");

        choose(&profile, &id, MOVED, &["General"], topic()).unwrap();

        let text = profile.knowledge().read(TOPIC).unwrap();
        assert_eq!(parse_mark(&text).unwrap(), ["unlabeled", "General"]);
        assert!(withheld().is_some(), "{text}");
    }

    /// What can't be remembered as asked is refused naming its field, and changes nothing: no
    /// such message, question or topic, a question still open, labels that aren't names,
    /// labels the stand-in's askers may not get in a topic, and labels its sharing goes
    /// beyond.
    #[test]
    fn what_cant_be_remembered_as_asked_is_refused_and_changes_nothing() {
        type Case<'a> = (&'a str, &'a str, &'a [&'a str], To, &'a str, &'a str);
        let dir = tempfile::tempdir().unwrap();
        let profile = alice(&dir);
        let id = asked_about(&profile);
        let kb = profile.knowledge();
        kb.set_sharing(TOPIC, Some(Scope::Any), None).unwrap();
        let before = kept(&profile);
        let long = "x".repeat(MAX_LABEL + 1);
        let long = [long.as_str()];
        let travel = To::Topic("travel".to_owned());
        let cases: [Case; 11] = [
            ("ffffffff", MOVED, &[], To::Memory, "id", "no question"),
            (&id, "What day?", &[], To::Memory, "question", "no such"),
            (&id, OPEN, &[], To::Memory, "question", "haven't answered"),
            (&id, MOVED, &[""], To::Memory, "labels", "the name of"),
            (&id, MOVED, &["A,B"], To::Memory, "labels", "the name of"),
            (&id, MOVED, &["Unknown"], To::Memory, "labels", "include"),
            (&id, MOVED, &["*"], To::Memory, "labels", "include"),
            (&id, MOVED, &long, To::Memory, "labels", "at most 100"),
            (&id, MOVED, &[], travel, "topic", "no topic 'travel'"),
            (&id, MOVED, &["Secret"], topic(), "labels", "may only get"),
            (&id, MOVED, &["General"], topic(), "labels", "goes further"),
        ];
        for (id, question, labels, to, field, part) in cases {
            let (refused, why) = refusal(choose(&profile, id, question, labels, to));
            assert_eq!(refused, field, "{question} {labels:?}: {why}");
            assert!(why.contains(part), "{part:?} isn't in {why:?}");
            assert_eq!(kept(&profile), before, "{question} {labels:?}");
        }
    }
}
