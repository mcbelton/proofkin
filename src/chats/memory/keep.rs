//! "Keep this" (#2067, phase 5 of #2062): the owner keeps an item of a conversation's working
//! memory in their knowledge, a topic or their decisions, with the conversation and the
//! messages it comes from; and at the end of a long conversation, the items offered to keep.
//!
//! - **Only on the owner's click**: an item is kept only as the owner asks through their own web
//!   UI's route (see `src/ui/chat_memory.rs`), never by a model, a tool, a peer, another person
//!   or the candidates offered: nothing else calls [`keep`].
//! - **Where it came from**: the line it makes names its conversation and the messages it cites
//!   by their ids ([`keep`]), the item records where it went ([`super::Kept`]), and a line in the
//!   audit log names the item, its conversation and the topic, never what it says.
//! - **Audiences**: an item drawn from Microsoft 365 content carries its sensitivity labels into
//!   the topic it goes to, as its mark (see [`crate::knowledge::with_mark`]), and isn't kept
//!   where the topic's sharing would take it beyond them (see
//!   [`crate::attachments::topic::beyond_labels`]), nor in the owner's decisions, which carry
//!   no label. An item citing a message its conversation doesn't hold isn't kept.
//! - **Candidates** ([`candidates`]): once a conversation has [`LONG_TURNS`] turns and no answer
//!   is coming in it, its corrections (the active items citing a turn the owner marked one) and
//!   procedures (its steps) that the owner hasn't kept or forgotten are offered to keep, for the
//!   owner to choose. Offering them keeps nothing.

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::Serialize;

use super::{Item, Kept, Kind, Memory, Status};
use crate::attachments::topic::beyond_labels;
use crate::audit::ChatMemoryEvent;
use crate::chats::context::{Responder, labels_of};
use crate::chats::{Conversation, Conversations, Message};
use crate::knowledge::decisions::{self, Decision};
use crate::knowledge::scope::{Record, Scope, topic_sharing, without_label_information};
use crate::knowledge::{KnowledgeBase, labels_of_mark, parse_mark, union_labels, with_mark};
use crate::plan::{Recipients, SquadStore};
use crate::workiq::content::Audience;

/// How many turns make a conversation long: at its end, it offers items to keep.
pub const LONG_TURNS: usize = 20;

/// Where the owner keeps an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum To {
    /// Knowledge topic `name`, a new one or one they have. Given `scope`, the topic gets it;
    /// else a new topic gets a new topic's sharing, and one they have keeps its own.
    Topic { name: String, scope: Option<Scope> },
    /// The owner's decisions (see [`decisions`]).
    Decisions,
}

