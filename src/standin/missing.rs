//! What Try it says is missing for the stand-in to answer a question it took a message for,
//! and where the owner adds it (see docs/stand-in.md, "The Try it tab"): a topic that covers
//! the question, one in answer mode, topics for the place it was asked in, or knowledge about
//! it in the topic it was routed to. Its words name views of the web UI, which its links let
//! the page open, and where a topic is missing, it offers one prefilled from the question's
//! subject, with a warning when the question may be about a subject the stand-in never answers,
//! and none when the question has all of that subject's words.

use super::listening::{Place, PlaceTopics};
use super::*;

/// The Stand-in dialog's Topics tab.
const TOPICS: Link = Link {
    view: "standin-topics",
    label: "Topics",
};
/// The Stand-in dialog's Where it listens tab.
const WHERE_IT_LISTENS: Link = Link {
    view: "standin-listening",
    label: "Where it listens",
};
/// The Knowledge panel's Import from Microsoft 365.
const IMPORT: Link = Link {
    view: "knowledge-import",
    label: "Knowledge › Import from Microsoft 365",
};

/// The most words of a question its subject has.
const SUBJECT_WORDS: usize = 4;
/// The most characters of a question its subject has.
const SUBJECT_CHARS: usize = 60;

/// Words questions ask with, which say nothing of what they are about: in lowercase, without
/// apostrophes.
const ASKING: &[&str] = &[
    "a", "about", "also", "am", "an", "and", "any", "anybody", "anyone", "anything", "are", "aren",
    "at", "be", "been", "can", "cant", "could", "d", "did", "do", "does", "doesnt", "dont", "for",
    "from", "get", "got", "had", "has", "have", "hello", "help", "hey", "hi", "how", "hows", "i",
    "id", "if", "im", "in", "is", "isnt", "it", "its", "know", "ll", "m", "me", "my", "need", "of",
    "on", "or", "our", "please", "re", "right", "s", "should", "so", "some", "someone", "t",
    "tell", "thank", "thanks", "that", "the", "there", "theres", "this", "to", "us", "ve", "was",
    "we", "were", "what", "whats", "when", "where", "wheres", "which", "who", "whos", "why",
    "will", "with", "would", "you", "your",
];

/// Whether `word` is one questions ask with (see [`ASKING`]), whatever its case and
/// apostrophes.
pub(super) fn asking(word: &str) -> bool {
    let bare: String = word.chars().filter(|c| !matches!(c, '\'' | '’')).collect();
    ASKING.contains(&bare.to_lowercase().as_str())
}

/// A view of the web UI that Try it's words name, which the page can open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Link {
    /// The view: `standin-topics` (the Stand-in dialog's Topics tab), `standin-listening`
    /// (its Where it listens tab) or `knowledge-import` (the Knowledge panel's Import from
    /// Microsoft 365).
    pub view: &'static str,
    /// The view as the words name it, like "Topics".
    pub label: &'static str,
}

/// A topic Try it offers to add, prefilled from the question's subject.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NewTopic {
    /// Its name: the subject's words in lowercase, joined by '-'; none when that can't be a
    /// topic's name.
    pub name: Option<String>,
    /// What it covers: the subject.
    pub about: String,
    /// The knowledge base topics whose names have every word of the subject, to answer from.
    pub knowledge: Vec<String>,
}

/// What Try it says is missing for the stand-in to answer a question it took a message for,
/// and where to add it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Missing {
    /// What the stand-in lacked (see [`Lacking`]): `topics` (it has none), `topic` (none
    /// covers the question), `answer-mode` (none is in answer mode), `place-topics` (the place
    /// answers from none) or `knowledge` (the topic it was routed to has no knowledge about
    /// it).
    pub what: Lacking,
    /// The question's subject, in a few of its own words (see [`subject_of`]).
    pub subject: String,
    /// What is missing and where to add it, in words, naming the views of `links`.
    pub shown: String,
    /// The views the words name, in their order.
    pub links: Vec<Link>,
    /// The topic to add, prefilled from the subject, when a topic is what the words say to
    /// add.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub add_topic: Option<NewTopic>,
}

