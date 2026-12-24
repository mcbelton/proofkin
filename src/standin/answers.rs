//! The owner's answers to the questions waiting in the stand-in's queue (see
//! docs/stand-in.md): `proofkin standin queue answer` and the queue's Answer in the web UI.
//!
//! The owner writes an answer to a question in the queue, then sends it to the asker, saves
//! it to one of the stand-in's topics, or both. Sending posts it as the owner where the
//! question was asked (see [`send_to`] and [`chats::post_owner_answer`]), its Markdown as
//! sanitized Teams HTML, lists, bold and links included (#2825): in a Teams chat,
//! quoting the question, with Work IQ's `replyWithQuote`; in a watched Teams channel, in the
//! question's thread, with `create_entity` and the thread's `replies`. A channel's question
//! logged before the log kept its thread can't be sent, only saved. An answer the owner wrote
//! is their own words, so it carries no label. One that started from the stand-in model's
//! draft (see [`super::drafting`]) carries the stand-in's AI label and says the owner reviewed
//! it, as a held draft's send does (see [`super::drafts`]), when sent and when saved. Saving
//! appends the question and the answer to the first knowledge base topic the stand-in topic
//! answers from, as an FAQ entry with a heading of its own ("Answered by *Name* on *date*."),
//! which the stand-in's next answers from that topic recall. Either marks the question done.
//!
//! Everything is checked before anything is sent or saved. A send that fails is logged, and
//! then nothing is saved and the question still waits. Every answer is logged in the
//! question's entry in the stand-in's log, with whether it was sent and where it was saved
//! (see [`log::record_answer`]), and the Work IQ call in the profile's audit file.

use std::sync::Arc;

use anyhow::Result;

use super::away::Failure;
use super::channels::{self, Thread};
use super::chats::{self, NotPosted};
use super::log::{self, Entry, OwnerAnswer, Posting, Saved};
use super::reactions::{self, Emoji, Reacted, Reaction};
use super::{StandIn, cut, one_line, owner_name};
use crate::profile::Profile;
use crate::workiq::audit::Audit;
use crate::workiq::client::Client;
use crate::workiq::notice::check_chat_id;

/// The longest answer the owner may write, in characters.
pub const MAX_ANSWER: usize = 4000;

/// The longest question an FAQ entry's heading keeps, in characters.
const MAX_HEADING: usize = 200;

/// The owner's answer to a question in the queue, and what to do with it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Answer {
    /// The answer, in the owner's words.
    pub text: String,
    /// Whether to send it to the asker, in the question's Teams chat or channel thread.
    pub send: bool,
    /// The stand-in topic to save it to as an FAQ entry, if any.
    pub save_to: Option<String>,
    /// Whether it started from the stand-in model's draft (see [`super::drafting`]): then it
    /// carries the stand-in's AI label and says the owner reviewed it.
    pub drafted: bool,
}

/// `text`, the owner's answer, as sent or saved (`done`: "sent" or "saved"): as it is, or,
/// when it started from the stand-in model's draft (`drafted`), with the stand-in's AI label
/// first and the line saying `profile`'s owner reviewed it last, as a held draft's send says
/// it (see [`super::drafts::send`]).
fn as_given(profile: &Profile, text: &str, drafted: bool, done: &str) -> Result<String> {
    if !drafted {
        return Ok(text.to_owned());
    }
    let standin = StandIn::load(&profile.standin_path())?;
    let owner = owner_name(profile);
    let reviewed = format!("{owner} reviewed this answer before it was {done}.");
    Ok(standin
        .reply(&owner, &format!("{text}\n\n{reviewed}"))
        .text()
        .to_owned())
}

/// Why an answer wasn't taken: what is wrong with it, naming the field (`id`, `text`, `send`
/// or `topic`), or that sending it failed (`sent` is then true, and the failure logged).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub field: &'static str,
    pub reason: String,
    pub sent: bool,
}

impl Refused {
    pub(super) fn error(field: &'static str, reason: impl Into<String>) -> anyhow::Error {
        anyhow::Error::new(Self {
            field,
            reason: reason.into(),
            sent: false,
        })
    }
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reason)
    }
}

impl std::error::Error for Refused {}

/// The Work IQ client of `profile`'s account, recording its calls in the profile's audit file,
/// where the profile's own budget counts them: the owner's answers are their commands.
pub fn connect(profile: &Profile) -> Result<Client> {
    let audit = Arc::new(Audit::for_profile(profile));
    Ok(crate::workiq::connect(profile)?.with_audit(audit))
}

/// Answers the question `id` waiting in `profile`'s queue at `now` with `answer`: sends it to
/// the asker, connecting to Work IQ with `connect`, saves it to a topic, or both (see the
/// module's documentation), then marks the question done. Fails with a [`Refused`] for an
/// answer that can't be taken as given, changing nothing, and for a send that failed, which is
/// logged. Returns the question's entry as changed.
pub async fn answer(
    profile: &Profile,
    id: &str,
    answer: &Answer,
    connect: impl FnOnce() -> Result<Client>,
    now: u64,
) -> Result<Entry> {
    let entry =
        log::waiting(profile, id, now).map_err(|e| Refused::error("id", format!("{e:#}")))?;
    let text = answer.text.trim();
    if text.is_empty() {
        return Err(Refused::error("text", "write your answer first"));
    }
    if text.chars().count() > MAX_ANSWER {
        return Err(Refused::error(
            "text",
            format!("the answer is longer than {MAX_ANSWER} characters: shorten it"),
        ));
    }
    if !answer.send && answer.save_to.is_none() {
        return Err(Refused::error(
            "send",
            "choose what to do with your answer: send it to the asker, save it to a topic, or \
             both",
        ));
    }
    let to = if answer.send {
        Some(send_to(&entry).map_err(|why| Refused::error("send", why))?)
    } else {
        None
    };
    let target = match &answer.save_to {
        Some(name) => Some(save_target(profile, name)?),
        None => None,
    };
    let posted_text = as_given(profile, text, answer.drafted, "sent")?;
    let saved_text = as_given(profile, text, answer.drafted, "saved")?;

    let mut sent = None;
    if let Some(to) = to {
        let client = connect();
        let posted = chats::post_owner_answer(client.as_ref().ok(), &to, &posted_text, None);
        match posted.await {
            Ok(id) => sent = Some(Posting::Posted { at: now, id }),
            Err(not_posted) => {
                let error = not_sent(not_posted);
                let failed = OwnerAnswer {
                    at: now,
                    text: text.to_owned(),
                    sent: Some(Posting::Failed {
                        at: now,
                        error: error.clone(),
                    }),
                    saved: None,
                    drafted: answer.drafted,
                };
                log::record_answer(profile, &entry.id, failed)?;
                return Err(anyhow::Error::new(Refused {
                    field: "send",
                    reason: format!(
                        "your answer wasn't sent: {error}. Nothing was saved, and the question \
                         still waits for you"
                    ),
                    sent: true,
                }));
            }
        }
    }

    let saved = match target {
        Some(saved) => {
            let faq = faq_entry(&entry.question, &saved_text, &owner_name(profile), now);
            let added = save(profile, &saved.knowledge, &faq);
            if let Err(e) = added {
                if sent.is_some() {
                    let answered = OwnerAnswer {
                        at: now,
                        text: text.to_owned(),
                        sent,
                        saved: None,
                        drafted: answer.drafted,
                    };
                    log::record_answer(profile, &entry.id, answered)?;
                    anyhow::bail!(
                        "your answer was sent and the question marked done, but saving it to \
                         the topic {} failed: {e:#}",
                        saved.topic
                    );
                }
                return Err(e);
            }
            Some(saved)
        }
        None => None,
    };
    let answered = OwnerAnswer {
        at: now,
        text: text.to_owned(),
        sent,
        saved,
        drafted: answer.drafted,
    };
    log::record_answer(profile, &entry.id, answered)
}

