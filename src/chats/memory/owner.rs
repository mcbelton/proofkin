//! The owner's changes to a conversation's working memory (#2067, phase 5 of #2062), and its
//! panel, "What this conversation remembers". Only the owner makes them, through their own web
//! UI's routes (see `src/ui/chat_memory.rs`), which no peer, model, tool or agent connected over
//! MCP or A2A reaches: nothing else calls them.
//!
//! - **The panel** ([`panel`]) shows the memory's items, each with the messages it cites,
//!   linked by their place in its conversation ([`Cited`]): a message the conversation's turn
//!   log doesn't hold, as one of another conversation's, isn't linked. Each item says the
//!   Microsoft 365 sensitivity labels of what it cites, which keeping it carries (see
//!   [`super::keep`]), and whether it cites a correction. The forgotten items are shown apart,
//!   with the turns marked as corrections and, at the end of a long conversation, the items
//!   offered to keep (see [`super::keep::candidates`]). Showing it changes nothing.
//! - **Editing** an item ([`Change::Edit`]) gives it the owner's words, on one line, secrets
//!   redacted. It cites the messages it cited, so it goes to the responders it went to (see
//!   [`Memory::seen_by`]); no patch changes its words after (see [`super::check`]), no save over
//!   the size limit merges or drops it, and a rebuild keeps it as it is.
//! - **Pinning** ([`Change::Pin`]) puts an item among a question's pinned items, for the
//!   responders that may see each message it cites, as before.
//! - **Forgetting** ([`Change::Forget`]) archives an item: kept in `memory.json`, it goes to no
//!   responder, takes no room and no patch changes it or adds again what it says, though a
//!   rebuild or a correction sends its turn again (see [`super::check`]), until the owner
//!   restores it as it was.
//!   Forgetting and restoring each write a line in the audit log naming the item and its
//!   conversation by their ids, never what it says.
//! - **A correction** ([`correct`]): the owner marks an answer's turn a correction. The next
//!   update sends the light model that turn again, even when the memory took it in already,
//!   saying it is a correction, so the items it corrects are updated or resolved, citing it (see
//!   [`super::update`]).
//!
//! Each change raises the memory's revision, so an update made from it before is made again
//! from the memory as the owner left it.

use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;

use super::keep::{Candidate, candidates, held, labels_in, long};
use super::update::Lag;
use super::{
    Correction, Forgot, Item, Kind, Loaded, MEMORY, Memory, Rebuild, Status, item_text, read, write,
};
use crate::audit::{AuditLog, ChatMemoryEvent, ChatMemoryRecord};
use crate::chats::{Conversation, Conversations, Message, Role};

/// A change the owner makes to an item of a working memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// It says `text` now (see [`item_text`]), and is of `kind` when given.
    Edit { text: String, kind: Option<Kind> },
    /// It is pinned, or no longer.
    Pin(bool),
    /// It is forgotten, or restored as it was before.
    Forget(bool),
}

impl Change {
    /// What the audit log notes of it: forgetting or restoring an item.
    fn audited(&self) -> Option<ChatMemoryEvent> {
        match self {
            Self::Forget(true) => Some(ChatMemoryEvent::Forgotten),
            Self::Forget(false) => Some(ChatMemoryEvent::Restored),
            Self::Edit { .. } | Self::Pin(_) => None,
        }
    }
}

