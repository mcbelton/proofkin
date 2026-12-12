//! The digest's knowledge gaps (see docs/stand-in.md, "Back, and the digest"): the questions
//! of the period the stand-in took a message for because no source covered them, grouped by
//! subject, like "3 questions about ingestion lag had no source", for the owner to add a
//! source to a topic or answer them and save the answer as an FAQ entry.
//!
//! A question had no source when the stand-in has no topics, none of the topics it answers
//! from where it was asked covers it, or the knowledge of the topic routing picked doesn't
//! (see [`Lacking`]), as its entry in the log says. Questions are grouped without the model,
//! by the words they are about: those questions don't ask with (see [`asking`]), nor the
//! owner's names, nor a few that say little of a subject (see [`FILLER`]), each in its
//! singular. A question joins the first group whose first question shares two of its words
//! with it, or its only word; the group's subject is the words of its first question that
//! more than half of its questions have (for a question alone, its words), or without any,
//! its subject as Try it finds it (see [`subject_of`]). Subjects and questions are untrusted
//! text: the digest holds them cleaned, their secrets redacted, and a Teams digest holds
//! neither.

use chrono::TimeZone;
use serde_json::{Value, json};

use super::super::Lacking;
use super::super::away::time_in;
use super::super::log::Entry;
use super::super::missing::{asking, subject_of};
use super::{Decision, Item, plural};
use crate::workiq::notice;

/// The most words of the first question a group's subject has.
const SUBJECT_WORDS: usize = 4;
/// The most characters of a group's subject.
const SUBJECT_CHARS: usize = 60;

/// Words that say little of what a question is about, besides those questions ask with: in
/// lowercase, singular, without apostrophes.
const FILLER: &[&str] = &[
    "again",
    "ago",
    "all",
    "already",
    "anymore",
    "asap",
    "back",
    "broken",
    "but",
    "currently",
    "day",
    "else",
    "ever",
    "everyone",
    "fine",
    "fix",
    "fixed",
    "going",
    "guy",
    "happen",
    "happened",
    "happening",
    "idea",
    "issue",
    "just",
    "let",
    "like",
    "look",
    "looking",
    "lot",
    "more",
    "much",
    "no",
    "not",
    "now",
    "ok",
    "okay",
    "one",
    "out",
    "problem",
    "question",
    "quick",
    "quickly",
    "really",
    "send",
    "share",
    "soon",
    "still",
    "sure",
    "than",
    "then",
    "thing",
    "today",
    "tomorrow",
    "too",
    "up",
    "urgent",
    "very",
    "want",
    "way",
    "week",
    "work",
    "working",
    "yesterday",
    "yes",
    "yet",
];

/// A question of a knowledge gap: as the digest holds it, and whether it still waits in the
/// queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GapQuestion {
    pub question: Item,
    pub waiting: bool,
}

/// Questions about one subject that no source covered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnowledgeGap {
    /// What they are about, in a few of their own words, cleaned to one line.
    pub subject: String,
    /// The stand-in topic most of them were routed to, if routing picked one: where to add a
    /// source, or save the answer, first.
    pub topic: Option<String>,
    /// The questions, oldest first.
    pub questions: Vec<GapQuestion>,
}

impl KnowledgeGap {
    /// "3 questions about ingestion lag had no source".
    pub fn shown(&self) -> String {
        format!(
            "{} about {} had no source",
            plural(self.questions.len(), "question", "questions"),
            self.subject
        )
    }

    /// The IDs of its questions that still wait in the queue, oldest first: those an answer
    /// saved as an FAQ entry for the group marks done (see [`super::super::answers::answer_gap`]).
    pub fn waiting(&self) -> Vec<&str> {
        self.questions
            .iter()
            .filter(|question| question.waiting)
            .map(|question| question.question.id.as_str())
            .collect()
    }

    /// The gap as the digest prints it, with times in `tz`: what it is, the topic, then each
    /// question.
    pub fn describe<Tz: TimeZone>(&self, tz: &Tz) -> String {
        let mut text = format!("  {}", self.shown());
        if let Some(topic) = &self.topic {
            text.push_str(&format!(" (topic: {topic})"));
        }
        text.push('\n');
        for asked in &self.questions {
            let question = &asked.question;
            let done = if asked.waiting {
                ""
            } else {
                " (no longer waits)"
            };
            text.push_str(&format!(
                "    {}  {}  {}: \"{}\"{done}\n",
                question.id,
                time_in(question.at, tz),
                question.asker.name,
                question.gist
            ));
        }
        text
    }