/// The most questions of a knowledge gap one answer may take (see [`answer_gap`]).
pub const MAX_GAP_QUESTIONS: usize = 200;

/// What became of the owner's choice to react to a question in the queue (see [`react`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reacting {
    /// The question's entry as changed.
    pub entry: Entry,
    /// Whether the reaction was added to the message.
    pub reacted: bool,
    /// Why it wasn't, when it wasn't: the reaction then stays a suggestion on the entry.
    pub why: Option<String>,
}

/// Why a reaction is the owner's choice, when they don't say.
const REACTED_INSTEAD: &str = "you chose to react instead of replying";

/// Reacts to the question `id` waiting in `profile`'s queue at `now` with `emoji`, as the
/// owner chose instead of a reply (the draft's suggestion, see
/// [`super::drafting::Kind::React`]), because `why`; without an emoji, with the one the
/// stand-in suggested for it. It adds the reaction to the question's Teams message through
/// the stand-in's reaction code (see [`chats::post_owner_reaction`]), connecting to Work IQ
/// with `connect`, once, as the owner's command, logs it on the entry (see
/// [`log::record_reaction`]), where the digest counts it, and marks the question done. Where
/// Work IQ refuses reactions (HTTP 403, now or before, see [`StandIn::reactions_refused`]),
/// nothing is sent or nothing more tried: the reaction stays a suggestion on the entry, saying
/// why, and the question still waits. Fails with a [`Refused`] for a question that doesn't
/// wait (`id`), no reaction to add (`emoji`), and a question it can't react to (`react`),
/// changing nothing; a reaction that fails otherwise is logged as a suggestion, and refused
/// with `sent` (502 from the web UI's API).
pub async fn react(
    profile: &Profile,
    id: &str,
    emoji: Option<Emoji>,
    why: Option<&str>,
    connect: impl FnOnce() -> Result<Client>,
    now: u64,
) -> Result<Reacting> {
    let entry =
        log::waiting(profile, id, now).map_err(|e| Refused::error("id", format!("{e:#}")))?;
    let suggested = entry.reaction.as_ref();
    let Some(emoji) = emoji.or(suggested.map(|reaction| reaction.emoji)) else {
        let set: Vec<&str> = Emoji::ALL.iter().map(|emoji| emoji.character()).collect();
        return Err(Refused::error(
            "emoji",
            format!(
                "the stand-in suggested no reaction for the question {}: say which to add, one \
                 of {}",
                entry.id,
                set.join(" ")
            ),
        ));
    };
    let why = match why.map(|why| cut(&one_line(why), super::drafting::MAX_WHY)) {
        Some(why) if !why.is_empty() => why,
        _ => suggested
            .filter(|reaction| reaction.emoji == emoji)
            .map_or_else(
                || REACTED_INSTEAD.to_owned(),
                |reaction| reaction.why.clone(),
            ),
    };
    let to = send_to(&entry)
        .map_err(|why| Refused::error("react", format!("no reaction can be added: {why}")))?;
    let thread = match &to {
        SendTo::Chat { .. } => None,
        SendTo::Thread { thread, .. } => Some(thread),
    };
    let message = entry
        .question_id
        .as_deref()
        .filter(|message| !message.trim().is_empty());
    let Some(message) = message
        .filter(|message| reactions::set_reaction(&entry.chat, thread, message, emoji).is_some())
    else {
        return Err(Refused::error(
            "react",
            "the log doesn't keep the question's Teams message as Teams gives it, so no \
             reaction can be added: react in Teams yourself, then mark it done",
        ));
    };
    let standin = StandIn::load(&profile.standin_path())?;
    let suggestion = |not_added: String| Reaction {
        emoji,
        why: why.clone(),
        reacted: Reacted::NotAdded { why: not_added },
        dismissed: None,
    };
    if let Some(refused) = standin.reactions_refused {
        let not_added = format!(
            "Work IQ refused a reaction {}, so the stand-in only suggests them: react in Teams \
             yourself, then mark it done",
            log::time(u64::try_from(refused).unwrap_or_default())
        );
        let entry = log::record_reaction(profile, &entry.id, suggestion(not_added.clone()))?;
        return Ok(Reacting {
            entry,
            reacted: false,
            why: Some(not_added),
        });
    }
    let client = connect();
    let posted =
        chats::post_owner_reaction(client.as_ref().ok(), &entry.chat, thread, message, emoji);
    match posted.await {
        Ok(()) => {
            let added = Reaction {
                emoji,
                why,
                reacted: Reacted::Added { at: now },
                dismissed: None,
            };
            log::record_reaction(profile, &entry.id, added)?;
            let entry = log::mark_done(profile, &entry.id, now)?;
            Ok(Reacting {
                entry,
                reacted: true,
                why: None,
            })
        }
        Err(not_posted) if not_posted.refused() => {
            let at = i64::try_from(now).unwrap_or(i64::MAX);
            StandIn::update(&profile.standin_path(), |standin| {
                standin.reactions_refused = Some(at);
                Ok(())
            })?;
            let not_added = format!(
                "Work IQ refused it ({}), so the stand-in only suggests reactions: react in \
                 Teams yourself, then mark it done",
                not_posted.failure.describe()
            );
            let entry = log::record_reaction(profile, &entry.id, suggestion(not_added.clone()))?;
            Ok(Reacting {
                entry,
                reacted: false,
                why: Some(not_added),
            })
        }
        Err(not_posted) => {
            let error = not_posted.failure.describe();
            log::record_reaction(profile, &entry.id, suggestion(error.clone()))?;
            Err(anyhow::Error::new(Refused {
                field: "react",
                reason: format!(
                    "the reaction wasn't added: {error}. It isn't retried, and the question \
                     still waits for you"
                ),
                sent: true,
            }))
        }
    }
}