/// Makes `change` to item `id` of `memory`, as the owner asked at `now_ms`, at the memory's
/// next revision. An item edited says the owner's words, as sure as can be, and cites what it
/// cited; one forgotten keeps what it was, to be restored so. Refused, changing nothing, when
/// the memory has no such item, when it is forgotten (but to restore it) or isn't (to restore
/// it), or to edit it to say nothing.
pub fn make(memory: &mut Memory, id: &str, change: &Change, now_ms: u64) -> Result<()> {
    let revision = memory.revision + 1;
    let item = memory
        .items
        .iter_mut()
        .find(|item| item.id == id)
        .with_context(|| format!("the working memory has no item {id}"))?;
    let forgotten = item.status == Status::Forgotten;
    match change {
        Change::Forget(false) => {
            ensure!(forgotten, "item {id} isn't forgotten");
            item.status = item
                .by_owner
                .forgot
                .take()
                .map_or(Status::Active, |forgot| forgot.was);
        }
        _ if forgotten => bail!("item {id} is forgotten: restore it first"),
        Change::Forget(true) => {
            item.by_owner.forgot = Some(Forgot {
                at_ms: now_ms,
                was: item.status,
            });
            item.status = Status::Forgotten;
        }
        Change::Pin(pinned) => item.pinned = *pinned,
        Change::Edit { text, kind } => {
            let text = item_text(text);
            ensure!(
                !text.is_empty(),
                "an item can't say nothing: forget it instead"
            );
            item.text = text;
            if let Some(kind) = kind {
                item.kind = *kind;
            }
            item.confidence = 1.0;
            item.by_owner.edited_ms = Some(now_ms);
        }
    }
    item.revision = revision;
    memory.revision = revision;
    Ok(())
}

/// Marks the turn of answer `answer` of `conversation` a correction (`marked`), or no longer
/// one, in its working memory `memory`, as the owner asked at `now_ms`, at the memory's next
/// revision. Marked, it is pending: the next update sends the light model the turn again,
/// saying it is a correction (marked again, it is sent again). Refused, changing nothing, for a
/// message that isn't an answer of `conversation`'s, one that told why no answer came, one the
/// owner deleted or whose question they deleted, and, unmarking, for one not marked.
pub fn correct(
    memory: &mut Memory,
    conversation: &Conversation,
    answer: &str,
    marked: bool,
    now_ms: u64,
) -> Result<()> {
    if marked {
        let (question, answer) = turn_of(conversation, answer)?;
        let correction = Correction {
            question: question.id.clone(),
            answer: answer.id.clone(),
            at_ms: now_ms,
            pending: true,
        };
        match memory
            .corrections
            .iter_mut()
            .find(|kept| kept.answer == correction.answer)
        {
            Some(kept) => *kept = correction,
            None => memory.corrections.push(correction),
        }
    } else {
        let before = memory.corrections.len();
        memory
            .corrections
            .retain(|correction| correction.answer != answer);
        ensure!(
            memory.corrections.len() < before,
            "that answer isn't marked as a correction"
        );
    }
    memory.revision += 1;
    Ok(())
}

/// The question and the answer of the turn answer `answer` (its id) ends in `conversation`.
fn turn_of<'a>(conversation: &'a Conversation, answer: &str) -> Result<(&'a Message, &'a Message)> {
    let (at, message) = conversation
        .messages
        .iter()
        .enumerate()
        .find(|(_, m)| !answer.is_empty() && m.id == answer && !m.is_deleted())
        .context("this conversation has no such message")?;
    ensure!(
        message.role == Role::Answer && message.ended.is_none(),
        "only an answer can be marked as a correction"
    );
    let question = message
        .task
        .and_then(|task| conversation.question_before(at, task))
        .map(|(_, question)| question)
        .filter(|question| !question.is_deleted())
        .context("this answer's question was deleted: its turn is in no working memory")?;
    Ok((question, message))
}

impl Conversations {
    /// Makes the owner's `change` to item `item` of conversation `id`'s working memory, at hand
    /// or archived, under the folder's lock (see [`make`]), and saves it. Forgetting or
    /// restoring it writes a line in the audit log naming the item and the conversation by
    /// their ids, never what it says. The memory as it is now; none when there is no such
    /// conversation.
    pub fn change_memory_item(
        &self,
        id: &str,
        item: &str,
        change: &Change,
        now_ms: u64,
    ) -> Result<Option<Memory>> {
        let changed = self.change_memory(id, |_, memory| make(memory, item, change, now_ms))?;
        if changed.is_some()
            && let Some(event) = change.audited()
        {
            audit(&self.audit, id, item, event, None);
        }
        Ok(changed.map(|(memory, ())| memory))
    }

