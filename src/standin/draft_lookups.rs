//! What a draft of the owner's answer looks up for the message before it asks the owner
//! anything (#3799; see [`super::drafting`]): the topics allowed where it was asked, the
//! knowledge base, the answers the owner remembered for later (see [`super::remembering`]),
//! the owner's memory (what their Ask conversations remember, see
//! [`crate::chats::memory`]) and skills.
//!
//! Something bears on the message when it shares a word with it: one of four letters or more
//! that isn't a common one ([`telling`]). What shares the most comes first. Content with
//! sensitivity labels the stand-in's askers may not get is left out, each piece that bears on
//! the message with a line that says so, for the owner only.

use std::cmp::Reverse;
use std::collections::HashSet;

use super::topics::mark_not_allowed;
use super::{Topic, cut, one_line, remembering};
use crate::chats::memory::keep::labels_of_item;
use crate::chats::memory::{Loaded, Status};
use crate::chats::{Conversations, With};
use crate::factory::memory::{STOP_WORDS, may_have};
use crate::knowledge::{KnowledgeBase, front_matter, parse_mark};
use crate::profile::Profile;
use crate::skills::Skills;
use crate::workiq::content::UNKNOWN;

/// The most knowledge base topics a draft gets besides those of the stand-in's topics.
pub(super) const MAX_KNOWLEDGE: usize = 5;
/// The most items of the owner's memory a draft gets.
pub(super) const MAX_MEMORY: usize = 8;
/// The most conversations whose memory a draft looks in, the latest active first.
const MAX_CHATS: usize = 200;
/// The most pieces of the knowledge base, and of the memory, a draft says it left out.
const MAX_LEFT_OUT: usize = 5;
/// The most characters of a memory item's words a line for the owner gives.
const MAX_NAMED: usize = 80;
/// Words of messages that say nothing of what they are about, besides [`STOP_WORDS`].
const COMMON: &[&str] = &[
    "anyone", "ask", "asked", "good", "hello", "help", "know", "like", "made", "make", "many",
    "message", "much", "need", "please", "question", "said", "same", "some", "someone", "still",
    "sure", "take", "tell", "thank", "thing", "think", "time", "today", "want", "well", "were",
    "where", "while", "work", "yours",
];

/// What a lookup found for the message, and what it left out, in lines for the owner.
pub(super) struct Found<T> {
    pub found: Vec<T>,
    pub left_out: Vec<String>,
}

impl<T> Default for Found<T> {
    fn default() -> Self {
        Self {
            found: Vec::new(),
            left_out: Vec::new(),
        }
    }
}

/// The words of `text` that say what it is about: those of four letters or more that aren't
/// common ones, in lower case, a plural as its singular.
pub(super) fn telling(text: &str) -> HashSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| word.chars().count() >= 4)
        .map(str::to_lowercase)
        .filter(|word| !STOP_WORDS.contains(&word.as_str()))
        .map(|word| match word.strip_suffix('s') {
            Some(one) if !one.ends_with('s') => one.to_owned(),
            _ => word,
        })
        .filter(|word| !COMMON.contains(&word.as_str()))
        .collect()
}

/// How many of the words `asked` `text` shares.
fn shared(asked: &HashSet<String>, text: &str) -> usize {
    telling(text).intersection(asked).count()
}

/// The `most` of `scored` that score the most, those that score the same as they came.
fn best<T>(mut scored: Vec<(usize, T)>, most: usize) -> Vec<T> {
    scored.sort_by_key(|(score, _)| Reverse(*score));
    scored.into_iter().take(most).map(|(_, one)| one).collect()
}

/// A knowledge base topic's `text` without its front matter, which holds its labels.
fn body(text: &str) -> &str {
    front_matter(text).map_or(text, |(_, after)| after)
}

/// How many of the words `asked` the topic `topic` shares, in its name, what it covers and
/// its knowledge in `kb`.
pub(super) fn topic_shares(asked: &HashSet<String>, topic: &Topic, kb: &KnowledgeBase) -> usize {
    let mut text = format!("{} {}", topic.name, topic.description);
    for name in &topic.knowledge {
        text.push_str(&format!(" {name}"));
        if let Ok(Some(knowledge)) = kb.read_if_exists(name) {
            text.push_str(&format!("\n{}", body(&knowledge)));
        }
    }
    shared(asked, &text)
}