/// Answers the questions `ids` of a knowledge gap of the digest (see
/// [`super::digest::KnowledgeGap`]), each waiting in `profile`'s queue at `now`, with one
/// answer `text`, saved once as an FAQ entry for the oldest of them to the stand-in topic
/// `save_to`: each records the answer, saved there, and is marked done. Nothing is sent to
/// the askers. Fails with a [`Refused`] for an answer that can't be taken as given, changing
/// nothing. Returns the entries as changed, oldest first.
pub fn answer_gap(
    profile: &Profile,
    ids: &[String],
    text: &str,
    save_to: &str,
    now: u64,
) -> Result<Vec<Entry>> {
    if ids.is_empty() {
        return Err(Refused::error(
            "ids",
            "no question of the gap waits for you",
        ));
    }
    if ids.len() > MAX_GAP_QUESTIONS {
        return Err(Refused::error(
            "ids",
            format!("one answer takes at most {MAX_GAP_QUESTIONS} questions"),
        ));
    }
    let mut entries: Vec<Entry> = Vec::new();
    for id in ids {
        let entry =
            log::waiting(profile, id, now).map_err(|e| Refused::error("ids", format!("{e:#}")))?;
        if !entries.iter().any(|known| known.id == entry.id) {
            entries.push(entry);
        }
    }
    entries.sort_by_key(|entry| entry.at);
    let text = text.trim();
    if text.is_empty() {
        return Err(Refused::error("text", "write your answer first"));
    }
    if text.chars().count() > MAX_ANSWER {
        return Err(Refused::error(
            "text",
            format!("the answer is longer than {MAX_ANSWER} characters: shorten it"),
        ));
    }
    let saved = save_target(profile, save_to)?;
    let faq = faq_entry(&entries[0].question, text, &owner_name(profile), now);
    save(profile, &saved.knowledge, &faq)?;
    entries
        .iter()
        .map(|entry| {
            let answered = OwnerAnswer {
                at: now,
                text: text.to_owned(),
                sent: None,
                saved: Some(saved.clone()),
                drafted: false,
            };
            log::record_answer(profile, &entry.id, answered)
        })
        .collect()
}

/// Where sending the owner's answer to a question posts it: in a Teams chat, quoting the
/// question, or in the thread of a watched Teams channel the question was asked in. Each names
/// the chat or channel as the owner reads it (see [`Entry::chat_shown`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendTo {
    /// The chat `chat`, named `name`, quoting its message `message`, the question.
    Chat {
        chat: String,
        name: String,
        message: String,
    },
    /// The thread `thread` of the channel `channel`, named `name`.
    Thread {
        channel: String,
        name: String,
        thread: Thread,
    },
}

impl SendTo {
    /// Where the answer goes, as the web UI's queue says it: `chat` or `thread`.
    pub fn place(&self) -> &'static str {
        match self {
            Self::Chat { .. } => "chat",
            Self::Thread { .. } => "thread",
        }
    }

    /// Where the answer goes, in words, naming the chat or channel, never by its ID.
    pub fn describe(&self) -> String {
        match self {
            Self::Chat { name, .. } => format!("{name}, quoting their question"),
            Self::Thread { name, .. } => format!("their question's thread in {name}"),
        }
    }
}

/// Where sending the owner's answer to the question of `entry` posts it: in its Teams chat,
/// quoting it, or in its thread of a watched channel. Refused, saying why, for a question that
/// wasn't asked in Teams (a peer's or an agent's), a channel's logged without its thread, and
/// one without its message's ID.
pub fn send_to(entry: &Entry) -> Result<SendTo, String> {
    let chat = entry.chat.as_str();
    let name = entry.chat_shown();
    if !chat.starts_with("19:") || check_chat_id(chat).is_err() {
        return Err(format!(
            "the question wasn't asked in a Teams chat but in {name}, so your answer can't be \
             sent there: answer them there yourself, or only save it to a topic"
        ));
    }
    if let Some(thread) = entry.thread() {
        if !channels::thread_ok(chat, &thread) {
            return Err(format!(
                "the log keeps IDs for the thread of the question in {name} that aren't ones \
                 Teams gives, so your answer can't be sent: answer them in the thread \
                 yourself, or only save it to a topic"
            ));
        }
        return Ok(SendTo::Thread {
            channel: chat.to_owned(),
            name,
            thread,
        });
    }
    if entry.team_id.is_some() || entry.root_id.is_some() || channels::is_channel(chat) {
        return Err(format!(
            "the question was asked in {name}, and the log doesn't have its thread (it was \
             logged before Proofkin kept it), so your answer can't be sent: answer them in the \
             thread yourself, or only save it to a topic"
        ));
    }
    match entry.question_id.as_deref() {
        Some(message) if !message.trim().is_empty() => Ok(SendTo::Chat {
            chat: chat.to_owned(),
            name,
            message: message.to_owned(),
        }),
        _ => Err(NO_MESSAGE.to_owned()),
    }
}

/// Why an answer can't be sent to a chat's question logged without its message's ID.
const NO_MESSAGE: &str = "the log doesn't have the question's Teams message to quote, so your \
                          answer can't be sent: answer them in Teams yourself, or only save it \
                          to a topic";

/// Where saving to the stand-in topic `name` (in any case) of `profile` adds the FAQ entry:
/// refused when the stand-in has no such topic, or its first knowledge base topic is gone.
pub(super) fn save_target(profile: &Profile, name: &str) -> Result<Saved> {
    let name = name.trim();
    if name.is_empty() {
        return Err(Refused::error(
            "topic",
            "choose the topic to save your answer to",
        ));
    }
    let standin = StandIn::load(&profile.standin_path())?;
    let Some(topic) = standin
        .topics
        .iter()
        .find(|topic| topic.name.eq_ignore_ascii_case(name))
    else {
        let names: Vec<&str> = standin.topics.iter().map(|t| t.name.as_str()).collect();
        let has = if names.is_empty() {
            "it has none yet".to_owned()
        } else {
            format!("it has {}", names.join(", "))
        };
        return Err(Refused::error(
            "topic",
            format!("the stand-in has no topic '{name}' ({has})"),
        ));
    };
    let Some(knowledge) = topic.knowledge.first() else {
        return Err(Refused::error(
            "topic",
            format!(
                "the topic '{}' answers from no knowledge base topic to save to",
                topic.name
            ),
        ));
    };
    if !profile.knowledge().names().contains(knowledge) {
        return Err(Refused::error(
            "topic",
            format!(
                "the knowledge base has no topic '{knowledge}' anymore, which the topic '{}' \
                 answers from: add it again, or change the topic",
                topic.name
            ),
        ));
    }
    Ok(Saved {
        topic: topic.name.clone(),
        knowledge: knowledge.clone(),
    })
}

