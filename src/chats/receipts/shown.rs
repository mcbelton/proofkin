//! A receipt as the owner's page shows it (#3687): each thing its question's context used or
//! withheld, once, named as the memory's panel names it (see [`super::super::memory::owner`]),
//! where the receipt itself keeps only ids.
//!
//! - **A memory item** is named by its kind and words, with the messages it cites to link to,
//!   as the memory holds it now; one it no longer holds is `gone`.
//! - **A turn** is named by its question, on one line and cut short as the panel cuts it, with
//!   the question's place to link to. Its answer is never given. One whose question the
//!   conversation no longer holds is `deleted`, without a word of it.
//! - **A turn listed once**: the receipt keeps a turn the summary covers as withheld
//!   ([`Why::Summarized`]), and passages recalled from it as used. Here it is used, `summed`,
//!   and its passages are one entry with it. So is a turn left out for room of which passages
//!   went: used, with why the rest didn't.
//! - **Each other entry withheld** has why, as the receipt keeps it.
//!
//! It is derived each time the receipt is served; the receipt is kept as it was.

use std::collections::HashMap;

use serde::Serialize;

use super::Receipt;
use crate::chats::context::{Part, Why};
use crate::chats::memory::owner::Cited;
use crate::chats::memory::{Kind, Loaded, Status};
use crate::chats::{Conversation, Role};

/// The most characters of a question that name its turn, as `chatMemoryCut` cuts them on the
/// memory's panel (ui/app/23-chat-memory.js).
const NAME_CHARS: usize = 60;

/// What a question's context used and withheld, each thing once.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Shown {
    /// The memory items, the turns that went as their sum, then the passages and whole turns.
    pub used: Vec<Entry>,
    pub withheld: Vec<Entry>,
}

/// One thing a question's context used or withheld.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Entry {
    pub part: Part,
    /// `items` for a pinned item or the summary, `turn` for a turn or passages of one.
    #[serde(flatten)]
    pub what: What,
    /// The tokens it took; none when it was withheld, or went only as part of the memory's sum.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
    /// Its answer was cut to fit.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
    /// The turn went as part of the memory's sum.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub summed: bool,
    /// Why it was withheld; for a turn used only by passages, why the rest of it was.
    #[serde(flatten)]
    pub why: Option<Why>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum What {
    Items(Vec<ItemName>),
    Turn(TurnName),
}

/// A memory item, as the panel shows it now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItemName {
    pub id: String,
    #[serde(flatten)]
    pub says: Option<Says>,
    /// The memory no longer holds it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub gone: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Says {
    pub kind: Kind,
    pub text: String,
    pub status: Status,
    /// The messages it cites, as the panel links them.
    pub cites: Vec<Cited>,
}

/// A turn, by its question.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct TurnName {
    /// Its question's id: with `seq`, what the page shows the turn by.
    pub id: String,
    /// Its question's place in the conversation; none when it is deleted: then it isn't linked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    /// Its question, cut short; none when it is deleted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    /// The conversation no longer holds its question.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
    /// The conversation holds its question but no longer its answer.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub answer_deleted: bool,
}

/// What names the entries of a conversation's receipts: its messages, and its working memory's
/// items. Made once for all the receipts of a page.
pub struct Names<'a> {
    conversation: &'a Conversation,
    /// Each message's place, by its id.
    places: HashMap<&'a str, usize>,
    items: HashMap<&'a str, Says>,
    /// When the memory began numbering its items (see
    /// [`Memory::began_ms`](crate::chats::memory::Memory::began_ms)).
    began_ms: Option<u64>,
}