/// Keeps `item` of `conversation`'s working memory in knowledge base `kb`, as the owner asked at
/// `now_ms`, `to` a topic or their decisions: the topic it went to. A topic gets a line saying
/// it (see [`Item::said`]), and their decisions a decision of its words; either names
/// `conversation` and the messages `item` cites by their ids, and when. A topic is marked with
/// the Microsoft 365 labels of what `item` cites, and gets the sharing `to` says, as
/// `recipients` and `squads` take it. Refused, writing nothing, when `item` cites no message or
/// one `conversation` doesn't hold (or the owner deleted); when it holds Microsoft 365 content
/// and goes to the owner's decisions, which carry no label, or to a topic whose sharing would
/// take it beyond its labels (see [`beyond_labels`]); when its words don't make a decision (see
/// [`decisions::checked`]) or the owner decided so already; or when the topic isn't a topic's
/// name, or is the owner's decisions.
pub fn keep(
    kb: &KnowledgeBase,
    conversation: &Conversation,
    item: &Item,
    to: &To,
    recipients: &Recipients,
    squads: &SquadStore,
    now_ms: u64,
) -> Result<String> {
    ensure!(
        !item.sources.is_empty(),
        "item {} cites no message: it can't be kept",
        item.id
    );
    let mut cited = Vec::new();
    for id in &item.sources {
        cited.push(held(conversation, id).with_context(|| {
            format!(
                "item {} cites a message this conversation doesn't hold: it can't be kept",
                item.id
            )
        })?);
    }
    let labels = labels_in(cited);
    let from = format!(
        "chat conversation {}, messages {}",
        conversation.id,
        item.sources.join(", ")
    );
    let at = now_ms / 1000;
    match to {
        To::Decisions => {
            if !labels.is_empty() {
                bail!(
                    "item {} holds Microsoft 365 content labeled {}, and the owner's decisions carry \
                     no label: keep it in a knowledge topic, which carries its labels",
                    item.id,
                    labels.join(", ")
                );
            }
            let text = decisions::checked(&item.text).map_err(|e| anyhow!(e))?;
            decisions::add(kb, &Decision::new(&text, &format!("kept from {from}"), at))?;
            Ok(decisions::TOPIC.to_owned())
        }
        To::Topic { name, scope } => {
            let name = name.trim();
            ensure!(
                crate::profile::name_ok(name),
                "{name:?} can't name a topic: use letters, digits, '-', '_' or '.'"
            );
            ensure!(
                name != decisions::TOPIC,
                "{name} holds the owner's decisions: keep the item as one of them instead"
            );
            let line = format!(
                "- {} (kept from {from}, {} UTC)",
                item.said(),
                crate::runs::utc(at)
            );
            let records = kb.scopes()?;
            kb.edit(name, |text| {
                let mark = match (text.and_then(parse_mark), &labels) {
                    (mark, labels) if labels.is_empty() => mark,
                    (mark, labels) => Some(union_labels(&mark.unwrap_or_default(), labels)),
                };
                let mut record = match text {
                    Some(_) => records.get(name).cloned().unwrap_or_default(),
                    None => Record {
                        new: true,
                        ..Record::default()
                    },
                };
                if let Some(scope) = scope {
                    record.scope = Some(scope.clone());
                    record.over_unlabeled = mark.as_deref().is_some_and(without_label_information);
                }
                let sharing = topic_sharing(Some(&record), mark.as_deref());
                if let Some(mark) = &mark
                    && let Some(why) =
                        beyond_labels(&sharing.scope, &labels_of_mark(mark), recipients, squads)
                {
                    let shown = mark.join(", ");
                    bail!(
                        "item {} holds Microsoft 365 content labeled {shown}, and a topic holding \
                         it goes only to peers granted that label, but {why}. Keep it in a \
                         private topic, or in one whose peers are all granted {shown}",
                        item.id
                    );
                }
                let body = match text {
                    Some(text) => format!("{}\n{line}\n", text.trim_end()),
                    None => format!("{line}\n"),
                };
                let body = match &mark {
                    Some(mark) if !labels.is_empty() => with_mark(&body, mark),
                    _ => body,
                };
                Ok((Some(body), ()))
            })?;
            if let Some(scope) = scope {
                kb.set_sharing(name, Some(scope.clone()), None)?;
            }
            Ok(name.to_owned())
        }
    }
}

impl Conversations {
    /// Keeps item `item` of conversation `id`'s working memory, at hand or archived, as the
    /// owner asked at `now_ms`, with `keep`, which writes it in their knowledge, given the
    /// conversation and the item, and answers the topic it went to (see [`keep`]); all under
    /// the folder's lock. The item then records where it went, and a line in the audit log
    /// names the item, its conversation and the topic by their ids, never what it says. The
    /// memory as it is now, and where the item went; none when there is no such conversation.
    /// Refused, keeping nothing, when the memory has no such item, the owner forgot it, or
    /// `keep` fails.
    pub fn keep_memory_item(
        &self,
        id: &str,
        item: &str,
        now_ms: u64,
        keep: impl FnOnce(&Conversation, &Item) -> Result<String>,
    ) -> Result<Option<(Memory, Kept)>> {
        let kept = self.change_memory(id, |conversation, memory| {
            let revision = memory.revision + 1;
            let found = memory
                .items
                .iter_mut()
                .find(|found| found.id == item)
                .with_context(|| format!("the working memory has no item {item}"))?;
            ensure!(
                found.status != Status::Forgotten,
                "item {item} is forgotten: restore it first"
            );
            let kept = Kept {
                topic: keep(conversation, found)?,
                at_ms: now_ms,
            };
            found.by_owner.kept.push(kept.clone());
            found.revision = revision;
            memory.revision = revision;
            Ok(kept)
        })?;
        if let Some((_, kept)) = &kept {
            super::owner::audit(
                &self.audit,
                id,
                item,
                ChatMemoryEvent::Kept,
                Some(&kept.topic),
            );
        }
        Ok(kept)
    }
}

/// Why an item is offered to keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Offered {
    /// It still holds, and cites a turn the owner marked as a correction.
    Correction,
    /// It is a step of a procedure.
    Procedure,
}