/// The FAQ entry for `question`, answered `answer` by `by` at `at` (in seconds since the Unix
/// epoch): a heading of its own, so that recall finds it on its own, the answer, and who
/// answered it on which day (UTC).
pub fn faq_entry(question: &str, answer: &str, by: &str, at: u64) -> String {
    let day = i64::try_from(at)
        .ok()
        .and_then(|secs| chrono::DateTime::from_timestamp(secs, 0))
        .map_or_else(
            || at.to_string(),
            |time| time.format("%Y-%m-%d").to_string(),
        );
    format!(
        "## FAQ: {}\n\n{}\n\nAnswered by {by} on {day}.\n",
        cut(&one_line(question), MAX_HEADING),
        answer.trim()
    )
}

/// Appends `faq` to the knowledge base topic `knowledge` of `profile`, after what it has.
pub(super) fn save(profile: &Profile, knowledge: &str, faq: &str) -> Result<()> {
    profile.knowledge().edit(knowledge, |text| {
        let Some(text) = text else {
            anyhow::bail!("the knowledge base has no topic '{knowledge}' anymore");
        };
        Ok((Some(with_entry(text, faq)), ()))
    })
}

/// `text`, a knowledge base topic's, with the FAQ entry `faq` after what it has.
pub(super) fn with_entry(text: &str, faq: &str) -> String {
    let text = text.trim_end();
    if text.is_empty() {
        faq.to_owned()
    } else {
        format!("{text}\n\n{faq}")
    }
}

/// Why the answer wasn't sent, in words: never what Work IQ said.
pub(super) fn not_sent(not_posted: NotPosted) -> String {
    let mut why = if not_posted.failure == Failure::Budget {
        NO_BUDGET.to_owned()
    } else {
        not_posted.failure.describe()
    };
    if not_posted.uncertain {
        why.push_str(", so it may or may not have been posted");
    }
    why
}

/// Why an answer wasn't sent when the profile's daily Work IQ budget, which the owner's
/// answers count toward, is used up.
const NO_BUDGET: &str =
    "the profile's daily Work IQ budget is used up (proofkin workiq budget raises it)";

/// What `proofkin standin queue answer` prints once the owner's answer to `entry`, its last,
/// was taken: where it was sent, where it was saved, and that the question is done.
pub fn describe_answered(entry: &Entry) -> String {
    let mut text = String::new();
    let Some(answer) = entry.answers.last() else {
        return text;
    };
    let mut it = "your answer";
    if let Some(Posting::Posted { id, .. }) = &answer.sent {
        let place = send_to(entry).map_or_else(|_| entry.chat_shown(), |to| to.describe());
        text.push_str(&format!(
            "Sent your answer to {} in {place} (message {id}).\n",
            entry.asker.name
        ));
        it = "it";
    }
    if let Some(saved) = &answer.saved {
        text.push_str(&format!(
            "Saved {it} to the topic {} as an FAQ entry, in the knowledge base topic {}: the \
             stand-in answers from it from now on.\n",
            saved.topic, saved.knowledge
        ));
    }
    text.push_str(&format!(
        "The question {} is done: it no longer waits for you.\n",
        entry.id
    ));
    text
}

#[cfg(test)]
pub(super) mod tests {
    use std::sync::Mutex;
    use std::time::Duration;

    use serde_json::{Value, json};

    use super::*;
    use crate::llm::{Executor, LlmTask, Provider, Ran, TaskContext};
    use crate::profile::{WorkIqAccount, WorkIqConnection};
    use crate::standin::{
        Asker, Asking, Away, Decision, INSTRUCTIONS, Judgment, MODEL_TIMEOUT, Owner, Question,
        Reply, Topic, TopicMode,
    };
    use crate::workiq::changes::ACTION_TOOL;
    use crate::workiq::client::{
        FixedToken, Incoming, Outgoing, RequestIds, Sleeper, Transport, WorkIqError,
    };

    /// A fixed time to answer at, in seconds since the Unix epoch: 2027-01-15 08:00 UTC.
    pub(in crate::standin) const NOW: u64 = 1_800_000_000;
    /// Megan's question's Teams chat, and its message there.
    pub(in crate::standin) const CHAT: &str = "19:design@thread.v2";
    pub(in crate::standin) const MESSAGE: &str = "1700000000002";
    const QUESTION: &str = "Who approves the payments release?";
    const ANSWER: &str = "Dana approves it, by the Wednesday before.";

    /// Alice Smith (alice@contoso.com) in `dir`, with the knowledge base topics
    /// payments-release and onboarding, and a stand-in that is on, with her away, answering
    /// from the topic payments-release.
    pub(in crate::standin) fn alice(dir: &tempfile::TempDir) -> Profile {
        let mut profile = Profile::open_in(dir.path(), "alice").unwrap();
        profile.config.workiq = Some(WorkIqAccount {
            connection: WorkIqConnection::Hosted {
                tenant: "contoso.onmicrosoft.com".into(),
                client_id: "client".into(),
            },
            upn: "alice@contoso.com".into(),
            display_name: "Alice Smith".into(),
            tenant_id: "tenant".into(),
            added: 0,
        });
        let kb = profile.knowledge();
        kb.write(
            "payments-release",
            "The payments release ships on Friday.",
            "",
        )
        .unwrap();
        kb.write("onboarding", "How new people join the team.", "")
            .unwrap();
        let knowledge = vec!["payments-release".to_owned()];
        let about = "The payments release";
        let topic = Topic::new(
            "payments-release",
            about,
            &knowledge,
            &[],
            &[],
            TopicMode::Answer,
        );
        let standin = StandIn {
            enabled: true,
            away: Away::On,
            topics: vec![topic.unwrap()],
            ..StandIn::default()
        };
        standin.save(&profile.standin_path()).unwrap();
        profile
    }

    /// Adele Vance (adele@contoso.com), as the rules see her.
    fn adele() -> Asker {
        Asker {
            id: "adele@contoso.com".to_owned(),
            name: "Adele Vance".to_owned(),
            email: Some("adele@contoso.com".to_owned()),
            bot: false,
            organization: Some("contoso.com".to_owned()),
        }
    }

    /// Logs [`QUESTION`], asked by Megan Bowen an hour before [`NOW`] in `chat` as its message
    /// `message`, and taken as a message: its entry.
    pub(in crate::standin) fn taken(profile: &Profile, chat: &str, message: &str) -> Entry {
        logged(profile, chat, message, Decision::TakeMessage)
    }