    /// Marks the turn of answer `answer` of conversation `id`, at hand or archived, a
    /// correction (`marked`) in its working memory, or no longer one, as the owner asked at
    /// `now_ms` (see [`correct`]), under the folder's lock. The memory as it is now; none when
    /// there is no such conversation.
    pub fn mark_correction(
        &self,
        id: &str,
        answer: &str,
        marked: bool,
        now_ms: u64,
    ) -> Result<Option<Memory>> {
        let changed = self.change_memory(id, |conversation, memory| {
            correct(memory, conversation, answer, marked, now_ms)
        })?;
        Ok(changed.map(|(memory, ())| memory))
    }

    /// Changes conversation `id`'s working memory, at hand or archived, with `change`, given
    /// the conversation as it is, under the folder's lock, and saves it unless `change` fails:
    /// the memory then, and what `change` returned. A memory that is missing is changed from an
    /// empty one due for a rebuild, so the next update makes it whole from the turn log. None
    /// when there is no such conversation; refused when it isn't kept in a folder of its own
    /// yet, or its memory can't be read, until a rebuild makes it anew.
    pub(super) fn change_memory<T>(
        &self,
        id: &str,
        change: impl FnOnce(&Conversation, &mut Memory) -> Result<T>,
    ) -> Result<Option<(Memory, T)>> {
        let _lock = self.shelves.lock()?;
        let Some(conversation) = self.get(id)? else {
            return Ok(None);
        };
        let folder = self
            .folder_of(id)?
            .context("this conversation has no working memory yet: its next answer starts one")?;
        let path = folder.join(MEMORY);
        let mut memory = match read(&path) {
            Loaded::Kept(memory) => memory,
            Loaded::Missing => Memory {
                due: Some(Rebuild::Missing),
                ..Memory::default()
            },
            Loaded::Corrupt { why } => bail!(
                "the working memory can't be changed until it is rebuilt from the turn log: {why}"
            ),
        };
        let value = change(&conversation, &mut memory)?;
        write(&path, &memory)?;
        Ok(Some((memory, value)))
    }
}

/// Writes the audit line saying the owner's `event` on item `item` of conversation
/// `conversation`'s working memory, naming them by their ids and the knowledge topic it went
/// to (`topic`), in the audit log at `log`.
pub(super) fn audit(
    log: &Path,
    conversation: &str,
    item: &str,
    event: ChatMemoryEvent,
    topic: Option<&str>,
) {
    AuditLog::new(log.to_owned()).record_chat_memory(ChatMemoryRecord {
        ts_ms: 0,
        chat_memory: event,
        conversation: conversation.to_owned(),
        item: item.to_owned(),
        topic: topic.map(str::to_owned),
    });
}

/// A message an item cites, as the panel links it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Cited {
    /// Its id.
    pub id: String,
    /// Its place in the conversation, which the panel links to; none when the conversation's
    /// turn log doesn't hold it, as a message of another conversation, or the owner deleted it:
    /// then it isn't linked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    /// Who wrote it, when it is linked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<Role>,
}

impl Cited {
    /// Message `id`, linked to `message`, it as the conversation holds it, if it does.
    pub(in crate::chats) fn of(id: &str, message: Option<&Message>) -> Self {
        Self {
            id: id.to_owned(),
            seq: message.map(|m| m.seq),
            role: message.map(|m| m.role),
        }
    }
}

/// One of a working memory's items as the owner's panel shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Shown<'a> {
    #[serde(flatten)]
    pub item: &'a Item,
    /// The messages it cites, in its order.
    pub cites: Vec<Cited>,
    /// The Microsoft 365 sensitivity labels of what it cites (`unknown` for content without
    /// label information): keeping it in a topic carries them (see [`super::keep`]).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    /// It cites a turn the owner marked as a correction.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub correction: bool,
}

/// A turn the owner marked as a correction, as the panel shows it: linked by its answer's
/// place, when the conversation holds it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Marked<'a> {
    #[serde(flatten)]
    pub correction: &'a Correction,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
}

/// How a working memory was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Kept,
    /// There is none yet.
    Missing,
    /// It can't be read: the next update rebuilds it from the turn log.
    Corrupt,
}