impl Missing {
    /// What is missing for the stand-in to answer `question`, asked in `place`, as `judgment`
    /// lacked it (see [`Judgment::lacking`]), with the topics of `kb` to answer from; none
    /// when it lacked nothing the owner can add. The question's subject is never one of the
    /// owner's names (`owner`, see [`subject_of`]), and neither is the topic it offers.
    pub(super) fn of(
        standin: &StandIn,
        judgment: &Judgment,
        question: &str,
        place: &Place,
        kb: &KnowledgeBase,
        owner: &[String],
    ) -> Option<Self> {
        let what = judgment.lacking?;
        let subject = subject_of(question, owner);
        let never = (what == Lacking::Topics)
            .then(|| possible_never(standin, question))
            .flatten();
        if let Some(PossibleNever {
            subject: never,
            named: true,
        }) = &never
        {
            return Some(Self {
                what,
                subject,
                shown: format!(
                    "This question may be about {never:?}, a subject the stand-in never answers \
                     even with a topic."
                ),
                links: Vec::new(),
                add_topic: None,
            });
        }
        let topics = TOPICS.label;
        let with_knowledge = format!("with knowledge about it ({})", IMPORT.label);
        let no_topic = || {
            let shown =
                format!("No topic covers '{subject}': add a topic in {topics}, {with_knowledge}.");
            (shown, vec![TOPICS, IMPORT])
        };
        let (mut shown, links) = match what {
            Lacking::Topics => no_topic(),
            Lacking::Topic => match (&place.name, &place.topics) {
                (Some(name), PlaceTopics::Picked(_)) => {
                    let shown = format!(
                        "No topic {name} answers from covers '{subject}': add one in {topics}, \
                         {with_knowledge}, and pick it for the place in {}.",
                        WHERE_IT_LISTENS.label
                    );
                    (shown, vec![TOPICS, IMPORT, WHERE_IT_LISTENS])
                }
                _ => no_topic(),
            },
            Lacking::AnswerMode => match (&place.name, &place.topics) {
                (Some(name), PlaceTopics::Picked(_)) => {
                    let shown = format!(
                        "No topic {name} answers from is in answer mode: set one to answer in \
                         {topics}, or add one there that covers '{subject}', {with_knowledge}, \
                         and pick it for the place in {}.",
                        WHERE_IT_LISTENS.label
                    );
                    (shown, vec![TOPICS, IMPORT, WHERE_IT_LISTENS])
                }
                _ => {
                    let shown = format!(
                        "No topic is in answer mode: set one to answer in {topics}, or add a \
                         topic there that covers '{subject}', {with_knowledge}."
                    );
                    (shown, vec![TOPICS, IMPORT])
                }
            },
            Lacking::PlaceTopics => {
                let name = place
                    .name
                    .as_deref()
                    .unwrap_or("the place where it was asked");
                let shown = format!(
                    "{} answers from none of your topics: pick its topics in {}.",
                    capitalized(name),
                    WHERE_IT_LISTENS.label
                );
                (shown, vec![WHERE_IT_LISTENS])
            }
            Lacking::Knowledge => {
                let topic = judgment.topic.as_deref().unwrap_or_default();
                let shown = format!(
                    "The knowledge of the topic '{topic}' doesn't cover '{subject}': add \
                     knowledge about it ({}) to a knowledge base topic it answers from, or give \
                     it other knowledge in {topics}.",
                    IMPORT.label
                );
                (shown, vec![IMPORT, TOPICS])
            }
        };
        if let Some(never) = never {
            shown.push_str(&format!(
                " This question may be about {:?}: the stand-in never answers that subject, even \
                 with a topic.",
                never.subject
            ));
        }
        let adds_topic = matches!(what, Lacking::Topics | Lacking::Topic | Lacking::AnswerMode);
        let add_topic = adds_topic.then(|| NewTopic::of(&subject, kb, owner));
        Some(Self {
            what,
            subject,
            shown,
            links,
            add_topic,
        })
    }
}

/// A never-answer subject a question may be about (see [`possible_never`]).
struct PossibleNever {
    subject: String,
    /// Whether the question has all of the subject's own words, not only some or a synonym.
    named: bool,
}

/// Without topics the model doesn't route. For the suggestion alone, look anywhere in the
/// question, not just in its short title, for a subject with all its words there, in any order
/// (rule 5 took the question if they were together), else for one with a word or a common
/// synonym there. The latter is only a guess: "raise" and "secret" are developers' words too.
fn possible_never(standin: &StandIn, question: &str) -> Option<PossibleNever> {
    use super::setup::suggestions::words;

    let subjects = standin.never_subjects();
    let mut asked = words(question);
    let named = subjects.iter().find(|subject| {
        let own = words(subject);
        !own.is_empty() && own.is_subset(&asked)
    });
    if let Some(subject) = named {
        return Some(PossibleNever {
            subject: subject.clone(),
            named: true,
        });
    }
    for group in [
        "compensation pay paid salary wage bonus bonuses raise payroll paycheck payslip remuneration",
        "hr personnel",
        "legal lawyer attorney lawsuit",
        "health medical illness sickness",
        "personal private",
        "password passcode credential",
        "secret confidential",
        "travel trip",
    ] {
        let synonyms = words(group);
        if !asked.is_disjoint(&synonyms) {
            asked.extend(synonyms);
        }
    }
    // "Matters" alone doesn't point to HR, legal or personal matters.
    asked.remove("matter");
    subjects
        .into_iter()
        .find(|subject| !asked.is_disjoint(&words(subject)))
        .map(|subject| PossibleNever {
            subject,
            named: false,
        })
}