    /// Logs [`QUESTION`] as [`taken`] does, decided `decision`: its entry.
    fn logged(profile: &Profile, chat: &str, message: &str, decision: Decision) -> Entry {
        let question = Question {
            id: message.to_owned(),
            text: QUESTION.to_owned(),
            asker: Asker {
                id: "megan@contoso.com".to_owned(),
                name: "Megan Bowen".to_owned(),
                ..adele()
            },
            chat: chat.to_owned(),
            at: NOW - 3600,
            outsiders: None,
            before: Vec::new(),
            after: Vec::new(),
            clarifies: None,
            chat_name: None,
            html: None,
        };
        let reason = "no topic answers it".to_owned();
        let judged = Judgment {
            decision,
            rule: 7,
            reason: reason.clone(),
            reasons: vec![reason],
            topic: None,
            answer: None,
            sources: Vec::new(),
            reply: Some(Reply(
                "Alice Smith's stand-in (AI): Alice Smith is out.".into(),
                None,
            )),
            off_subject: None,
            ask_for_rest: None,
            model: None,
            model_use: Default::default(),
            away_line: None,
            lacking: None,
            confidence: None,
            thresholds: None,
            draft: None,
            writing: None,
        };
        log::record(profile, &question, None, &judged).unwrap()
    }

    /// Work IQ that answers each `do_action` with `answer`, recording its arguments.
    pub(in crate::standin) struct FakeWorkIq {
        answer: Value,
        posts: Mutex<Vec<Value>>,
    }

    impl FakeWorkIq {
        /// Work IQ that posts each message, with the ID reply-1.
        pub(in crate::standin) fn posting() -> Arc<Self> {
            let posted = json!({ "results": [{ "statusCode": 201, "data": { "id": "reply-1" } }] });
            Self::answering(posted)
        }

        pub(in crate::standin) fn answering(answer: Value) -> Arc<Self> {
            Arc::new(Self {
                answer,
                posts: Mutex::new(Vec::new()),
            })
        }

        /// A client of this Work IQ, as [`connect`] gives one.
        pub(in crate::standin) fn connect(self: &Arc<Self>) -> impl FnOnce() -> Result<Client> {
            let work_iq = self.clone();
            move || {
                let tokens = Arc::new(FixedToken("token".to_owned()));
                Ok(Client::with_transport(work_iq, tokens).with_sleeper(Arc::new(NoWait)))
            }
        }

        pub(in crate::standin) fn posts(&self) -> Vec<Value> {
            self.posts.lock().unwrap().clone()
        }
    }

    #[async_trait::async_trait]
    impl Transport for FakeWorkIq {
        async fn send(&self, outgoing: Outgoing) -> Result<Incoming, WorkIqError> {
            let message = &outgoing.message;
            let result = match message["method"].as_str().unwrap() {
                "initialize" | "notifications/initialized" => json!({}),
                "tools/list" => json!({ "tools": [{ "name": ACTION_TOOL }] }),
                "tools/call" => {
                    assert_eq!(message["params"]["name"], ACTION_TOOL);
                    let arguments = message["params"]["arguments"].clone();
                    self.posts.lock().unwrap().push(arguments);
                    json!({
                        "content": [{ "type": "text", "text": self.answer.to_string() }],
                        "structuredContent": self.answer,
                        "isError": false,
                    })
                }
                method => panic!("unexpected method: {method}"),
            };
            let body = outgoing
                .expect_id
                .map(|id| json!({ "jsonrpc": "2.0", "id": id, "result": result }));
            Ok(Incoming {
                body,
                session_id: None,
                ids: RequestIds::default(),
            })
        }
    }

    struct NoWait;

    #[async_trait::async_trait]
    impl Sleeper for NoWait {
        async fn sleep(&self, _: Duration) {}
    }

    /// A connection that must not be made: nothing is sent.
    pub(in crate::standin) fn no_connection() -> Result<Client> {
        panic!("nothing is sent to Work IQ")
    }

    /// React adds the owner's chosen reaction to the question's Teams message with Graph's
    /// setReaction, logs it on the entry, where the digest counts it, and marks the question
    /// done. Where Work IQ refuses it (403), the reaction stays a suggestion saying why, the
    /// question still waits, and later reactions don't connect at all. A question without a
    /// suggested reaction needs the emoji named.
    #[tokio::test]
    async fn react_posts_the_reaction_or_keeps_the_suggestion_where_refused_and_logs_it() {
        let dir = tempfile::tempdir().unwrap();
        let profile = alice(&dir);
        let thanked = taken(&profile, CHAT, MESSAGE);
        let work_iq = FakeWorkIq::posting();

        let reacting = react(
            &profile,
            &thanked.id,
            Some(Emoji::ThumbsUp),
            Some("They are thanking you."),
            work_iq.connect(),
            NOW,
        )
        .await
        .unwrap();

        assert_eq!(
            work_iq.posts(),
            [json!({
                "actionUrl": format!("/chats/{CHAT}/messages/{MESSAGE}/setReaction"),
                "jsonBody": { "reactionType": "👍" },
            })]
        );
        assert!(reacting.reacted);
        assert_eq!(reacting.why, None);
        assert_eq!(reacting.entry.done, Some(NOW));
        let added = Reaction {
            emoji: Emoji::ThumbsUp,
            why: "They are thanking you.".to_owned(),
            reacted: Reacted::Added { at: NOW },
            dismissed: None,
        };
        assert_eq!(reacting.entry.reaction, Some(added));
        assert!(
            log::waiting(&profile, &thanked.id, NOW).is_err(),
            "it is done"
        );

        let refused_at = taken(&profile, CHAT, "1700000000003");
        let error = react(&profile, &refused_at.id, None, None, no_connection, NOW)
            .await
            .unwrap_err();
        assert_eq!(refusal(&error).0, "emoji", "no reaction was suggested");
        let forbidden = json!({ "results": [{ "statusCode": 403 }] });
        let work_iq = FakeWorkIq::answering(forbidden);

        let reacting = react(
            &profile,
            &refused_at.id,
            Some(Emoji::Eyes),
            None,
            work_iq.connect(),
            NOW,
        )
        .await
        .unwrap();

        assert_eq!(work_iq.posts().len(), 1, "sent once");
        assert!(!reacting.reacted);
        let why = reacting.why.unwrap();
        assert!(why.starts_with("Work IQ refused it ("), "{why}");
        let reaction = reacting.entry.reaction.clone().unwrap();
        assert_eq!(reaction.emoji, Emoji::Eyes);
        assert_eq!(reaction.why, REACTED_INSTEAD);
        assert_eq!(reaction.reacted, Reacted::NotAdded { why });
        assert!(reaction.waits(), "it stays a suggestion");
        assert_eq!(reacting.entry.done, None);
        log::waiting(&profile, &refused_at.id, NOW).expect("the question still waits");
        let standin = StandIn::load(&profile.standin_path()).unwrap();
        assert_eq!(standin.reactions_refused, Some(i64::try_from(NOW).unwrap()));

        let later = taken(&profile, CHAT, "1700000000004");
        let reacting = react(
            &profile,
            &later.id,
            Some(Emoji::CheckMark),
            None,
            no_connection,
            NOW + 60,
        )
        .await
        .unwrap();
        assert!(!reacting.reacted);
        let why = reacting.why.unwrap();
        assert!(why.starts_with("Work IQ refused a reaction "), "{why}");
        assert_eq!(
            reacting.entry.reaction.unwrap().reacted,
            Reacted::NotAdded { why }
        );
    }