/// Where keeping an item offered would go, unless the owner picks another place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Suggested {
    /// The owner's decisions: for a decision free of Microsoft 365 content.
    Decisions,
    /// A knowledge topic the owner names.
    Topic,
}

/// An item offered to keep.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Candidate {
    /// Its id.
    pub item: String,
    pub why: Offered,
    pub to: Suggested,
}

/// How many turns `conversation` has: questions with the answers they got, neither deleted.
pub fn turns(conversation: &Conversation) -> usize {
    let every = Audience::Local;
    conversation
        .seen_by(&Responder::Model { labels: &every })
        .turns
        .len()
}

/// Whether `conversation` is long: [`LONG_TURNS`] turns or more.
pub fn long(conversation: &Conversation) -> bool {
    turns(conversation) >= LONG_TURNS
}

/// The items of `memory` offered to keep at the end of `conversation`, once it is long and no
/// answer is coming in it, in their order: its corrections (its active items citing a turn the
/// owner marked a correction) and procedures (its steps), but those the owner kept or forgot
/// and those citing a message `conversation` doesn't hold. Offering them keeps nothing.
pub fn candidates(conversation: &Conversation, memory: &Memory) -> Vec<Candidate> {
    if !long(conversation) || !conversation.unanswered().is_empty() {
        return Vec::new();
    }
    memory
        .items
        .iter()
        .filter(|item| item.status != Status::Forgotten && item.by_owner.kept.is_empty())
        .filter(|item| {
            !item.sources.is_empty()
                && item
                    .sources
                    .iter()
                    .all(|id| held(conversation, id).is_some())
        })
        .filter_map(|item| {
            let why = if item.status == Status::Active && memory.corrects(item) {
                Offered::Correction
            } else if item.kind == Kind::Step {
                Offered::Procedure
            } else {
                return None;
            };
            let cited = item.sources.iter().filter_map(|id| held(conversation, id));
            let to = if item.kind == Kind::Decision && labels_in(cited).is_empty() {
                Suggested::Decisions
            } else {
                Suggested::Topic
            };
            Some(Candidate {
                item: item.id.clone(),
                why,
                to,
            })
        })
        .collect()
}

/// `conversation`'s message `id`, unless the owner deleted it.
pub(super) fn held<'a>(conversation: &'a Conversation, id: &str) -> Option<&'a Message> {
    conversation
        .messages
        .iter()
        .find(|m| !id.is_empty() && m.id == id && !m.is_deleted())
}

/// The Microsoft 365 sensitivity labels of the messages of `conversation` that `item` cites,
/// each once, sorted (none: it holds no such content); `None` when it cites none, or one that is
/// no longer there, so its labels aren't known.
pub(crate) fn labels_of_item(conversation: &Conversation, item: &Item) -> Option<Vec<String>> {
    let cited: Option<Vec<&Message>> = item
        .sources
        .iter()
        .map(|id| held(conversation, id))
        .collect();
    cited.filter(|cited| !cited.is_empty()).map(labels_in)
}