/// What the panel of a conversation's working memory shows: "What this conversation
/// remembers".
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Panel<'a> {
    pub state: State,
    /// Why it can't be read, when it is corrupt.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<&'a str>,
    /// Its revision: 0 before its first save.
    pub revision: u64,
    /// Its items but the forgotten ones, in their order.
    pub items: Vec<Shown<'a>>,
    /// Its forgotten items, which the owner may restore.
    pub forgotten: Vec<Shown<'a>>,
    /// The turns the owner marked as corrections.
    pub corrections: Vec<Marked<'a>>,
    /// How many characters its items take (see [`Memory::chars`]), and its limit.
    pub chars: usize,
    pub limit: u32,
    /// How far it is behind its conversation.
    pub behind: Lag,
    /// The conversation is long (see [`super::keep::LONG_TURNS`]).
    pub long: bool,
    /// The items offered to keep, at the end of a long conversation (see [`candidates`]).
    pub candidates: Vec<Candidate>,
}

/// What the panel of `conversation`'s working memory, `loaded`, shows at `now_ms`, within the
/// owner's limit of `limit` characters. Only `conversation`'s messages are linked.
pub fn panel<'a>(
    conversation: &Conversation,
    loaded: &'a Loaded,
    limit: u32,
    now_ms: u64,
) -> Panel<'a> {
    let (state, why, memory) = match loaded {
        Loaded::Kept(memory) => (State::Kept, None, Some(memory)),
        Loaded::Missing => (State::Missing, None, None),
        Loaded::Corrupt { why } => (State::Corrupt, Some(why.as_str()), None),
    };
    let none = Memory::default();
    let behind = Lag::of(conversation, memory.unwrap_or(&none), now_ms);
    let mut panel = Panel {
        state,
        why,
        revision: 0,
        items: Vec::new(),
        forgotten: Vec::new(),
        corrections: Vec::new(),
        chars: 0,
        limit,
        behind,
        long: long(conversation),
        candidates: Vec::new(),
    };
    let Some(memory) = memory else {
        return panel;
    };
    let shown = |item: &'a Item| {
        let messages: Vec<Option<&Message>> = item
            .sources
            .iter()
            .map(|id| held(conversation, id))
            .collect();
        Shown {
            item,
            cites: item
                .sources
                .iter()
                .zip(&messages)
                .map(|(id, message)| Cited::of(id, *message))
                .collect(),
            labels: labels_in(messages.into_iter().flatten()),
            correction: memory.corrects(item),
        }
    };
    for item in &memory.items {
        if item.status == Status::Forgotten {
            panel.forgotten.push(shown(item));
        } else {
            panel.items.push(shown(item));
        }
    }
    panel.revision = memory.revision;
    panel.corrections = memory
        .corrections
        .iter()
        .map(|correction| Marked {
            correction,
            seq: held(conversation, &correction.answer).map(|m| m.seq),
        })
        .collect();
    panel.chars = memory.chars();
    panel.candidates = candidates(conversation, memory);
    panel
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::HashSet;
    use std::path::PathBuf;

    use super::*;
    use crate::audit::AuditRecord;
    use crate::chats::With;
    use crate::chats::context::Responder;
    use crate::chats::memory::{Claim, Commit, Covers, Judge, Op, Patch, Why, check, commit, fit};
    use crate::workiq::content::{Audience, Source};

    /// The conversations kept in `dir`, with their audit log beside them.
    pub(crate) fn store_in(dir: &Path) -> Conversations {
        Conversations::in_dir(dir.join("chats"), dir.join("audit.jsonl"))
    }

    /// A new conversation in `store` with `turns`, each a question and the answer it got, asked
    /// as the turn's number: its id, and each turn's question's and answer's ids.
    pub(crate) fn talk(
        store: &Conversations,
        turns: Vec<(&str, Message)>,
    ) -> (String, Vec<[String; 2]>) {
        let asked = |by: &str| With::Ask {
            target: by.to_owned(),
            name: by.to_owned(),
        };
        let (conversation, _) = store.start(asked("local"), 1, |_| false).unwrap();
        let mut ids = Vec::new();
        for (task, (question, answer)) in (1..).zip(turns) {
            let with = asked(answer.by.as_deref().unwrap_or("local"));
            let question = Message::question(question, task, answer.at_ms);
            let asked = store
                .ask(&conversation.id, with, question, &[])
                .unwrap()
                .unwrap();
            let question = asked.messages.last().unwrap().id.clone();
            let answer = Message {
                task: Some(task),
                ..answer
            };
            let (answered, added) = store.answered(&conversation.id, answer).unwrap().unwrap();
            assert!(added);
            ids.push([question, answered.messages.last().unwrap().id.clone()]);
        }
        (conversation.id, ids)
    }

    /// `by`'s answer saying `text`.
    pub(crate) fn said(by: &str, text: &str) -> Message {
        Message::answer(by, text, 0, 10)
    }

    /// Microsoft 365 Copilot's answer saying `text`, citing a document labeled `label`.
    pub(crate) fn labeled(text: &str, label: &str) -> Message {
        let source = Source {
            title: "Board deck".to_owned(),
            kind: "document".to_owned(),
            label: label.to_owned(),
            link: None,
        };
        Message::answer("workiq", text, 0, 10)
            .with_sources(&[source], 0)
            .for_account("acct".to_owned())
    }

    /// Active item `id` of `kind` saying `text`, citing `sources`.
    pub(crate) fn noted(id: &str, kind: Kind, text: &str, sources: &[&String]) -> Item {
        Item {
            id: id.to_owned(),
            kind,
            text: text.to_owned(),
            sources: sources.iter().map(|id| (*id).clone()).collect(),
            revision: 1,
            status: Status::Active,
            pinned: false,
            confidence: 0.9,
            by_owner: Default::default(),
        }
    }

    /// `items` saved as conversation `id`'s working memory, at revision 1: its file.
    pub(crate) fn remember(store: &Conversations, id: &str, items: Vec<Item>) -> PathBuf {
        let path = store.folder_of(id).unwrap().unwrap().join(MEMORY);
        let added = items
            .iter()
            .filter_map(|item| item.id.strip_prefix('i')?.parse::<u64>().ok())
            .max()
            .unwrap_or(0);
        let memory = Memory {
            revision: 1,
            added,
            items,
            ..Memory::default()
        };
        write(&path, &memory).unwrap();
        path
    }

    /// What the owner did with memory items, as the audit log in `dir` has it, oldest first.
    pub(in crate::chats::memory) fn audited(
        dir: &Path,
    ) -> Vec<(ChatMemoryEvent, String, String, Option<String>)> {
        AuditLog::read_records(&dir.join("audit.jsonl"), 100)
            .unwrap()
            .into_iter()
            .filter_map(|record| match record {
                AuditRecord::ChatMemory(record) => Some((
                    record.chat_memory,
                    record.conversation,
                    record.item,
                    record.topic,
                )),
                _ => None,
            })
            .collect()
    }

    fn ids(items: &[&Item]) -> Vec<String> {
        items.iter().map(|item| item.id.clone()).collect()
    }

    /// #2067 Done when 1: forgetting an item archives it. It stays in `memory.json` as it was,
    /// resolved and pinned, but goes to no responder, takes no room, and nothing changes it,
    /// not an update made from the memory before, until the owner restores it, as it was.
    /// Forgetting and restoring each write an audit line naming the item and its conversation by
    /// their ids, never what it says.
    #[test]
    fn forgetting_an_item_archives_it_and_restoring_brings_it_back_each_audited_by_its_id() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(dir.path());
        let (id, turns) = talk(
            &store,
            vec![
                ("When is the launch?", said("local", "On May 4.")),
                ("Where?", said("local", "In Lisbon.")),
            ],
        );
        let (first, second) = (&turns[0][1], &turns[1][1]);
        let lisbon = Item {
            pinned: true,
            status: Status::Resolved,
            ..noted("i2", Kind::Decision, "Hold the launch in Lisbon", &[second])
        };
        let may = noted("i1", Kind::Fact, "The launch is on May 4", &[first]);
        let path = remember(&store, &id, vec![may.clone(), lisbon.clone()]);

        let forgot = store
            .change_memory_item(&id, "i2", &Change::Forget(true), 1_000)
            .unwrap()
            .unwrap();
        let item = &forgot.items[1];
        assert_eq!(
            (item.id.as_str(), item.status, item.pinned, item.revision),
            ("i2", Status::Forgotten, true, 2)
        );
        let was = Forgot {
            at_ms: 1_000,
            was: Status::Resolved,
        };
        assert_eq!(item.by_owner.forgot, Some(was));
        assert_eq!(read(&path), Loaded::Kept(forgot.clone()), "archived");
        assert_eq!(ids(&forgot.seen_by(|_| true)), ["i1"], "it goes to no one");
        assert_eq!(
            forgot.chars(),
            may.said().chars().count(),
            "it takes no room"
        );

        let stale = Patch {
            base: 1,
            covers: Covers {
                id: second.clone(),
                seq: 3,
            },
            ops: vec![Op::Update {
                id: "i2".to_owned(),
                kind: None,
                text: Some("Hold it in Porto".to_owned()),
                sources: vec![second.clone()],
                confidence: None,
            }],
        };
        let out_of_date = Commit::OutOfDate {
            base: 1,
            revision: 2,
        };
        assert_eq!(commit(&path, &stale).unwrap(), out_of_date);
        let porto = Change::Edit {
            text: "Hold it in Porto".to_owned(),
            kind: None,
        };
        for change in [Change::Forget(true), Change::Pin(false), porto] {
            let error = store
                .change_memory_item(&id, "i2", &change, 2_000)
                .unwrap_err();
            assert!(format!("{error:#}").contains("forgotten"), "{error:#}");
        }
        assert_eq!(read(&path), Loaded::Kept(forgot), "nothing changed it");

        let restored = store
            .change_memory_item(&id, "i2", &Change::Forget(false), 3_000)
            .unwrap()
            .unwrap();
        assert_eq!(
            restored.items[1],
            Item {
                revision: 3,
                ..lisbon
            },
            "as it was"
        );
        assert_eq!(ids(&restored.seen_by(|_| true)), ["i1", "i2"]);
        for (item, refused) in [("i2", "isn't forgotten"), ("i9", "no item i9")] {
            let error = store
                .change_memory_item(&id, item, &Change::Forget(false), 4_000)
                .unwrap_err();
            assert!(format!("{error:#}").contains(refused), "{error:#}");
        }

        assert_eq!(
            audited(dir.path()),
            [
                (
                    ChatMemoryEvent::Forgotten,
                    id.clone(),
                    "i2".to_owned(),
                    None
                ),
                (ChatMemoryEvent::Restored, id.clone(), "i2".to_owned(), None),
            ]
        );
        let log = std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap();
        for words in ["Lisbon", "Porto", "launch"] {
            assert!(!log.contains(words), "{log}");
        }
    }

    /// A judge that supports each claim, and says no item says again what one the owner forgot
    /// says.
    struct Agrees;

    #[async_trait::async_trait]
    impl Judge for Agrees {
        async fn supports(&self, _: &Claim<'_>, _: &[&Message]) -> Result<bool> {
            Ok(true)
        }

        async fn restates(&self, _: &Claim<'_>, _: &Item) -> Result<bool> {
            Ok(false)
        }
    }

    /// #2067 Done when 1: the owner edits an item to their words, on one line with secrets
    /// redacted and of another kind, and pins and unpins it: it cites what it cited, and each
    /// change raises the memory's revision. Their words stay theirs: the faithfulness check
    /// drops an update's change to its text, though the judge would support it, while an update
    /// may still cite more for it or resolve it; and a save over the size limit never drops it.
    #[tokio::test]
    async fn an_item_the_owner_edits_cites_what_it_cited_and_their_words_stay_theirs() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(dir.path());
        let (id, turns) = talk(
            &store,
            vec![
                ("When is the launch?", said("local", "On May 4.")),
                ("Has it moved?", said("local", "Yes: to May 6.")),
            ],
        );
        let (first, second) = (&turns[0][1], &turns[1][1]);
        remember(
            &store,
            &id,
            vec![
                noted("i1", Kind::Fact, "The launch is on May 4", &[first]),
                noted("i2", Kind::Fact, "The venue is booked", &[first]),
            ],
        );
        let secret = format!("ghp_{}", "a1B2".repeat(9));
        let words = Change::Edit {
            text: format!("We launch on May 4\nat 10:00 UTC, with {secret}"),
            kind: Some(Kind::Decision),
        };
        let edited = store
            .change_memory_item(&id, "i1", &words, 5_000)
            .unwrap()
            .unwrap();
        let item = &edited.items[0];
        assert!(
            item.text
                .starts_with("We launch on May 4 at 10:00 UTC, with "),
            "{}",
            item.text
        );
        assert!(!item.text.contains(&secret), "{}", item.text);
        assert_eq!(
            (item.kind, item.confidence, item.by_owner.edited_ms),
            (Kind::Decision, 1.0, Some(5_000))
        );
        assert_eq!(
            item.sources,
            std::slice::from_ref(first),
            "it cites what it cited"
        );
        let nothing = Change::Edit {
            text: " \n ".to_owned(),
            kind: None,
        };
        assert!(
            store
                .change_memory_item(&id, "i1", &nothing, 6_000)
                .is_err()
        );
        let pinned = store
            .change_memory_item(&id, "i1", &Change::Pin(true), 6_000)
            .unwrap()
            .unwrap();
        assert!(pinned.items[0].pinned);
        let memory = store
            .change_memory_item(&id, "i1", &Change::Pin(false), 7_000)
            .unwrap()
            .unwrap();
        assert!(!memory.items[0].pinned && memory.items[0].edited());
        assert_eq!(memory.revision, 4);
        assert!(audited(dir.path()).is_empty(), "nothing forgotten or kept");

        let log = store.get(&id).unwrap().unwrap().messages;
        let update = |text: Option<&str>| Op::Update {
            id: "i1".to_owned(),
            kind: None,
            text: text.map(str::to_owned),
            sources: vec![second.clone()],
            confidence: None,
        };
        let (rewrite, cite) = (update(Some("We launch on May 6")), update(None));
        let resolve = Op::Resolve {
            id: "i1".to_owned(),
            sources: vec![second.clone()],
        };
        let patch = Patch {
            base: memory.revision,
            covers: Covers {
                id: second.clone(),
                seq: 3,
            },
            ops: vec![rewrite, cite.clone(), resolve.clone()],
        };
        let checked = check(&memory, patch, &log, &Agrees).await;
        assert_eq!(checked.patch.ops, [cite, resolve]);
        let whys: Vec<&Why> = checked.dropped.iter().map(|dropped| &dropped.why).collect();
        assert_eq!(
            whys,
            [&Why::NoItem {
                id: "i1".to_owned()
            }]
        );

        let mut tight = memory.clone();
        assert_eq!(fit(&mut tight, 10).dropped, ["i2"]);
        assert_eq!(ids(&tight.items.iter().collect::<Vec<_>>()), ["i1"]);
    }

    /// #2067: the panel of a conversation links only the messages that conversation holds: a
    /// source an item names from another conversation isn't linked, and nothing of the other
    /// conversation's memory shows. Each item says the Microsoft 365 labels of what it cites.
    /// The owner's edits, pins, forgets and restores keep the audiences phases 2 to 4 enforce:
    /// a peer gets only the items drawn from the turns it answered, never a pinned one drawn
    /// from Microsoft 365's labeled turn; Microsoft 365 only its own; this agent's model each
    /// item its label policy allows whose messages the conversation holds; a forgotten item, no
    /// one.
    #[test]
    fn the_panel_links_only_its_conversations_messages_and_the_owners_changes_keep_audiences() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(dir.path());
        let peer = "7".repeat(64);
        let (id, turns) = talk(
            &store,
            vec![
                ("When is the launch?", said("local", "On May 4.")),
                ("What is the budget?", said(&peer, "Two million.")),
                (
                    "What are the board numbers?",
                    labeled("42 million.", "Confidential"),
                ),
            ],
        );
        let (other, elsewhere) = talk(
            &store,
            vec![("Where is the offsite?", said("local", "In Porto."))],
        );
        let (launch, budget, board) = (&turns[0][1], &turns[1][1], &turns[2][1]);
        let porto = &elsewhere[0][1];
        remember(
            &store,
            &id,
            vec![
                noted("i1", Kind::Fact, "The launch is on May 4", &[launch]),
                noted("i2", Kind::Fact, "The budget is two million", &[budget]),
                noted(
                    "i3",
                    Kind::Fact,
                    "The board numbers are 42 million",
                    &[board],
                ),
                noted("i4", Kind::Fact, "The offsite is in Porto", &[porto]),
                noted(
                    "i5",
                    Kind::Fact,
                    "Budget against board numbers",
                    &[budget, board],
                ),
            ],
        );
        remember(
            &store,
            &other,
            vec![noted("i1", Kind::Step, "Book the venue in Porto", &[porto])],
        );
        let euros = Change::Edit {
            text: "The budget is two million euros".to_owned(),
            kind: None,
        };
        for (item, change) in [
            ("i3", Change::Pin(true)),
            ("i2", euros),
            ("i1", Change::Forget(true)),
            ("i1", Change::Forget(false)),
            ("i5", Change::Forget(true)),
        ] {
            store
                .change_memory_item(&id, item, &change, 1_000)
                .unwrap()
                .unwrap();
        }

        let conversation = store.get(&id).unwrap().unwrap();
        let loaded = store.memory(&id);
        let ours = panel(&conversation, &loaded, 2_000, 2_000);
        let shown: Vec<_> = ours
            .items
            .iter()
            .map(|shown| {
                let seqs: Vec<Option<u64>> = shown.cites.iter().map(|cited| cited.seq).collect();
                (shown.item.id.as_str(), seqs, shown.labels.join(","))
            })
            .collect();
        assert_eq!(
            shown,
            [
                ("i1", vec![Some(1)], String::new()),
                ("i2", vec![Some(3)], String::new()),
                ("i3", vec![Some(5)], "Confidential".to_owned()),
                ("i4", vec![None], String::new()),
            ]
        );
        assert_eq!(ours.items[0].cites[0].role, Some(Role::Answer));
        assert_eq!(ours.items[3].cites[0].role, None, "not linked");
        let forgotten: Vec<&str> = ours.forgotten.iter().map(|s| s.item.id.as_str()).collect();
        assert_eq!(forgotten, ["i5"]);
        assert_eq!(ours.forgotten[0].labels, ["Confidential"]);
        let json = serde_json::to_string(&ours).unwrap();
        assert!(!json.contains("Book the venue"), "{json}");
        let theirs_loaded = store.memory(&other);
        let theirs = panel(
            &store.get(&other).unwrap().unwrap(),
            &theirs_loaded,
            2_000,
            2_000,
        );
        let json = serde_json::to_string(&theirs).unwrap();
        for ours in ["launch", "budget", "board", "offsite"] {
            assert!(!json.contains(ours), "{json}");
        }
        assert_eq!(theirs.items[0].cites[0].seq, Some(1));

        let Loaded::Kept(memory) = loaded else {
            panic!("no memory");
        };
        let gets = |responder: &Responder<'_>| -> Vec<String> {
            let seen = conversation.seen_by(responder);
            let visible: HashSet<&str> = seen.turns.iter().flat_map(|turn| turn.ids).collect();
            ids(&memory.seen_by(|id| visible.contains(id)))
        };
        assert_eq!(gets(&Responder::Peer { key: &peer }), ["i2"]);
        let workiq = Responder::WorkIq {
            target: "workiq",
            account: "acct",
        };
        assert_eq!(gets(&workiq), ["i3"]);
        let every = Audience::Local;
        assert_eq!(
            gets(&Responder::Model { labels: &every }),
            ["i1", "i2", "i3"]
        );
        let general = Audience::peer(["General"]);
        assert_eq!(gets(&Responder::Model { labels: &general }), ["i1", "i2"]);
    }
}