    /// As the web UI's API gives it: the subject, the topic, how many questions, the gap in
    /// words (`shown`), each question with whether it still waits, and the IDs of those that
    /// do (`waiting`).
    pub fn to_json(&self) -> Value {
        let questions: Vec<Value> = self
            .questions
            .iter()
            .map(|asked| {
                let mut value = asked.question.to_json();
                value["waiting"] = json!(asked.waiting);
                value
            })
            .collect();
        json!({
            "subject": self.subject,
            "topic": self.topic,
            "count": self.questions.len(),
            "shown": self.shown(),
            "questions": questions,
            "waiting": self.waiting(),
        })
    }
}

/// Whether the stand-in took a message for the question of `entry` because no source covered
/// it (see the module's documentation).
pub fn had_no_source(entry: &Entry) -> bool {
    entry.decision == Decision::TakeMessage
        && matches!(
            entry.lacking,
            Some(Lacking::Topics | Lacking::Topic | Lacking::Knowledge)
        )
}

/// A word a question is about: as it wrote it, and in lowercase and singular, to compare.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Term {
    word: String,
    stem: String,
}

/// The knowledge gaps of the questions `entries`, all asked in the digest's period, of the
/// owner whose names are `owner`, with whether each still waits at `now`: the largest first,
/// then the one asked first.
pub fn of(entries: &[&Entry], owner: &[String], now: u64) -> Vec<KnowledgeGap> {
    let mut lacking: Vec<&Entry> = entries
        .iter()
        .copied()
        .filter(|entry| had_no_source(entry))
        .collect();
    lacking.sort_by_key(|entry| entry.at);
    let theirs = owner_words(owner);
    let mut groups: Vec<Vec<(&Entry, Vec<Term>)>> = Vec::new();
    for entry in lacking {
        let terms = terms_of(&entry.question, &theirs);
        match groups.iter_mut().find(|group| similar(&group[0].1, &terms)) {
            Some(group) => group.push((entry, terms)),
            None => groups.push(vec![(entry, terms)]),
        }
    }
    let mut gaps: Vec<KnowledgeGap> = groups
        .iter()
        .map(|group| KnowledgeGap {
            subject: notice::clean_to(&subject(group, owner), SUBJECT_CHARS),
            topic: topic(group),
            questions: group
                .iter()
                .map(|(entry, _)| GapQuestion {
                    question: Item::of(entry),
                    waiting: entry.waits(now),
                })
                .collect(),
        })
        .collect();
    gaps.sort_by_key(|gap| std::cmp::Reverse(gap.questions.len()));
    gaps
}

/// Whether two questions, with the words `a` and `b`, are about the same: they share two
/// words, or the only word of one of them.
fn similar(a: &[Term], b: &[Term]) -> bool {
    let shared = a
        .iter()
        .filter(|term| b.iter().any(|other| other.stem == term.stem))
        .count();
    shared >= 2 || (shared == 1 && a.len().min(b.len()) == 1)
}

/// The subject of `group`: the words of its first question that more than half of its
/// questions have, or for a question alone, its words; at most [`SUBJECT_WORDS`] of them.
/// Without such words, the first question's subject as Try it finds it, never one of the
/// owner's names `owner`.
fn subject(group: &[(&Entry, Vec<Term>)], owner: &[String]) -> String {
    let (first, terms) = &group[0];
    let common: Vec<&str> = terms
        .iter()
        .filter(|term| {
            let having = group
                .iter()
                .filter(|(_, other)| other.iter().any(|t| t.stem == term.stem))
                .count();
            having * 2 > group.len()
        })
        .take(SUBJECT_WORDS)
        .map(|term| term.word.as_str())
        .collect();
    if common.is_empty() {
        subject_of(&first.question, owner)
    } else {
        common.join(" ")
    }
}

/// The stand-in topic most of the questions of `group` were routed to, the first one routed
/// to on a tie; none when routing picked none.
fn topic(group: &[(&Entry, Vec<Term>)]) -> Option<String> {
    let mut counted: Vec<(&str, usize)> = Vec::new();
    for (entry, _) in group {
        let Some(topic) = entry.topic.as_deref() else {
            continue;
        };
        match counted.iter_mut().find(|(name, _)| *name == topic) {
            Some((_, n)) => *n += 1,
            None => counted.push((topic, 1)),
        }
    }
    let most = counted.iter().map(|(_, n)| *n).max()?;
    let (topic, _) = counted.iter().find(|(_, n)| *n == most)?;
    Some(notice::clean(topic))
}