impl NewTopic {
    /// The topic to add for `subject`, answering from the topics of `kb` whose names have
    /// every word of it, and named for it, but never for one of the owner's names (`owner`).
    fn of(subject: &str, kb: &KnowledgeBase, owner: &[String]) -> Self {
        let theirs = owner_words(owner);
        let mut words = words_of(subject);
        words.retain(|word| !theirs.contains(word));
        let knowledge = kb
            .names()
            .into_iter()
            .filter(|name| {
                let theirs = words_of(name);
                !words.is_empty() && words.iter().all(|word| theirs.contains(word))
            })
            .collect();
        Self {
            name: topic_name(&words),
            about: subject.to_owned(),
            knowledge,
        }
    }
}

/// The subject of `question`, in a few of its own words, for Try it to name what is missing:
/// its first run of names (words with a capital letter or a digit that questions don't ask
/// with), like Plex in "Plex tsg?", and for a run of acronyms, the words just before them that
/// say which one, like "back up" in "the back up IC"; else its first words that questions
/// don't ask with; at most [`SUBJECT_WORDS`] of them; else the question itself. Never one of
/// the owner's names (`owner`: their name and the names that mention them), which a question
/// to them often starts with, as in "Thanks Belton, who is the backup IC?": that is the
/// question's addressee, not its subject. On one line, at most [`SUBJECT_CHARS`] characters.
pub(super) fn subject_of(question: &str, owner: &[String]) -> String {
    let theirs = owner_words(owner);
    let words: Vec<&str> = question
        .split(|c: char| !(c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '\'' | '’')))
        .map(|word| word.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|word| !word.is_empty())
        .collect();
    let owners = |word: &str| words_of(word).iter().any(|part| theirs.contains(part));
    let skipped = |word: &str| asking(word) || owners(word);
    let named =
        |word: &str| !skipped(word) && word.chars().any(|c| c.is_uppercase() || c.is_ascii_digit());
    let mut picked: Vec<&str> = Vec::new();
    if let Some(start) = words.iter().position(|word| named(word)) {
        let names: Vec<&str> = words[start..]
            .iter()
            .copied()
            .take_while(|word| named(word))
            .take(SUBJECT_WORDS)
            .collect();
        let room = SUBJECT_WORDS - names.len();
        // An acronym alone, like IC, says little: the words just before it say which one.
        let acronyms = names
            .iter()
            .all(|word| word.chars().count() <= 4 && word.chars().all(|c| c.is_ascii_uppercase()));
        let mut before: Vec<&str> = words[..start]
            .iter()
            .rev()
            .copied()
            .take_while(|word| acronyms && !skipped(word))
            .take(room)
            .collect();
        before.reverse();
        picked = before.into_iter().chain(names).collect();
    }
    if picked.is_empty() {
        picked = words
            .iter()
            .copied()
            .filter(|word| !skipped(word))
            .take(SUBJECT_WORDS)
            .collect();
    }
    let subject = if !picked.is_empty() {
        picked.join(" ")
    } else if words.iter().any(|word| owners(word)) {
        let rest: Vec<&str> = words.iter().copied().filter(|word| !owners(word)).collect();
        if rest.is_empty() {
            "this question".to_owned()
        } else {
            rest.join(" ")
        }
    } else {
        one_line(question)
    };
    cut(&subject, SUBJECT_CHARS)
}

/// The words of the owner's names `owner`, in lowercase.
fn owner_words(owner: &[String]) -> Vec<String> {
    owner.iter().flat_map(|name| words_of(name)).collect()
}

/// The words of `text`, in lowercase: its runs of letters and digits.
fn words_of(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// `words` as a topic's name: those of ASCII letters and digits, joined by '-', as many as fit
/// in 64 characters, if that can be a topic's name (see [`Topic::check`]).
fn topic_name(words: &[String]) -> Option<String> {
    let mut name = String::new();
    for word in words
        .iter()
        .filter(|word| word.chars().all(|c| c.is_ascii_alphanumeric()))
    {
        let more = word.len() + usize::from(!name.is_empty());
        if name.len() + more > 64 {
            break;
        }
        if !name.is_empty() {
            name.push('-');
        }
        name.push_str(word);
    }
    let reserved = RESERVED_TOPIC_NAMES
        .iter()
        .any(|reserved| name.eq_ignore_ascii_case(reserved));
    (crate::profile::name_ok(&name) && !reserved).then_some(name)
}

/// `text` with its first letter in capitals, to start a sentence.
fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}