    /// What the knowledge base topic payments-release of `profile` says.
    fn knowledge(profile: &Profile) -> String {
        let kb = profile.knowledge();
        kb.read_if_exists("payments-release").unwrap().unwrap()
    }

    /// The Refused `error` is, as its field and reason.
    #[track_caller]
    fn refusal(error: &anyhow::Error) -> (&'static str, String) {
        let refused = error.downcast_ref::<Refused>().expect("a refusal");
        (refused.field, refused.reason.clone())
    }

    /// Send to asker posts the owner's answer in the question's own Teams chat, quoting the
    /// question's message, as Teams HTML (#2825) and without the stand-in's label: their own
    /// words. The question leaves the queue, marked done, and the log keeps the answer and the
    /// posted message's ID; nothing goes to the knowledge base.
    #[tokio::test]
    async fn send_posts_the_answer_in_the_askers_chat_quoting_the_question_without_a_label() {
        let dir = tempfile::tempdir().unwrap();
        let profile = alice(&dir);
        let entry = taken(&profile, CHAT, MESSAGE);
        let other = taken(&profile, "19:other@thread.v2", "1700000000009");
        let work_iq = FakeWorkIq::posting();
        let sending = Answer {
            text: format!("  {ANSWER}\n"),
            send: true,
            save_to: None,
            drafted: false,
        };

        let answered = answer(&profile, &entry.id, &sending, work_iq.connect(), NOW)
            .await
            .unwrap();

        assert_eq!(
            work_iq.posts(),
            [json!({
                "actionUrl": format!("/chats/{CHAT}/messages/replyWithQuote"),
                "jsonBody": {
                    "messageIds": [MESSAGE],
                    "replyMessage": {
                        "body": { "contentType": "html", "content": format!("<p>{ANSWER}</p>") },
                    },
                },
            })]
        );
        assert_eq!(answered.done, Some(NOW));
        let sent = Posting::Posted {
            at: NOW,
            id: "reply-1".to_owned(),
        };
        let logged = OwnerAnswer {
            at: NOW,
            text: ANSWER.to_owned(),
            sent: Some(sent),
            saved: None,
            drafted: false,
        };
        assert_eq!(answered.answers, [logged]);
        let queue = log::queue(&profile, NOW).unwrap();
        let ids: Vec<&str> = queue.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(ids, [other.id.as_str()], "only the answered question left");
        let shown = answered.describe();
        assert!(
            shown.contains("answered  2027-01-15 08:00 UTC \"Dana approves it"),
            "{shown}"
        );
        assert!(shown.contains("sent to the asker 2027-01-15 08:00 UTC (message reply-1)"));
        assert_eq!(
            describe_answered(&answered),
            format!(
                "Sent your answer to Megan Bowen in a group chat with Megan Bowen, quoting their \
                 question (message reply-1).\nThe question {} is done: it no longer waits for \
                 you.\n",
                entry.id
            )
        );
        assert_eq!(
            knowledge(&profile),
            "The payments release ships on Friday.\n"
        );
    }

    /// The owner's answer in Markdown reaches Teams as sanitized HTML (#2825): its list, bold
    /// and link kept as Teams shows them, and a script, an event handler, a remote image and
    /// a `javascript:` link gone. The log keeps the answer as the owner wrote it.
    #[tokio::test]
    async fn an_owner_answer_in_markdown_is_sent_as_sanitized_teams_html() {
        let dir = tempfile::tempdir().unwrap();
        let profile = alice(&dir);
        let entry = taken(&profile, CHAT, MESSAGE);
        let work_iq = FakeWorkIq::posting();
        let text = "Two steps:\n\n- **Dana** approves it\n- then see [the plan](https://wiki.\
                    contoso.com/plan) or [this](javascript:alert(1))\n\n<script>alert(2)\
                    </script><img src=\"https://tracker.example/t.png\" onerror=\"steal()\">";
        let sending = Answer {
            text: text.to_owned(),
            send: true,
            save_to: None,
            drafted: false,
        };

        let answered = answer(&profile, &entry.id, &sending, work_iq.connect(), NOW)
            .await
            .unwrap();

        let body = &work_iq.posts()[0]["jsonBody"]["replyMessage"]["body"];
        assert_eq!(
            body,
            &json!({
                "contentType": "html",
                "content": "<p>Two steps:</p><ul><li><b>Dana</b> approves it</li><li>then see \
                            <a href=\"https://wiki.contoso.com/plan\">the plan</a> or \
                            this</li></ul>",
            })
        );
        assert_eq!(answered.answers[0].text, text);
    }

    /// An answer that started from the stand-in model's draft is sent and saved with the
    /// stand-in's AI label and a line saying the owner reviewed it, as a held draft's send
    /// does; the log keeps the owner's text and that it was drafted. An answer the owner wrote
    /// without a draft posts and saves their words alone.
    #[tokio::test]
    async fn a_sent_model_draft_carries_the_ai_label_and_reviewed_line_and_an_unassisted_answer_does_not()
     {
        let dir = tempfile::tempdir().unwrap();
        let profile = alice(&dir);
        let drafted = taken(&profile, CHAT, MESSAGE);
        let unassisted = taken(&profile, "19:other@thread.v2", "1700000000009");
        let work_iq = FakeWorkIq::posting();
        let sending = |drafted| Answer {
            text: ANSWER.to_owned(),
            send: true,
            save_to: Some("payments-release".to_owned()),
            drafted,
        };

        let answered = answer(
            &profile,
            &drafted.id,
            &sending(true),
            work_iq.connect(),
            NOW,
        )
        .await
        .unwrap();
        answer(
            &profile,
            &unassisted.id,
            &sending(false),
            work_iq.connect(),
            NOW,
        )
        .await
        .unwrap();

        let posted: Vec<Value> = work_iq
            .posts()
            .iter()
            .map(|post| post["jsonBody"]["replyMessage"]["body"]["content"].clone())
            .collect();
        assert_eq!(
            posted,
            [
                json!(format!(
                    "<p>Alice Smith's stand-in (AI)</p><p>{ANSWER}</p><p>Alice Smith reviewed \
                     this answer before it was sent.</p>"
                )),
                json!(format!("<p>{ANSWER}</p>")),
            ]
        );
        assert_eq!(answered.answers[0].text, ANSWER);
        assert!(answered.answers[0].drafted);
        assert!(
            answered
                .describe()
                .contains("from the stand-in's draft, with its AI label and your review")
        );
        let saved = knowledge(&profile);
        assert!(
            saved.contains(&format!(
                "Alice Smith's stand-in (AI)\n\n{ANSWER}\n\nAlice Smith reviewed this answer \
                 before it was saved."
            )),
            "{saved}"
        );
        assert_eq!(
            saved.matches("Alice Smith's stand-in (AI)").count(),
            1,
            "{saved}"
        );
        assert_eq!(saved.matches("reviewed this answer").count(), 1, "{saved}");
    }