impl<'a> Names<'a> {
    pub fn of(conversation: &'a Conversation, memory: &'a Loaded) -> Self {
        let places: HashMap<&str, usize> = conversation
            .messages
            .iter()
            .enumerate()
            .filter(|(_, m)| !m.id.is_empty())
            .map(|(at, m)| (m.id.as_str(), at))
            .collect();
        let mut names = Self {
            conversation,
            places,
            items: HashMap::new(),
            began_ms: None,
        };
        if let Loaded::Kept(memory) = memory {
            names.began_ms = memory.began_ms;
            names.items = memory
                .items
                .iter()
                .map(|item| {
                    let cites = item
                        .sources
                        .iter()
                        .map(|id| Cited::of(id, names.at(id).map(|at| &conversation.messages[at])))
                        .collect();
                    let says = Says {
                        kind: item.kind,
                        text: item.text.clone(),
                        status: item.status,
                        cites,
                    };
                    (item.id.as_str(), says)
                })
                .collect();
        }
        names
    }

    /// The place of message `id`, unless the conversation no longer holds it.
    fn at(&self, id: &str) -> Option<usize> {
        self.places
            .get(id)
            .copied()
            .filter(|at| !self.conversation.messages[*at].is_deleted())
    }

    /// Item `id`, as it went with the question at `asked`. A memory made anew after its file
    /// was lost numbers its items from 1 again, so for a question asked before it began, an item
    /// with the same id is another one: the one that went is gone. In a memory saved before it
    /// kept when it began, only one that cites nothing from before the question is known to be
    /// another.
    fn item(&self, id: &str, asked: Option<usize>) -> ItemName {
        let asked = asked.map(|at| &self.conversation.messages[at]);
        let says = self.items.get(id).filter(|says| {
            asked.is_none_or(|asked| match self.began_ms {
                Some(began) => asked.at_ms >= began,
                None => says
                    .cites
                    .iter()
                    .filter_map(|cited| cited.seq)
                    .any(|seq| seq < asked.seq),
            })
        });
        ItemName {
            id: id.to_owned(),
            says: says.cloned(),
            gone: says.is_none(),
        }
    }

    /// The turn of messages `ids`: its question's and its answer's, or of one of them.
    fn turn(&self, ids: &[String]) -> TurnName {
        let messages = &self.conversation.messages;
        // A lone answer's question is the one it was asked as.
        let asked = ids.iter().find_map(|id| {
            let at = *self.places.get(id.as_str())?;
            match messages[at].role {
                Role::Answer if ids.len() == 1 => self
                    .conversation
                    .question_before(at, messages[at].task?)
                    .map(|(at, _)| at),
                Role::Owner => Some(at),
                _ => None,
            }
        });
        match asked.map(|at| &messages[at]).filter(|m| !m.is_deleted()) {
            Some(question) => TurnName {
                id: question.id.clone(),
                seq: Some(question.seq),
                question: Some(named(&question.text)),
                deleted: false,
                answer_deleted: ids.iter().any(|id| self.at(id).is_none()),
            },
            None => TurnName {
                id: ids.first().cloned().unwrap_or_default(),
                deleted: true,
                ..TurnName::default()
            },
        }
    }