/// The Microsoft 365 sensitivity labels of what `messages` hold (see [`labels_of`]), each once,
/// sorted.
pub(super) fn labels_in<'m>(messages: impl IntoIterator<Item = &'m Message>) -> Vec<String> {
    let mut labels: Vec<String> = Vec::new();
    for message in messages {
        for label in labels_of(message) {
            if !labels.iter().any(|l| l.eq_ignore_ascii_case(label)) {
                labels.push(label.to_owned());
            }
        }
    }
    labels.sort();
    labels
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chats::With;
    use crate::chats::memory::owner::panel;
    use crate::chats::memory::owner::tests::{
        audited, labeled, noted, remember, said, store_in, talk,
    };
    use crate::chats::memory::{ByOwner, Loaded, read};
    use crate::trust::TrustStore;

    /// 2026-12-01 09:00:00 UTC, in milliseconds since the Unix epoch.
    const NINE: u64 = 1_796_115_600_000;

    /// #2067 Done when 2: "Keep this" keeps an item in a knowledge topic as a line saying it
    /// that names its conversation and the messages it cites by their ids, and in the owner's
    /// decisions as a decision of its words, said where it came from by the same ids; the item
    /// records each place it went, and each keep writes an audit line by the ids. An item drawn
    /// from Microsoft 365 content carries its label into the topic, and is refused, writing
    /// nothing, in the owner's decisions, which carry no label, and in a topic shared beyond its
    /// label. A forgotten item, one the memory doesn't have, and the owner's decisions named as a
    /// topic are refused too.
    #[test]
    fn keeping_an_item_records_its_conversation_and_messages_and_carries_its_labels() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(dir.path());
        let kb = KnowledgeBase::new(dir.path().join("knowledge"));
        let recipients = Recipients::new(TrustStore::default(), Vec::new());
        let squads = SquadStore::default();
        let (id, turns) = talk(
            &store,
            vec![
                (
                    "Do we ship on Fridays?",
                    said("local", "Yes: we ship on Fridays."),
                ),
                (
                    "What are the board numbers?",
                    labeled("42 million.", "Confidential"),
                ),
            ],
        );
        let [question, answer] = &turns[0];
        let board = &turns[1][1];
        let venue = Item {
            status: Status::Forgotten,
            ..noted("i3", Kind::Step, "Book the venue", &[answer])
        };
        let path = remember(
            &store,
            &id,
            vec![
                noted(
                    "i1",
                    Kind::Decision,
                    "We ship on Fridays",
                    &[question, answer],
                ),
                noted(
                    "i2",
                    Kind::Fact,
                    "The board numbers are 42 million",
                    &[board],
                ),
                venue,
            ],
        );
        let keep_as = |item: &str, to: To, at: u64| {
            store.keep_memory_item(&id, item, at, |conversation, found| {
                keep(&kb, conversation, found, &to, &recipients, &squads, at)
            })
        };
        let topic = |name: &str| To::Topic {
            name: name.to_owned(),
            scope: None,
        };
        let from = format!("chat conversation {id}, messages {question}, {answer}");

        let (_, kept) = keep_as("i1", topic("releases"), NINE).unwrap().unwrap();
        assert_eq!(
            kept,
            Kept {
                topic: "releases".to_owned(),
                at_ms: NINE,
            }
        );
        assert_eq!(
            kb.read("releases").unwrap(),
            format!("- Decision: We ship on Fridays (kept from {from}, 2026-12-01 09:00:00 UTC)\n")
        );
        assert_eq!(kb.sharing("releases").unwrap().scope, Scope::Own);
        let (memory, _) = keep_as("i1", To::Decisions, NINE + 1_000).unwrap().unwrap();
        let decided = decisions::decisions(&kb.read(decisions::TOPIC).unwrap());
        assert_eq!(decided.len(), 1);
        assert_eq!(decided[0].text, "We ship on Fridays");
        assert_eq!(decided[0].said, format!("kept from {from}"));
        let went: Vec<&str> = memory.items[0]
            .by_owner
            .kept
            .iter()
            .map(|kept| kept.topic.as_str())
            .collect();
        assert_eq!(went, ["releases", decisions::TOPIC]);
        assert_eq!(read(&path), Loaded::Kept(memory));

        let shared = To::Topic {
            name: "board".to_owned(),
            scope: Some(Scope::Any),
        };
        for (to, refused) in [
            (To::Decisions, "carry no label"),
            (shared, "labeled Confidential"),
        ] {
            let error = format!("{:#}", keep_as("i2", to, NINE).unwrap_err());
            assert!(error.contains(refused), "{error}");
        }
        assert!(kb.read_if_exists("board").unwrap().is_none());
        let decisions_now = decisions::decisions(&kb.read(decisions::TOPIC).unwrap());
        assert_eq!(decisions_now.len(), 1);
        let private = To::Topic {
            name: "board".to_owned(),
            scope: Some(Scope::Private),
        };
        keep_as("i2", private, NINE).unwrap().unwrap();
        let text = kb.read("board").unwrap();
        assert_eq!(parse_mark(&text), Some(vec!["Confidential".to_owned()]));
        assert!(text.contains(&format!("messages {board}")), "{text}");
        assert_eq!(kb.sharing("board").unwrap().scope, Scope::Private);

        for (item, to, refused) in [
            ("i3", topic("venues"), "forgotten"),
            ("i9", topic("venues"), "no item i9"),
            ("i1", topic(decisions::TOPIC), "owner's decisions"),
        ] {
            let error = format!("{:#}", keep_as(item, to, NINE).unwrap_err());
            assert!(error.contains(refused), "{error}");
        }
        assert!(kb.read_if_exists("venues").unwrap().is_none());
        let kept_in = |item: &str, topic: &str| {
            (
                ChatMemoryEvent::Kept,
                id.clone(),
                item.to_owned(),
                Some(topic.to_owned()),
            )
        };
        assert_eq!(
            audited(dir.path()),
            [
                kept_in("i1", "releases"),
                kept_in("i1", decisions::TOPIC),
                kept_in("i2", "board"),
            ]
        );
    }

    /// #2067 Done when 2: once a conversation has 20 turns and no answer is coming in it, its
    /// corrections (the active items citing a turn the owner marked one) and procedures (its
    /// steps) are offered to keep, a decision free of Microsoft 365 content to the owner's
    /// decisions and the others to a topic; never an item the owner forgot or kept already, nor
    /// one citing a message the conversation doesn't hold. With 19 turns, or with an answer
    /// coming, none is offered. Offering them keeps nothing: no knowledge is written, nothing is
    /// audited, and the memory is as it was.
    #[test]
    fn a_long_conversation_offers_its_corrections_and_procedures_and_offering_keeps_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(dir.path());
        let turns = (1..LONG_TURNS)
            .map(|n| ("And then?", said("local", &format!("Step {n}."))))
            .collect();
        let (id, turns) = talk(&store, turns);
        let answer = |n: usize| &turns[n - 1][1];
        let kept = ByOwner {
            kept: vec![Kept {
                topic: "runbook".to_owned(),
                at_ms: 1,
            }],
            ..ByOwner::default()
        };
        let elsewhere = "01ARZ3NDEKTSV4RRFFQ69G5FAV".to_owned();
        let path = remember(
            &store,
            &id,
            vec![
                noted("i1", Kind::Fact, "The deploy takes an hour", &[answer(3)]),
                noted("i2", Kind::Step, "Run the migration", &[answer(4)]),
                Item {
                    status: Status::Forgotten,
                    ..noted("i3", Kind::Step, "Page the on-call", &[answer(5)])
                },
                Item {
                    by_owner: kept,
                    ..noted("i4", Kind::Step, "Tag the release", &[answer(6)])
                },
                noted(
                    "i5",
                    Kind::Fact,
                    "Deploy from the release branch",
                    &[answer(10)],
                ),
                noted(
                    "i6",
                    Kind::Decision,
                    "Ship from the release branch",
                    &[&turns[9][0], answer(10)],
                ),
                Item {
                    status: Status::Resolved,
                    ..noted("i7", Kind::Fact, "Deploy from main", &[answer(10)])
                },
                noted("i8", Kind::Step, "Copy the backups", &[&elsewhere]),
            ],
        );
        store
            .mark_correction(&id, answer(10), true, 1)
            .unwrap()
            .unwrap();
        let before = std::fs::read(&path).unwrap();
        let offered = || {
            let conversation = store.get(&id).unwrap().unwrap();
            let Loaded::Kept(memory) = store.memory(&id) else {
                panic!("no memory");
            };
            let offered = candidates(&conversation, &memory);
            let loaded = Loaded::Kept(memory);
            assert_eq!(panel(&conversation, &loaded, 2_000, 1).candidates, offered);
            offered
        };
        assert_eq!(offered(), [], "19 turns");

        let local = With::Ask {
            target: "local".to_owned(),
            name: "local".to_owned(),
        };
        let asked = |task: u64, text: &str| {
            let question = Message::question(text, task, 10);
            store
                .ask(&id, local.clone(), question, &[])
                .unwrap()
                .unwrap();
        };
        asked(20, "Done?");
        store
            .answered(&id, Message::answer("local", "Done.", 20, 11))
            .unwrap()
            .unwrap();
        let offer = |item: &str, why: Offered, to: Suggested| Candidate {
            item: item.to_owned(),
            why,
            to,
        };
        assert_eq!(
            offered(),
            [
                offer("i2", Offered::Procedure, Suggested::Topic),
                offer("i5", Offered::Correction, Suggested::Topic),
                offer("i6", Offered::Correction, Suggested::Decisions),
            ]
        );
        asked(21, "Anything else?");
        assert_eq!(offered(), [], "an answer is coming");

        assert_eq!(
            std::fs::read(&path).unwrap(),
            before,
            "the memory is as it was"
        );
        assert!(!dir.path().join("knowledge").exists(), "nothing was kept");
        assert!(audited(dir.path()).is_empty());
    }
}