    /// Save to topic appends the question and the answer to the topic's knowledge as an FAQ
    /// entry, "Answered by Alice Smith on 2027-01-15.", and marks the question done, sending
    /// nothing. The stand-in's next answer from that topic gets the entry in its prompt, and
    /// answers from it.
    #[tokio::test]
    async fn a_saved_answer_is_used_by_the_next_answer_from_its_topic() {
        let dir = tempfile::tempdir().unwrap();
        let profile = alice(&dir);
        let entry = taken(&profile, CHAT, MESSAGE);
        let saving = Answer {
            text: ANSWER.to_owned(),
            send: false,
            save_to: Some("Payments-Release".to_owned()),
            drafted: false,
        };

        let answered = answer(&profile, &entry.id, &saving, no_connection, NOW)
            .await
            .unwrap();

        let faq =
            format!("## FAQ: {QUESTION}\n\n{ANSWER}\n\nAnswered by Alice Smith on 2027-01-15.\n");
        assert_eq!(
            knowledge(&profile),
            format!("The payments release ships on Friday.\n\n{faq}")
        );
        assert_eq!(answered.done, Some(NOW));
        let saved = Saved {
            topic: "payments-release".to_owned(),
            knowledge: "payments-release".to_owned(),
        };
        assert_eq!(answered.answers[0].saved.as_ref(), Some(&saved));
        assert_eq!(answered.answers[0].sent, None);
        assert!(describe_answered(&answered).starts_with(
            "Saved your answer to the topic payments-release as an FAQ entry, in the knowledge \
             base topic payments-release"
        ));

        let model = FakeModel::default();
        let standin = StandIn::load(&profile.standin_path()).unwrap();
        let owner = Owner::of(&profile);
        let question = Question {
            id: "m2".to_owned(),
            text: "Who approves the payments release this time?".to_owned(),
            asker: adele(),
            chat: "19:adele@unq.gbl.spaces".to_owned(),
            at: NOW + 60,
            outsiders: None,
            before: Vec::new(),
            after: Vec::new(),
            clarifies: None,
            chat_name: None,
            html: None,
        };
        let judged = standin.judge(&owner, &question, &[], &profile.knowledge());
        let asking = Asking {
            executor: &model,
            provider: Provider::Copilot,
            model: None,
            effort: None,
            instructions: &INSTRUCTIONS,
            agent: None,
            timeout: MODEL_TIMEOUT,
            images: &[],
        };
        let judged = standin
            .respond(&profile, &owner, &question, judged, &asking)
            .await;

        let prompts = model.prompts.lock().unwrap().clone();
        assert_eq!(
            prompts.len(),
            3,
            "routing, the answer, then its grounding check"
        );
        assert!(prompts[1].contains(faq.trim_end()), "{}", prompts[1]);
        assert_eq!(judged.decision, Decision::Answer, "{:?}", judged.reasons);
        assert_eq!(judged.answer.as_deref(), Some(ANSWER));
    }

    /// The stand-in's model in [`a_saved_answer_is_used_by_the_next_answer_from_its_topic`]:
    /// routing picks payments-release, the answer is the one saved, from its FAQ entry, which
    /// it cites, and the grounding check finds it there.
    #[derive(Default)]
    struct FakeModel {
        prompts: Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl Executor for FakeModel {
        fn providers(&self) -> Vec<Provider> {
            vec![Provider::Copilot]
        }

        async fn execute(&self, task: &LlmTask, _: &TaskContext) -> Result<Ran> {
            self.prompts.lock().unwrap().push(task.prompt.clone());
            let output = if task.prompt.contains("You route a question") {
                json!({ "topic": "payments-release" })
            } else if task.prompt.contains("You check an answer") {
                json!({ "claims": [{ "claim": "Dana approves it", "in_excerpts": true, "on_subject": true }] })
            } else {
                json!({
                    "answer": ANSWER,
                    "sources": [{ "title": "FAQ", "section": "payments-release", "excerpt": ANSWER }],
                    "covered": true,
                })
            };
            Ok(Ran::new(format!("```json\n{output}\n```"), None))
        }
    }