    /// `receipt`, as the page shows it.
    pub fn shown(&self, receipt: &Receipt) -> Shown {
        let asked = self.places.get(receipt.question.as_str()).copied();
        let used = receipt.used.iter().map(|used| (used.part, &used.ids));
        let withheld = receipt.withheld.iter().map(|left| (left.part, &left.ids));
        // The turn each message is of, as the receipt has it: a passage names only its message.
        let turns: HashMap<&str, &[String]> = used
            .chain(withheld)
            .filter(|(part, _)| *part == Part::Turn)
            .flat_map(|(_, ids)| ids.iter().map(|id| (id.as_str(), ids.as_slice())))
            .collect();
        let entry = |part: Part, ids: &[String]| Entry {
            part,
            what: match part {
                Part::Pinned | Part::Summary => {
                    What::Items(ids.iter().map(|id| self.item(id, asked)).collect())
                }
                Part::Excerpt | Part::Turn => What::Turn(self.turn(ids)),
            },
            tokens: None,
            cut: false,
            summed: false,
            why: None,
        };

        let mut items = Vec::new();
        let mut went: Vec<Entry> = Vec::new();
        // Where each turn of `went` is, by its first message's id.
        let mut listed: HashMap<&str, usize> = HashMap::new();
        for used in &receipt.used {
            if matches!(used.part, Part::Pinned | Part::Summary) {
                items.push(Entry {
                    tokens: Some(used.tokens),
                    ..entry(used.part, &used.ids)
                });
                continue;
            }
            let ids = used
                .ids
                .first()
                .and_then(|id| turns.get(id.as_str()).copied())
                .unwrap_or(&used.ids);
            let turn = ids.first().map_or("", String::as_str);
            if let Some(at) = listed.get(turn) {
                let same = &mut went[*at];
                same.tokens = Some(same.tokens.unwrap_or_default() + used.tokens);
                same.cut |= used.cut;
                if used.part == Part::Turn {
                    same.part = Part::Turn;
                }
                continue;
            }
            listed.insert(turn, went.len());
            went.push(Entry {
                tokens: Some(used.tokens),
                cut: used.cut,
                ..entry(used.part, ids)
            });
        }

        let mut summed = Vec::new();
        let mut withheld = Vec::new();
        for left in &receipt.withheld {
            let turn = left.ids.first().filter(|_| left.part == Part::Turn);
            let same = turn.and_then(|id| listed.get(id.as_str()).copied());
            match (same, left.why == Why::Summarized) {
                (Some(at), true) => went[at].summed = true,
                (Some(at), false) => went[at].why = Some(left.why.clone()),
                (None, true) => summed.push(Entry {
                    summed: true,
                    ..entry(left.part, &left.ids)
                }),
                (None, false) => withheld.push(Entry {
                    why: Some(left.why.clone()),
                    ..entry(left.part, &left.ids)
                }),
            }
        }
        items.append(&mut summed);
        items.append(&mut went);
        Shown {
            used: items,
            withheld,
        }
    }
}