/// Those of `topics` that bear on the message of the words `asked`, with their knowledge in
/// `kb`.
pub(super) fn topics<'a>(
    asked: &HashSet<String>,
    topics: impl Iterator<Item = &'a Topic>,
    kb: &KnowledgeBase,
) -> Vec<&'a Topic> {
    let scored = topics
        .map(|topic| (topic_shares(asked, topic, kb), topic))
        .filter(|(score, _)| *score > 0)
        .collect();
    best(scored, usize::MAX)
}

/// The names of the topics of `kb` that bear on the message of the words `asked`, at most
/// [`MAX_KNOWLEDGE`], apart from those `of_topics` names (in lower case), which are read only
/// through the stand-in's topics they belong to. Those with labels other than `labels` are
/// left out, as is one that can't be read, when its name bears on the message.
pub(super) fn knowledge(
    asked: &HashSet<String>,
    kb: &KnowledgeBase,
    of_topics: &HashSet<String>,
    labels: &[String],
) -> Found<String> {
    let mut found = Vec::new();
    let mut left_out = Vec::new();
    for name in kb.names() {
        if of_topics.contains(&name.to_lowercase()) {
            continue;
        }
        let text = match kb.read_if_exists(&name) {
            Ok(Some(text)) => text,
            Ok(None) => continue,
            Err(e) => {
                let score = shared(asked, &name);
                if score > 0 {
                    left_out.push((
                        score,
                        format!("the knowledge base topic '{name}': it couldn't be read: {e:#}"),
                    ));
                }
                continue;
            }
        };
        let score = shared(asked, &format!("{name}\n{}", body(&text)));
        if score == 0 {
            continue;
        }
        match parse_mark(&text).and_then(|mark| mark_not_allowed(&name, &mark, labels)) {
            Some(why) => left_out.push((score, why.describe())),
            None => found.push((score, name)),
        }
    }
    Found {
        found: best(found, MAX_KNOWLEDGE),
        left_out: best(left_out, MAX_LEFT_OUT),
    }
}

/// An item of the owner's memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Remembered {
    /// What a draft's sources know it by.
    pub key: String,
    /// Its words, on one line.
    pub text: String,
    /// It as a prompt gives it, with its kind, like `Decision: …`.
    pub said: String,
    /// The title of the conversation that remembers it.
    pub chat: String,
}

/// The memory item that says `text`, named for the owner.
pub(super) fn named(text: &str) -> String {
    format!("{:?}", cut(&one_line(text), MAX_NAMED))
}

/// The items of `profile`'s owner's memory that bear on the message of the words `asked`, at
/// most [`MAX_MEMORY`]: what their Ask conversations remember, at hand and archived, never
/// what a private chat with other people does, nor what the owner forgot. An item from
/// Microsoft 365 content with labels other than `labels`, or from a message that is no longer
/// there, whose labels aren't known, is left out.
pub(super) async fn memory(
    profile: &Profile,
    asked: &HashSet<String>,
    labels: &[String],
) -> Found<Remembered> {
    if asked.is_empty() {
        return Found::default();
    }
    let chats = Conversations::of(profile);
    let (asked, labels) = (asked.clone(), labels.to_vec());
    let looked = tokio::task::spawn_blocking(move || remembered(&chats, &asked, &labels)).await;
    looked.unwrap_or_else(|e| Found {
        left_out: vec![format!("your memory: it couldn't be read: {e}")],
        ..Found::default()
    })
}