    /// An answer is refused, naming the field, and nothing is sent, saved or logged: an ID the
    /// log doesn't have, a question that doesn't wait (answered by the stand-in, or done), an
    /// empty or too long answer, neither send nor save, a send for a question not asked in a
    /// Teams chat (a peer's) or without its message's ID, and a topic the stand-in doesn't
    /// have or whose knowledge is gone.
    #[tokio::test]
    async fn an_answer_that_cannot_be_sent_or_saved_as_asked_is_refused_changing_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let profile = alice(&dir);
        let entry = taken(&profile, CHAT, MESSAGE);
        let peer = taken(&profile, "peer:bob", "ask-1");
        let no_message = taken(&profile, "19:old@thread.v2", " ");
        let done = taken(&profile, CHAT, "1700000000003");
        log::mark_done(&profile, &done.id, NOW - 60).unwrap();
        let answered = logged(&profile, CHAT, "1700000000004", Decision::Answer);
        profile.knowledge().remove("onboarding").unwrap();
        StandIn::update(&profile.standin_path(), |standin| {
            let knowledge = vec!["onboarding".to_owned()];
            let topic = Topic::new(
                "onboarding",
                "Joining",
                &knowledge,
                &[],
                &[],
                TopicMode::Answer,
            );
            standin.topics.push(topic?);
            Ok(())
        })
        .unwrap();
        let log_before = std::fs::read(profile.standin_log_path()).unwrap();
        let kb_before = knowledge(&profile);
        let send = |text: &str| Answer {
            text: text.to_owned(),
            send: true,
            save_to: None,
            drafted: false,
        };
        let save = |topic: &str| Answer {
            text: ANSWER.to_owned(),
            send: false,
            save_to: Some(topic.to_owned()),
            drafted: false,
        };
        let neither = Answer {
            text: ANSWER.to_owned(),
            ..Answer::default()
        };
        let long = "a".repeat(MAX_ANSWER + 1);
        let cases: Vec<(&str, Answer, &str, &str)> = vec![
            (
                "nope",
                send(ANSWER),
                "id",
                "the stand-in's log has no question \"nope\"",
            ),
            (
                &answered.id,
                send(ANSWER),
                "id",
                "isn't in the queue: the stand-in decided answer",
            ),
            (
                &done.id,
                send(ANSWER),
                "id",
                "no longer waits for you: it was marked done",
            ),
            (&entry.id, send(" \n "), "text", "write your answer first"),
            (
                &entry.id,
                send(&long),
                "text",
                "longer than 4000 characters",
            ),
            (
                &entry.id,
                neither,
                "send",
                "send it to the asker, save it to a topic, or both",
            ),
            (
                &peer.id,
                send(ANSWER),
                "send",
                "wasn't asked in a Teams chat but in peer:bob",
            ),
            (
                &no_message.id,
                send(ANSWER),
                "send",
                "doesn't have the question's Teams message",
            ),
            (
                &entry.id,
                save("billing"),
                "topic",
                "no topic 'billing' (it has payments-release",
            ),
            (
                &entry.id,
                save("onboarding"),
                "topic",
                "no topic 'onboarding' anymore",
            ),
        ];
        for (id, given, field, why) in cases {
            let error = answer(&profile, id, &given, no_connection, NOW)
                .await
                .unwrap_err();
            let (named, reason) = refusal(&error);
            assert_eq!(named, field, "{reason}");
            assert!(reason.contains(why), "{why:?} isn't in {reason:?}");
        }
        assert_eq!(
            std::fs::read(profile.standin_log_path()).unwrap(),
            log_before
        );
        assert_eq!(knowledge(&profile), kb_before);
    }

    /// A question from a watched channel logged before the log kept its thread (an entry with
    /// the channel's ID and no team or first message) can't be sent: the refusal says so and
    /// how to answer instead, nothing is posted, sent or logged, and the queue says it can't
    /// be sent where a chat's question says where its answer goes. Saving it to a topic still
    /// works.
    #[tokio::test]
    async fn a_channel_question_logged_without_its_thread_is_refused_sending_but_can_be_saved() {
        let dir = tempfile::tempdir().unwrap();
        let profile = alice(&dir);
        let chat = taken(&profile, CHAT, MESSAGE);
        let channel = "19:old0a1b2c@thread.tacv2";
        let old = taken(&profile, channel, "1700000000005");
        let log_before = std::fs::read(profile.standin_log_path()).unwrap();
        let logged = String::from_utf8(log_before.clone()).unwrap();
        assert!(
            !logged.contains("team_id") && !logged.contains("root_id"),
            "{logged}"
        );
        assert_eq!(old.thread(), None);
        let kb_before = knowledge(&profile);

        for save_to in [None, Some("payments-release".to_owned())] {
            let sending = Answer {
                text: ANSWER.to_owned(),
                send: true,
                save_to,
                drafted: false,
            };
            let error = answer(&profile, &old.id, &sending, no_connection, NOW)
                .await
                .unwrap_err();
            let (field, reason) = refusal(&error);
            assert_eq!(field, "send");
            assert_eq!(
                reason,
                "the question was asked in a Teams channel, and the log doesn't have its thread \
                 (it was logged before Proofkin kept it), so your answer can't be sent: answer \
                 them in the thread yourself, or only save it to a topic"
            );
        }
        assert_eq!(
            std::fs::read(profile.standin_log_path()).unwrap(),
            log_before
        );
        assert_eq!(knowledge(&profile), kb_before);

        let queue = log::queue(&profile, NOW).unwrap();
        let shown = log::describe_queue("alice", &queue);
        assert!(
            shown.contains(
                "  send      posts your answer in a group chat with Megan Bowen, quoting their \
                 question\n"
            ),
            "{shown}"
        );
        assert!(
            shown.contains(
                "  send      the question was asked in a Teams channel, and the log doesn't \
                 have its thread"
            ),
            "{shown}"
        );

        let saving = Answer {
            text: ANSWER.to_owned(),
            send: false,
            save_to: Some("payments-release".to_owned()),
            drafted: false,
        };
        let answered = answer(&profile, &old.id, &saving, no_connection, NOW)
            .await
            .unwrap();
        assert_eq!(answered.done, Some(NOW));
        assert_eq!(answered.answers[0].sent, None);
        assert!(knowledge(&profile).contains(ANSWER));
        let ids: Vec<String> = log::queue(&profile, NOW)
            .unwrap()
            .into_iter()
            .map(|entry| entry.id)
            .collect();
        assert_eq!(ids, [chat.id]);
    }

    /// A send that fails is logged with why, in words and never Work IQ's, and then nothing is
    /// saved, even when saving was asked for too, and the question still waits.
    #[tokio::test]
    async fn a_failed_send_is_logged_saves_nothing_and_the_question_still_waits() {
        let dir = tempfile::tempdir().unwrap();
        let profile = alice(&dir);
        let entry = taken(&profile, CHAT, MESSAGE);
        let refused = json!({ "results": [{ "statusCode": 403, "data": { "error": {
            "message": "PRIVATE-TEXT",
        }}}]});
        let work_iq = FakeWorkIq::answering(refused);
        let both = Answer {
            text: ANSWER.to_owned(),
            send: true,
            save_to: Some("payments-release".to_owned()),
            drafted: false,
        };

        let error = answer(&profile, &entry.id, &both, work_iq.connect(), NOW)
            .await
            .unwrap_err();

        let refused = error.downcast_ref::<Refused>().unwrap();
        assert_eq!(refused.field, "send");
        assert!(refused.sent);
        assert_eq!(
            refused.reason,
            "your answer wasn't sent: Work IQ answered 403. Nothing was saved, and the question \
             still waits for you"
        );
        assert_eq!(work_iq.posts().len(), 1);
        assert_eq!(
            knowledge(&profile),
            "The payments release ships on Friday.\n"
        );
        let waiting = log::waiting(&profile, &entry.id, NOW).unwrap();
        let failed = Posting::Failed {
            at: NOW,
            error: "Work IQ answered 403".to_owned(),
        };
        assert_eq!(waiting.answers[0].sent, Some(failed));
        assert_eq!(waiting.answers[0].saved, None);
        let log = std::fs::read_to_string(profile.standin_log_path()).unwrap();
        assert!(!log.contains("PRIVATE-TEXT"), "{log}");
        assert!(
            waiting
                .describe()
                .contains("not sent 2027-01-15 08:00 UTC: Work IQ answered 403")
        );
    }
}