/// The words of the owner's names `owner`, in lowercase.
fn owner_words(owner: &[String]) -> Vec<String> {
    owner
        .iter()
        .flat_map(|name| name.split(|c: char| !c.is_alphanumeric()))
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// The words `question` is about, each once, in its order: not those questions ask with, the
/// owner's (`theirs`, in lowercase), nor [`FILLER`], nor single letters.
fn terms_of(question: &str, theirs: &[String]) -> Vec<Term> {
    let mut terms: Vec<Term> = Vec::new();
    let words = question
        .split(|c: char| !(c.is_alphanumeric() || matches!(c, '\'' | '’')))
        .map(|word| word.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|word| !word.is_empty() && !asking(word));
    for word in words {
        let bare: String = word
            .chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect();
        if theirs.contains(&bare) {
            continue;
        }
        let stem = singular(&bare);
        if stem.chars().count() < 2 || FILLER.contains(&stem.as_str()) {
            continue;
        }
        if !terms.iter().any(|term| term.stem == stem) {
            terms.push(Term {
                word: word.to_owned(),
                stem,
            });
        }
    }
    terms
}

/// `word`, in lowercase, in its singular, roughly: "queries" is "query", "logs" is "log",
/// but "access", "status" and "analysis" stay as they are.
fn singular(word: &str) -> String {
    let long = word.chars().count();
    if long > 4 && word.ends_with("ies") {
        return format!("{}y", &word[..word.len() - 3]);
    }
    let keeps = ["ss", "us", "is"].iter().any(|end| word.ends_with(end));
    if long > 3 && word.ends_with('s') && !keeps {
        return word[..word.len() - 1].to_owned();
    }
    word.to_owned()
}

#[cfg(test)]
mod tests {
    use super::super::Digest;
    use super::super::places::tests::{Decided, alice, logged, utc};
    use super::*;
    use crate::standin::log;

    /// The chat the questions were asked in.
    const CHAT: (&str, Option<&str>) = ("19:design@thread.v2", None);

    /// The questions taken as messages because no source covered them are grouped by what
    /// they are about, whatever their words' order, case or plural, and not by one word they
    /// happen to share; the owner's names don't count. Each group says how many questions
    /// had no source and about what, names the topic most were routed to, and lists its
    /// questions, oldest first, with whether each still waits. Questions answered, taken for
    /// another reason, or before the period aren't gaps.
    #[test]
    fn gaps_group_similar_questions() {
        let dir = tempfile::tempdir().unwrap();
        let profile = alice(&dir);
        let knowledge = Decided::Lacked(Lacking::Knowledge);
        let no_topic = Decided::Lacked(Lacking::Topic);
        let platform = Some("platform");
        let ask = |text: &str, time: &str, decided: Decided, topic: Option<&str>| {
            logged(&profile, text, time, CHAT, decided, topic)
        };
        ask(
            "Ingestion lag again?",
            "2026-12-13 10:00",
            knowledge,
            platform,
        );
        let lag = ask(
            "How do I fix the ingestion lag on the EU cluster?",
            "2026-12-14 09:00",
            knowledge,
            platform,
        );
        let vpn = ask(
            "alice, where is the VPN guide?",
            "2026-12-14 09:30",
            no_topic,
            None,
        );
        let holiday = ask(
            "Is the EU holiday calendar out?",
            "2026-12-14 10:00",
            no_topic,
            None,
        );
        let lag_back = ask(
            "Ingestion LAG is back, who can look?",
            "2026-12-14 10:30",
            Decided::Lacked(Lacking::Topics),
            None,
        );
        let guides = ask(
            "Can someone send me the VPN setup guides?",
            "2026-12-14 11:00",
            no_topic,
            None,
        );
        let lags = ask(
            "Why is there so much lag in ingestion today?",
            "2026-12-14 11:30",
            knowledge,
            platform,
        );
        ask(
            "Ingestion lag: who's on call?",
            "2026-12-14 12:00",
            Decided::Answered,
            platform,
        );
        ask(
            "Ingestion lag, can you call me?",
            "2026-12-14 12:30",
            Decided::Taken,
            None,
        );
        ask(
            "Is the ingestion lag dashboard in answer mode?",
            "2026-12-14 13:00",
            Decided::Lacked(Lacking::AnswerMode),
            None,
        );
        log::mark_done(&profile, &lag.id, utc("2026-12-14 14:00") as u64).unwrap();

        let (from, to) = (utc("2026-12-14 08:00"), utc("2026-12-14 18:00"));
        let tz = chrono::Utc;
        let digest = Digest::build(&profile, from, to, from, to, &tz).unwrap();
        type Group<'a> = (&'a str, Option<&'a str>, Vec<(&'a str, bool)>);
        let groups: Vec<Group> = digest
            .gaps
            .iter()
            .map(|gap| {
                let questions = gap
                    .questions
                    .iter()
                    .map(|q| (q.question.id.as_str(), q.waiting))
                    .collect();
                (gap.subject.as_str(), gap.topic.as_deref(), questions)
            })
            .collect();
        assert_eq!(
            groups,
            [
                (
                    "ingestion lag",
                    platform,
                    vec![
                        (lag.id.as_str(), false),
                        (lag_back.id.as_str(), true),
                        (lags.id.as_str(), true),
                    ],
                ),
                (
                    "VPN guide",
                    None,
                    vec![(vpn.id.as_str(), true), (guides.id.as_str(), true)],
                ),
                (
                    "EU holiday calendar",
                    None,
                    vec![(holiday.id.as_str(), true)]
                ),
            ]
        );
        let lag_gap = &digest.gaps[0];
        assert_eq!(
            lag_gap.shown(),
            "3 questions about ingestion lag had no source"
        );
        assert_eq!(lag_gap.waiting(), [lag_back.id.as_str(), lags.id.as_str()]);
        assert_eq!(
            digest.gaps[2].shown(),
            "1 question about EU holiday calendar had no source"
        );

        let text = digest.describe("Alice Smith", "alice", &tz);
        for part in [
            "  3 questions about ingestion lag had no source (topic: platform)\n",
            &format!(
                "    {}  Mon 2026-12-14 09:00  Adele Vance: \"How do I fix the ingestion lag on \
                 the EU cluster?\" (no longer waits)\n",
                lag.id
            ),
            "  2 questions about VPN guide had no source\n",
        ] {
            assert!(text.contains(part), "{part:?} is not in:\n{text}");
        }
        let json = digest.to_json();
        let gap = &json["gaps"][0];
        assert_eq!(gap["subject"], "ingestion lag");
        assert_eq!(gap["topic"], "platform");
        assert_eq!(gap["count"], 3);
        assert_eq!(gap["waiting"], json!([lag_back.id, lags.id]));
        assert_eq!(gap["questions"][0]["waiting"], false);
        assert_eq!(
            gap["questions"][0]["gist"],
            "How do I fix the ingestion lag on the EU cluster?"
        );
    }

    /// One answer to a gap's waiting questions is saved once, as an FAQ entry for the oldest,
    /// to the topic's knowledge, and marks each of them done with the answer recorded, sending
    /// nothing. A question that no longer waits refuses the answer, naming the field `ids`,
    /// and nothing is saved or marked then.
    #[test]
    fn one_answer_to_a_gap_is_saved_once_and_marks_its_questions_done() {
        use crate::standin::answers::{self, Refused};
        let dir = tempfile::tempdir().unwrap();
        let profile = answers::tests::alice(&dir);
        let no_source = Decided::Lacked(Lacking::Knowledge);
        let topic = Some("payments-release");
        let ask = |text: &str, time: &str| logged(&profile, text, time, CHAT, no_source, topic);
        let first = ask("When is the payments freeze?", "2026-12-14 09:00");
        let second = ask("Payments freeze dates?", "2026-12-14 10:00");
        let done = ask("Is there a payments freeze?", "2026-12-14 11:00");
        let now = utc("2026-12-15 09:00") as u64;
        log::mark_done(&profile, &done.id, now).unwrap();
        let knowledge = |profile: &crate::profile::Profile| {
            profile.knowledge().read("payments-release").unwrap()
        };
        let before = knowledge(&profile);
        let answer = "From Dec 20 to Jan 3.";

        let ids = vec![second.id.clone(), done.id.clone()];
        let refused =
            answers::answer_gap(&profile, &ids, answer, "payments-release", now).unwrap_err();
        let refused = refused.downcast_ref::<Refused>().unwrap();
        assert_eq!(refused.field, "ids");
        assert!(
            refused.reason.contains("no longer waits"),
            "{}",
            refused.reason
        );
        assert_eq!(knowledge(&profile), before);
        assert!(log::waiting(&profile, &second.id, now).is_ok());

        let ids = vec![second.id.clone(), first.id.clone()];
        let answered =
            answers::answer_gap(&profile, &ids, answer, "Payments-Release", now).unwrap();
        let answered_ids: Vec<&str> = answered.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(answered_ids, [first.id.as_str(), second.id.as_str()]);
        for entry in &answered {
            assert_eq!(entry.done, Some(now));
            let recorded = entry.answers.last().unwrap();
            assert_eq!(recorded.text, answer);
            assert_eq!(recorded.sent, None);
            let saved = recorded.saved.as_ref().unwrap();
            assert_eq!(saved.topic, "payments-release");
            assert_eq!(saved.knowledge, "payments-release");
        }
        let after = knowledge(&profile);
        assert_eq!(after.matches("## FAQ:").count(), 1, "{after}");
        assert!(
            after.contains("## FAQ: When is the payments freeze?\n\nFrom Dec 20 to Jan 3."),
            "{after}"
        );
        assert!(log::queue(&profile, now).unwrap().is_empty());
    }
}