/// [`memory`], of the conversations `chats`.
fn remembered(
    chats: &Conversations,
    asked: &HashSet<String>,
    labels: &[String],
) -> Found<Remembered> {
    let mut unread = Vec::new();
    let mut held = Vec::new();
    for read in [chats.list(), chats.archived()] {
        match read {
            Ok(some) => held.extend(some),
            Err(e) => unread.push(format!("your memory: it couldn't be read: {e:#}")),
        }
    }
    let ask = held
        .iter()
        .filter(|conversation| matches!(conversation.with, With::Ask { .. }))
        .take(MAX_CHATS);
    let mut found = Vec::new();
    let mut left_out = Vec::new();
    let mut given = HashSet::new();
    for conversation in ask {
        let memory = match chats.memory(&conversation.id) {
            Loaded::Kept(memory) => memory,
            Loaded::Missing => continue,
            Loaded::Corrupt { .. } => {
                let chat = named(&conversation.title);
                unread.push(format!("your memory of the chat {chat}: it can't be read"));
                continue;
            }
        };
        for item in &memory.items {
            let score = shared(asked, &item.text);
            if item.status == Status::Forgotten || score == 0 {
                continue;
            }
            let why = match labels_of_item(conversation, item) {
                Some(of) => labels_not_allowed(&of, labels),
                None => Some("a message it comes from is gone, so its labels aren't known".into()),
            };
            if let Some(why) = why {
                left_out.push((score, format!("your memory {}: {why}", named(&item.text))));
            } else if given.insert(item.text.to_lowercase()) {
                let one = Remembered {
                    key: format!("memory:{}/{}", conversation.id, item.id),
                    text: one_line(&item.text),
                    said: item.said(),
                    chat: one_line(&conversation.title),
                };
                found.push((score, one));
            }
        }
    }
    unread.extend(best(left_out, MAX_LEFT_OUT));
    unread.truncate(MAX_LEFT_OUT);
    Found {
        found: best(found, MAX_MEMORY),
        left_out: unread,
    }
}

/// The answers `profile`'s owner remembered for later (see [`remembering`]) that bear on the
/// message of the words `asked`, at most [`MAX_MEMORY`], the latest first among those that
/// share as much: never one about the message `entry` itself, whose answers its drafts get
/// anyway. One the owner gave labels other than `labels` is left out.
pub(super) fn answers(
    profile: &Profile,
    asked: &HashSet<String>,
    labels: &[String],
    entry: &str,
) -> Found<remembering::Item> {
    let items = match remembering::items(profile) {
        Ok(items) => items,
        Err(e) => {
            let line = format!("your remembered answers: they couldn't be read: {e:#}");
            return Found {
                found: Vec::new(),
                left_out: vec![line],
            };
        }
    };
    let mut found = Vec::new();
    let mut left_out = Vec::new();
    for item in items.into_iter().rev().filter(|item| item.entry != entry) {
        let score = shared(asked, &format!("{}\n{}", item.question, item.answer));
        if score == 0 {
            continue;
        }
        if may_have(labels, &item.labels) {
            found.push((score, item));
        } else {
            let line = format!(
                "your remembered answer to {}: you labeled it {}, which the stand-in's askers \
                 may not get",
                named(&item.question),
                item.labels.join(", ")
            );
            left_out.push((score, line));
        }
    }
    Found {
        found: best(found, MAX_MEMORY),
        left_out: best(left_out, MAX_LEFT_OUT),
    }
}

/// Why content with the labels `of` may not go to askers who may get `labels`, if it may not.
fn labels_not_allowed(of: &[String], labels: &[String]) -> Option<String> {
    if may_have(labels, of) {
        return None;
    }
    if of
        .iter()
        .any(|label| label.trim().eq_ignore_ascii_case(UNKNOWN))
    {
        return Some(
            "it comes from Microsoft 365 content without label information, which the \
             stand-in's askers may not get"
                .to_owned(),
        );
    }
    let beyond: Vec<&str> = of
        .iter()
        .filter(|label| !may_have(labels, std::slice::from_ref(label)))
        .map(String::as_str)
        .collect();
    Some(format!(
        "it comes from Microsoft 365 content (labels: {}) that the stand-in's askers may not get",
        beyond.join(", ")
    ))
}

/// The instructions of the skills `names` of `store`, as [`Skills::instructions`] gives them,
/// with the names of those it has: one that is gone or can't be read is left out alone.
pub(super) fn skills(store: &Skills, names: &[String]) -> (String, Found<String>) {
    let mut looked = Found::default();
    for name in names {
        match store.instructions(std::slice::from_ref(name)) {
            Ok(text) if text.trim().is_empty() => looked
                .left_out
                .push(format!("the skill {name}: it has no instructions here")),
            Ok(_) => looked.found.push(name.clone()),
            Err(e) => looked.left_out.push(format!("the skill {name}: {e:#}")),
        }
    }
    if looked.found.is_empty() {
        return (String::new(), looked);
    }
    match store.instructions(&looked.found) {
        Ok(text) => (text, looked),
        Err(e) => {
            looked.found.clear();
            looked.left_out.push(format!("the skills: {e:#}"));
            (String::new(), looked)
        }
    }
}