/// `question` on one line, cut short, to name its turn by.
fn named(question: &str) -> String {
    let line = question.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= NAME_CHARS {
        return line;
    }
    let cut: String = line.chars().take(NAME_CHARS - 1).collect();
    format!("{}…", cut.trim_end())
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::chats::context::{
        Budget, DEFAULT_CAP, Excerpt, Left, Recalled, Responder, Used, pack,
    };
    use crate::chats::memory::owner::tests::{labeled, noted, said, store_in, talk};
    use crate::chats::memory::{Covers, Memory};
    use crate::chats::{Message, With};
    use crate::workiq::content::Audience;

    /// A conversation of `turns`, with each turn's question's and answer's ids.
    fn talked(turns: Vec<(&str, Message)>) -> (Conversation, Vec<[String; 2]>) {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(dir.path());
        let (id, ids) = talk(&store, turns);
        (store.get(&id).unwrap().unwrap(), ids)
    }

    /// Asks one more question in `conversation`: its id.
    fn asks(conversation: &mut Conversation) -> String {
        let with = With::Ask {
            target: "local".to_owned(),
            name: "local".to_owned(),
        };
        assert!(conversation.ask(with, Message::question("And now?", 99, 100)));
        conversation.messages.last().unwrap().id.clone()
    }

    fn receipt(question: &str, used: Vec<Used>, withheld: Vec<Left>) -> Receipt {
        let nothing = pack(
            &Default::default(),
            Responder::Peer { key: "p" }.voice(),
            Some("And now?"),
            Budget::of(None, DEFAULT_CAP),
            &Default::default(),
        );
        Receipt {
            question: question.to_owned(),
            used,
            withheld,
            ..Receipt::of(&nothing, "And now?", &[])
        }
    }

    fn left(ids: &[String], why: Why) -> Left {
        Left {
            part: Part::Turn,
            ids: ids.to_vec(),
            why,
        }
    }

    fn passage(id: &str, tokens: u64) -> Used {
        Used {
            part: Part::Excerpt,
            ids: vec![id.to_owned()],
            tokens,
            cut: false,
        }
    }

    /// #3687: with a working memory, a turn that went as part of its sum is listed once, under
    /// Used and marked so, though the receipt keeps it as withheld and a passage recalled from
    /// it as used; the memory's items show their kinds and words. The receipt still holds what
    /// the pack recorded.
    #[test]
    fn a_turn_that_went_as_part_of_the_memorys_sum_is_listed_once_as_used() {
        let (mut conversation, ids) = talked(vec![
            ("Who owns the budget?", said("local", "Alice does.")),
            ("When is the launch?", said("local", "On May 4.")),
            ("Where is it?", said("local", "In Porto.")),
        ]);
        let mut pinned = noted("i2", Kind::Decision, "Launch on May 4", &[&ids[1][1]]);
        pinned.pinned = true;
        let memory = Memory {
            revision: 1,
            covers: Some(Covers {
                id: ids[1][1].clone(),
                seq: 3,
            }),
            added: 2,
            items: vec![
                noted("i1", Kind::Fact, "Alice owns the budget", &[&ids[0][1]]),
                pinned,
            ],
            ..Memory::default()
        };
        let every = Audience::Local;
        let responder = Responder::Model { labels: &every };
        let seen = conversation.seen_by(&responder);
        let recalled = Recalled::of(&memory, &seen).with_excerpts(vec![Excerpt {
            turn: 1,
            message: ids[0][1].clone(),
            answer: true,
            text: "Alice does.".to_owned(),
        }]);
        let packed = pack(
            &seen,
            responder.voice(),
            Some("And now?"),
            Budget::of(None, DEFAULT_CAP),
            &recalled.extras(),
        );
        let mut kept = Receipt::of(&packed, "And now?", &[]);
        kept.question = asks(&mut conversation);
        // As the issue saw it: the same message used and withheld.
        assert!(kept.used.iter().any(|used| used.ids == [ids[0][1].clone()]));
        assert!(kept.withheld.iter().any(|left| left.ids == ids[0]));

        let loaded = Loaded::Kept(memory);
        let shown = json!(Names::of(&conversation, &loaded).shown(&kept));
        let used = shown["used"].as_array().unwrap();
        let brief: Vec<Value> = used
            .iter()
            .map(|entry| {
                let name = match entry["items"].as_array() {
                    Some(items) => json!([items[0]["kind"], items[0]["text"]]),
                    None => json!([entry["turn"]["question"], entry["turn"]["seq"]]),
                };
                json!([entry["part"], name, entry["summed"] == true])
            })
            .collect();
        assert_eq!(
            brief,
            [
                json!(["pinned", ["decision", "Launch on May 4"], false]),
                json!(["summary", ["fact", "Alice owns the budget"], false]),
                json!(["turn", ["When is the launch?", 2], true]),
                json!(["excerpt", ["Who owns the budget?", 0], true]),
                json!(["turn", ["Where is it?", 4], false]),
            ]
        );
        assert_eq!(used[0]["items"][0]["cites"][0]["seq"], 3);
        assert!(used[2].get("tokens").is_none() && used[3]["tokens"].as_u64() > Some(0));
        assert_eq!(shown["withheld"], json!([]));
        assert_eq!(
            (&kept.used, &kept.withheld),
            (&packed.used, &packed.withheld)
        );
    }

    /// #3687: passages of one turn are one entry, and with the turn itself left out for room it
    /// is still listed once: used, with why the rest of it stayed out.
    #[test]
    fn passages_of_a_turn_left_out_for_room_are_one_entry_that_says_why_the_rest_stayed_out() {
        let (mut conversation, ids) =
            talked(vec![("Who owns the budget?", said("local", "Alice does."))]);
        let kept = receipt(
            &asks(&mut conversation),
            vec![passage(&ids[0][1], 50), passage(&ids[0][0], 7)],
            vec![left(&ids[0], Why::Room)],
        );
        let shown = json!(Names::of(&conversation, &Loaded::Missing).shown(&kept));
        assert_eq!(
            shown,
            json!({
                "used": [{
                    "part": "excerpt",
                    "turn": { "id": ids[0][0], "seq": 0, "question": "Who owns the budget?" },
                    "tokens": 57,
                    "why": "room",
                }],
                "withheld": [],
            })
        );
    }

    /// #3687: a turn whose question the owner deleted, or that the conversation doesn't have, is
    /// marked deleted without a word or a place to link to; one that lost only its answer keeps
    /// its question and says so. A memory item no longer held, or whose id a memory made anew
    /// gave to a later one, is gone, and one the owner forgot says that.
    #[test]
    fn what_the_conversation_no_longer_holds_is_marked_without_words() {
        let (mut conversation, ids) = talked(vec![
            ("Who owns the budget?", said("local", "Alice does.")),
            ("When is the launch?", said("local", "On May 4.")),
        ]);
        let question = asks(&mut conversation);
        conversation.delete_message(&ids[0][0], 200).unwrap();
        conversation.delete_message(&ids[1][1], 200).unwrap();
        let mut forgotten = noted("i1", Kind::Fact, "A launch is planned", &[&ids[1][0]]);
        forgotten.status = Status::Forgotten;
        let loaded = Loaded::Kept(Memory {
            revision: 1,
            added: 2,
            items: vec![
                forgotten,
                noted("i2", Kind::Goal, "Something later", &[&question]),
            ],
            ..Memory::default()
        });
        let elsewhere = ["Q-gone".to_owned(), "A-gone".to_owned()];
        let kept = receipt(
            &question,
            vec![Used {
                part: Part::Summary,
                ids: vec!["i1".to_owned(), "i2".to_owned(), "i3".to_owned()],
                tokens: 9,
                cut: false,
            }],
            vec![
                left(&ids[0], Why::Summarized),
                left(&ids[1], Why::Room),
                left(&elsewhere, Why::Room),
            ],
        );
        let shown = json!(Names::of(&conversation, &loaded).shown(&kept));
        let items = &shown["used"][0]["items"];
        assert_eq!(items[0]["status"], "forgotten");
        assert_eq!(items[0]["text"], "A launch is planned");
        assert_eq!(items[1], json!({ "id": "i2", "gone": true }));
        assert_eq!(items[2], json!({ "id": "i3", "gone": true }));
        assert_eq!(
            shown["used"][1],
            json!({
                "part": "turn",
                "turn": { "id": ids[0][0], "deleted": true },
                "summed": true,
            })
        );
        assert_eq!(
            shown["withheld"],
            json!([
                {
                    "part": "turn",
                    "turn": {
                        "id": ids[1][0],
                        "seq": 2,
                        "question": "When is the launch?",
                        "answer_deleted": true,
                    },
                    "why": "room",
                },
                { "part": "turn", "turn": { "id": "Q-gone", "deleted": true }, "why": "room" },
            ])
        );
    }

    /// #3687: a memory lost or corrupt and made anew numbers its items from 1 again, so an item
    /// that went with a question asked before that is gone, though another now has its id and
    /// cites a turn before the question. One that went with a question asked since is named, and
    /// still is once the memory is updated and rebuilt.
    #[test]
    fn an_item_of_a_memory_made_anew_since_the_question_is_gone_though_its_id_is_given_again() {
        use crate::chats::memory::{
            Base, Commit, MEMORY, Op, Patch, Rebuild, commit, mark, replace,
        };

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(MEMORY);
        let (mut conversation, ids) =
            talked(vec![("Who owns the budget?", said("local", "Alice does."))]);
        let question = asks(&mut conversation);
        let kept = receipt(
            &question,
            vec![Used {
                part: Part::Pinned,
                ids: vec!["i1".to_owned()],
                tokens: 9,
                cut: false,
            }],
            Vec::new(),
        );
        let item = |memory: &Memory, asked_ms: u64| {
            let mut conversation = conversation.clone();
            conversation.messages.last_mut().unwrap().at_ms = asked_ms;
            let loaded = Loaded::Kept(memory.clone());
            json!(Names::of(&conversation, &loaded).shown(&kept))["used"][0]["items"][0].clone()
        };
        let named_since = |memory: &Memory| {
            let began = memory.began_ms.expect("it says when it began");
            assert_eq!(item(memory, began - 1), json!({ "id": "i1", "gone": true }));
            assert_eq!(item(memory, began)["text"], "Bob leads the launch");
            began
        };
        let rebuilt = |revision: u64| Memory {
            revision,
            added: 1,
            items: vec![noted(
                "i1",
                Kind::Fact,
                "Bob leads the launch",
                &[&ids[0][1]],
            )],
            ..Memory::default()
        };
        let saved = |commit: Commit| match commit {
            Commit::Saved(memory) => memory,
            stale => panic!("nothing was saved: {stale:?}"),
        };
        let patch = |base: u64, ops: Vec<Op>| Patch {
            base,
            covers: Covers {
                id: ids[0][1].clone(),
                seq: 1,
            },
            ops,
        };

        std::fs::write(&path, "not a memory").unwrap();
        let (made, _) = replace(&path, Base::Corrupt, rebuilt(1), 2_000).unwrap();
        let began = named_since(&saved(made));
        let updated = commit(&path, &patch(1, Vec::new())).unwrap();
        assert_eq!(named_since(&saved(updated)), began);
        let (again, _) = replace(&path, Base::At(2), rebuilt(3), 2_000).unwrap();
        assert_eq!(named_since(&saved(again)), began);

        std::fs::remove_file(&path).unwrap();
        let (made, _) = replace(&path, Base::Missing, rebuilt(1), 2_000).unwrap();
        named_since(&saved(made));

        // Started empty by an edited message, or by a first update.
        std::fs::remove_file(&path).unwrap();
        mark(&path, Rebuild::Edited, &ids[0][0]).unwrap();
        let (made, _) = replace(&path, Base::At(1), rebuilt(2), 2_000).unwrap();
        named_since(&saved(made));
        std::fs::remove_file(&path).unwrap();
        let add = Op::Add {
            kind: Kind::Fact,
            text: "Bob leads the launch".to_owned(),
            sources: vec![ids[0][1].clone()],
            confidence: 0.9,
        };
        named_since(&saved(commit(&path, &patch(0, vec![add])).unwrap()));
    }

    /// #3687: each turn withheld says why, as the receipt keeps it: its labels, another
    /// responder's Microsoft 365 content, or the budget. It is named by its question on one
    /// line, cut short as the memory's panel cuts it, and never by its answer.
    #[test]
    fn each_turn_withheld_says_why_and_shows_only_its_question_cut_short() {
        let long = format!("What are\nthe board numbers {}", "again ".repeat(20));
        let peer = "7".repeat(64);
        let (conversation, ids) = talked(vec![
            (&long, labeled("42 million.", "Confidential")),
            ("Who leads?", said(&peer, &"Alice leads. ".repeat(4_000))),
        ]);
        let shown = |responder: &Responder<'_>| {
            let budget = Budget::of(None, 400);
            let packed = conversation.pack(responder, "And now?", budget, &Default::default());
            let kept = Receipt::of(&packed, "And now?", &[]);
            let shown = json!(Names::of(&conversation, &Loaded::Missing).shown(&kept));
            assert_eq!(shown["used"], json!([]));
            let text = shown.to_string();
            assert!(!text.contains("42 million") && !text.contains("Alice leads"));
            shown["withheld"].clone()
        };
        let board = json!({
            "id": ids[0][0],
            "seq": 0,
            "question": "What are the board numbers again again again again again ag…",
        });
        let leads = json!({ "id": ids[1][0], "seq": 2, "question": "Who leads?" });

        let general = Audience::peer(["General"]);
        assert_eq!(
            shown(&Responder::Model { labels: &general }),
            json!([
                { "part": "turn", "turn": board, "why": "labels", "labels": ["Confidential"] },
                { "part": "turn", "turn": leads, "why": "room" },
            ])
        );
        assert_eq!(
            shown(&Responder::Peer { key: &peer }),
            json!([
                { "part": "turn", "turn": board, "why": "m365" },
                { "part": "turn", "turn": leads, "why": "room" },
            ])
        );
    }
}
