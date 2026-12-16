//! Practicing in a place before going live (see docs/stand-in.md and #1845). In a chat, team
//! or channel the owner listed whose status is practice (see [`PlaceStatus`]), the stand-in
//! reads and decides as it would live, but posts nothing there. Each answer it would have
//! posted waits in the owner's queue as "Would have answered", with its sources (see
//! [`Practice`] and [`log::record_practice`]), for the owner to grade
//! (`proofkin standin queue grade <id>`, or `POST /api/standin/queue/{id}/grade`):
//!
//! - **Good**: the answer was right as it was;
//! - **Small edits**: it was right once edited, as the owner gives it;
//! - **Wrong**: it shouldn't have been given, with the owner's note if they write one.
//!
//! A good or edited answer, as edited, can also be saved to one of the stand-in's topics as
//! an FAQ entry, the way the owner's answers from the queue are (see [`answers`]). Grading
//! marks the question done, and makes it an eval case of the place's topics (see
//! [`EvalCase`]), kept in `standin/cases.jsonl` in the owner's profile, owner-only, past the
//! log's retention: the question, the decision expected (an answer, for one graded good or
//! with small edits; a message taken, for one graded wrong) and the answer's gist (for a wrong
//! one, the grade and the owner's note).
//!
//! [`PlaceStatus`]: super::listening::PlaceStatus

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::answers::{self, MAX_ANSWER, Refused, faq_entry};
use super::listening::Listed;
use super::log::{self, Entry, Saved};
use super::{Decision, Judgment, Source, cut, one_line, owner_name};
use crate::profile::Profile;
use crate::redact::redact;
use crate::store::write_atomic_private;

/// The file of the practice's eval cases, in the folder of the stand-in's log.
pub const CASES_FILE: &str = "cases.jsonl";
/// The longest note the owner may write on a wrong answer, in characters.
pub const MAX_NOTE: usize = 1000;
/// The longest gist of an answer an eval case keeps, in characters.
const GIST_CHARS: usize = 120;

/// The owner's grade on an answer the stand-in would have given where it practices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Grade {
    /// The answer was right as it was.
    Good,
    /// The answer was right once edited a little, as the owner gives it.
    SmallEdits,
    /// The answer shouldn't have been given.
    Wrong,
}

impl Grade {
    /// The grade in words: good, small edits or wrong.
    pub fn describe(self) -> &'static str {
        match self {
            Self::Good => "good",
            Self::SmallEdits => "small edits",
            Self::Wrong => "wrong",
        }
    }

    /// What the stand-in should decide for the question it graded: answer it, for a good
    /// answer or one with small edits; take a message, for a wrong one.
    pub fn expected(self) -> Decision {
        match self {
            Self::Good | Self::SmallEdits => Decision::Answer,
            Self::Wrong => Decision::TakeMessage,
        }
    }
}

/// An answer the stand-in would have posted where it practices: where it was asked, its
/// topic, the answer and its sources, who its reply would name for the rest, and the owner's
/// grade, once they gave it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Practice {
    /// The place the owner listed where it was asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<Listed>,
    /// The topic it answers from.
    pub topic: String,
    /// The answer, in plain text, as the stand-in wrote it.
    pub answer: String,
    /// Its sources.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<Source>,
    /// For an answer to only part of the question, who its reply would name for the rest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask_for_rest: Option<String>,
    /// The owner's grade, once they gave it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graded: Option<Graded>,
}

impl Practice {
    /// The answer of `judged`, asked in the place `place`, that the stand-in would have
    /// posted: none unless it decided to answer.
    pub fn of(judged: &Judgment, place: Option<&Listed>) -> Option<Self> {
        if judged.decision != Decision::Answer {
            return None;
        }
        Some(Self {
            place: place.cloned(),
            topic: judged.topic.clone()?,
            answer: judged.answer.clone()?,
            sources: judged.sources.clone(),
            ask_for_rest: judged.ask_for_rest.clone(),
            graded: None,
        })
    }

    /// The owner's grade on it, if they gave one.
    pub fn grade(&self) -> Option<Grade> {
        self.graded.as_ref().map(|graded| graded.grade)
    }

    /// The answer as the log and the queue show it: that it would have answered, the topic
    /// and its sources, then the owner's grade, or that it waits for one.
    pub fn describe(&self) -> String {
        let sources = match self.sources.len() {
            1 => "1 source".to_owned(),
            count => format!("{count} sources"),
        };
        let mut text = format!(
            "would have answered {:?}\nfrom the topic {}, with {sources}",
            self.answer, self.topic
        );
        if let Some(who) = &self.ask_for_rest {
            text.push_str(&format!("; for the rest, it would name {who}"));
        }
        match &self.graded {
            Some(graded) => text.push_str(&format!("\n{}", graded.describe())),
            None => text.push_str("\nwaits for you to grade it"),
        }
        text
    }
}

/// The owner's grade on an answer the stand-in would have given where it practices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Graded {
    pub grade: Grade,
    /// When, in seconds since the Unix epoch.
    pub at: u64,
    /// For small edits, the answer as the owner edited it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    /// For a wrong answer, the owner's note, if they wrote one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Where the answer, as edited, was saved as an FAQ entry, if it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved: Option<Saved>,
}

impl Graded {
    /// The grade in words: what it was and when, the edited answer, the note, and where it
    /// was saved.
    pub fn describe(&self) -> String {
        let mut text = format!(
            "graded {} by you {}",
            self.grade.describe(),
            log::time(self.at)
        );
        if let Some(answer) = &self.answer {
            text.push_str(&format!("; as you edited it: {answer:?}"));
        }
        if let Some(note) = &self.note {
            text.push_str(&format!("; your note: {note:?}"));
        }
        if let Some(saved) = &self.saved {
            text.push_str(&format!(
                "; saved to the topic {} (knowledge base topic {}) as an FAQ entry",
                saved.topic, saved.knowledge
            ));
        }
        text
    }
}

/// How the owner grades an answer the stand-in would have given where it practices: the
/// grade, the answer as they edited it (for small edits only), their note (for wrong only),
/// and the stand-in topic to save a good or edited answer to, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grading {
    pub grade: Grade,
    pub text: Option<String>,
    pub note: Option<String>,
    pub save_to: Option<String>,
}

/// An eval case of a place's topics, made from a graded answer: the question, the decision
/// expected and the answer's gist, with the topic it answered from and where it was asked. A
/// question is one case: grading it again replaces it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalCase {
    /// The ID of the question's entry in the stand-in's log.
    pub id: String,
    /// When the owner graded it, in seconds since the Unix epoch.
    pub at: u64,
    /// The place the owner listed where it was asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<Listed>,
    /// The topic the stand-in answered it from.
    pub topic: String,
    /// The question, as the log keeps it, secrets redacted.
    pub question: String,
    /// What the stand-in should decide: answer, or take-message.
    pub expected: Decision,
    /// The gist of the answer expected, on one line, at most 120 characters, secrets redacted;
    /// for a wrong answer, "Wrong", with the owner's note.
    pub gist: String,
    /// The owner's grade it was made from.
    pub grade: Grade,
}

impl EvalCase {
    /// The case of the question of `entry`, whose answer `practice` the owner graded `grade`
    /// at `at`, with their edit of it, `edited`, or their note, `note`.
    fn of(
        entry: &Entry,
        practice: &Practice,
        grade: Grade,
        edited: Option<&str>,
        note: Option<&str>,
        at: u64,
    ) -> Self {
        let gist = match (grade, note) {
            (Grade::Wrong, Some(note)) => format!("Wrong: {}", gist(note)),
            (Grade::Wrong, None) => "Wrong".to_owned(),
            (Grade::Good | Grade::SmallEdits, _) => gist(edited.unwrap_or(&practice.answer)),
        };
        Self {
            id: entry.id.clone(),
            at,
            place: practice.place.clone(),
            topic: practice.topic.clone(),
            question: entry.question.clone(),
            expected: grade.expected(),
            gist,
            grade,
        }
    }
}

/// `text` on one line, its secrets redacted, cut to [`GIST_CHARS`] characters.
fn gist(text: &str) -> String {
    cut(&one_line(&redact(text).0), GIST_CHARS)
}

/// The practice's eval cases of `profile`: `standin/cases.jsonl`.
pub fn cases_path(profile: &Profile) -> PathBuf {
    profile.standin_log_path().with_file_name(CASES_FILE)
}

/// The eval cases in the file at `path`, oldest grade first: none without the file. A line
/// that isn't a case (cut off by a crash) is skipped.
fn read_cases(path: &Path) -> Result<Vec<EvalCase>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    Ok(text
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect())
}

/// The eval cases the owner's grades made in `profile`, oldest grade first (see
/// [`EvalCase`]).
pub fn cases(profile: &Profile) -> Result<Vec<EvalCase>> {
    read_cases(&cases_path(profile))
}

/// Keeps `case` among `profile`'s eval cases, in place of the one of the same question, under
/// the lock of the stand-in's folder, owner-only.
fn keep_case(profile: &Profile, case: EvalCase) -> Result<()> {
    let path = cases_path(profile);
    let _lock = log::lock(&path)?;
    let mut cases = read_cases(&path)?;
    cases.retain(|old| old.id != case.id);
    cases.push(case);
    let mut text = String::new();
    for case in &cases {
        text.push_str(&serde_json::to_string(case)?);
        text.push('\n');
    }
    write_atomic_private(&path, text.as_bytes())
}

/// The owner's note on a wrong answer, `note`, trimmed, with its line breaks as `\n`: none
/// when empty. Refused, naming the field `note`, with a grade but wrong, longer than
/// [`MAX_NOTE`] characters, or with control characters but line breaks and tabs.
fn checked_note(grade: Grade, note: Option<&str>) -> Result<Option<String>> {
    let Some(note) = note else {
        return Ok(None);
    };
    let note = note.replace("\r\n", "\n").replace('\r', "\n");
    let note = note.trim();
    if note.is_empty() {
        return Ok(None);
    }
    if grade != Grade::Wrong {
        return Err(Refused::error(
            "note",
            "a note goes with a wrong grade only",
        ));
    }
    if note
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return Err(Refused::error(
            "note",
            "a note is text, without control characters",
        ));
    }
    let chars = note.chars().count();
    if chars > MAX_NOTE {
        return Err(Refused::error(
            "note",
            format!("a note has at most {MAX_NOTE} characters, not {chars}"),
        ));
    }
    Ok(Some(note.to_owned()))
}

/// The answer as the owner edited it for a small-edits grade, `text`, trimmed, against the
/// stand-in's `answer`. Refused, naming the field `text`, without it with small edits, with it
/// with another grade, empty, longer than [`MAX_ANSWER`] characters, or not edited at all.
fn checked_edit(grade: Grade, text: Option<&str>, answer: &str) -> Result<Option<String>> {
    let text = match (grade, text) {
        (Grade::SmallEdits, Some(text)) => text.trim(),
        (Grade::SmallEdits, None) => {
            return Err(Refused::error(
                "text",
                "give the answer as you edited it, with small edits",
            ));
        }
        (_, Some(_)) => {
            return Err(Refused::error(
                "text",
                "only a small-edits grade takes the answer as you edited it",
            ));
        }
        (_, None) => return Ok(None),
    };
    if text.is_empty() {
        return Err(Refused::error("text", "write the answer as you edited it"));
    }
    if text.chars().count() > MAX_ANSWER {
        return Err(Refused::error(
            "text",
            format!("the answer is longer than {MAX_ANSWER} characters: shorten it"),
        ));
    }
    if text == answer.trim() {
        return Err(Refused::error(
            "text",
            "that is the answer as the stand-in wrote it: grade it good",
        ));
    }
    Ok(Some(text.to_owned()))
}

/// Grades the answer the stand-in would have given where it practices to the question `id`,
/// waiting in `profile`'s queue at `now`, as `grading` says (see the module's documentation):
/// saves a good or edited answer, as edited, to a topic as an FAQ entry when asked, keeps the
/// question as an eval case of the place's topics, and marks it done. Fails with a [`Refused`],
/// naming the field (`id`, `text`, `note` or `topic`), for a question that isn't such an
/// answer waiting to be graded, and for a grading that can't be taken as given, changing
/// nothing. Returns the question's entry as changed.
pub fn grade(profile: &Profile, id: &str, grading: &Grading, now: u64) -> Result<Entry> {
    let entry =
        log::waiting(profile, id, now).map_err(|e| Refused::error("id", format!("{e:#}")))?;
    let Some(practice) = entry.practice.clone() else {
        return Err(Refused::error(
            "id",
            format!(
                "the question {} isn't an answer the stand-in would have given where it \
                 practices: only those are graded",
                entry.id
            ),
        ));
    };
    let grade = grading.grade;
    let edited = checked_edit(grade, grading.text.as_deref(), &practice.answer)?;
    let note = checked_note(grade, grading.note.as_deref())?;
    let save_to = grading
        .save_to
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty());
    let target = match save_to {
        None => None,
        Some(_) if grade == Grade::Wrong => {
            return Err(Refused::error(
                "topic",
                "a wrong answer isn't saved to a topic: only a good or edited one",
            ));
        }
        Some(name) => Some(answers::save_target(profile, name)?),
    };
    if let Some(saved) = &target {
        let answer = edited.as_deref().unwrap_or(&practice.answer);
        let faq = faq_entry(&entry.question, answer, &owner_name(profile), now);
        answers::save(profile, &saved.knowledge, &faq)?;
    }
    let case = EvalCase::of(
        &entry,
        &practice,
        grade,
        edited.as_deref(),
        note.as_deref(),
        now,
    );
    keep_case(profile, case)?;
    log::change_practice(profile, &entry.id, |practice, done| {
        practice.graded = Some(Graded {
            grade,
            at: now,
            answer: edited,
            note,
            saved: target,
        });
        done.get_or_insert(now);
        Ok(())
    })
}

/// What `proofkin standin queue grade` prints once the owner's grade on the answer of
/// `entry` was taken: the grade, the eval case it made, where the answer was saved, and that
/// the question is done.
pub fn describe_graded(entry: &Entry) -> String {
    let Some(practice) = &entry.practice else {
        return String::new();
    };
    let Some(graded) = &practice.graded else {
        return String::new();
    };
    let expected = match graded.grade.expected() {
        Decision::Answer => "answer it",
        _ => "take a message",
    };
    let mut text = format!(
        "Graded the stand-in's answer to the question {} {}: it is now an eval case of the \
         topic {}, where the stand-in should {expected}.\n",
        entry.id,
        graded.grade.describe(),
        practice.topic
    );
    if let Some(saved) = &graded.saved {
        text.push_str(&format!(
            "Saved the answer to the topic {} as an FAQ entry, in the knowledge base topic {}: \
             the stand-in answers from it from now on.\n",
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
mod tests {
    use super::super::answers::tests::{CHAT, NOW, alice};
    use super::*;
    use crate::standin::{Asker, Question, Reply};

    /// The answer the stand-in would have given.
    const ANSWERED: &str = "The payments release ships on Friday.";

    /// Logs `text`, asked by Megan Bowen an hour before [`NOW`] in [`CHAT`] as its message
    /// `message`, where Alice's stand-in practices, answered from payments-release: its
    /// entry.
    fn practiced(profile: &Profile, message: &str, text: &str) -> Entry {
        let question = Question {
            id: message.to_owned(),
            text: text.to_owned(),
            asker: Asker {
                id: "megan@contoso.com".to_owned(),
                name: "Megan Bowen".to_owned(),
                email: Some("megan@contoso.com".to_owned()),
                bot: false,
                organization: Some("contoso.com".to_owned()),
            },
            chat: CHAT.to_owned(),
            at: NOW - 3600,
            outsiders: None,
            before: Vec::new(),
            after: Vec::new(),
            clarifies: None,
            chat_name: None,
            html: None,
        };
        let reason = "the confidence score 90 is at or above post-at 80".to_owned();
        let source = Source {
            title: "Release plan".to_owned(),
            link: None,
            section: Some("payments-release".to_owned()),
        };
        let judged = Judgment {
            decision: Decision::Answer,
            rule: 8,
            reason: reason.clone(),
            reasons: vec![reason],
            topic: Some("payments-release".to_owned()),
            answer: Some(ANSWERED.to_owned()),
            sources: vec![source],
            reply: Some(Reply(
                format!("Alice Smith's stand-in (AI)\n\n{ANSWERED}"),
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
        let place = Listed::Chat(CHAT.to_owned());
        log::record_practice(profile, &question, None, &judged, Some(&place)).unwrap()
    }

    /// The grading `grade`, with `text`, `note` and `save_to` as given.
    fn grading(
        grade: Grade,
        text: Option<&str>,
        note: Option<&str>,
        save: Option<&str>,
    ) -> Grading {
        Grading {
            grade,
            text: text.map(str::to_owned),
            note: note.map(str::to_owned),
            save_to: save.map(str::to_owned),
        }
    }

    /// The field a refusal names.
    #[track_caller]
    fn refused_field(error: &anyhow::Error) -> &'static str {
        error.downcast_ref::<Refused>().expect("a refusal").field
    }

    /// Each answer the stand-in would have given where it practices waits in the queue as
    /// "Would have answered", and becomes an eval case of the place's topic once graded: a
    /// good one, also saved as an FAQ entry, and one with small edits expect an answer, with
    /// the gist of the answer as edited; a wrong one expects a message taken, its gist the
    /// grade and the owner's note. Grading marks the question done; a grade that can't be
    /// taken as given, or of a question that isn't such an answer, is refused, naming its
    /// field, changing nothing.
    #[test]
    fn grades_become_eval_cases_of_the_places_topics() {
        let dir = tempfile::tempdir().unwrap();
        let profile = alice(&dir);
        let good = practiced(&profile, "m-1", "When does the payments release ship?");
        let edited = practiced(&profile, "m-2", "Is the payments release on time?");
        let wrong = practiced(&profile, "m-3", "Who approves the payments release?");
        let queue = log::queue(&profile, NOW).unwrap();
        assert_eq!(queue.len(), 3);
        let shown = log::describe_queue("alice", &queue);
        assert!(
            shown.contains("would have answered \"The payments"),
            "{shown}"
        );
        assert!(shown.contains("proofkin standin queue grade"), "{shown}");

        let no_edit = grading(Grade::SmallEdits, None, None, None);
        let error = grade(&profile, &edited.id, &no_edit, NOW).unwrap_err();
        assert_eq!(refused_field(&error), "text");
        let saved_wrong = grading(Grade::Wrong, None, None, Some("payments-release"));
        let error = grade(&profile, &wrong.id, &saved_wrong, NOW).unwrap_err();
        assert_eq!(refused_field(&error), "topic");
        assert!(
            cases(&profile).unwrap().is_empty(),
            "a refusal keeps no case"
        );

        let saving = grading(Grade::Good, None, None, Some("Payments-Release"));
        let graded = grade(&profile, &good.id, &saving, NOW).unwrap();
        assert_eq!(graded.done, Some(NOW));
        let kb = profile.knowledge();
        let knows = kb.read_if_exists("payments-release").unwrap().unwrap();
        let faq = "## FAQ: When does the payments release ship?\n\nThe payments release ships on \
                   Friday.\n\nAnswered by Alice Smith";
        assert!(knows.contains(faq), "{knows}");
        assert!(describe_graded(&graded).contains("eval case of the topic payments-release"));
        let fixed = "It ships on Friday, after the review.";
        let small = grading(Grade::SmallEdits, Some(fixed), None, None);
        grade(&profile, &edited.id, &small, NOW).unwrap();
        let note = "Dana approves it, not the release team.";
        let noted = grading(Grade::Wrong, None, Some(note), None);
        let graded = grade(&profile, &wrong.id, &noted, NOW).unwrap();
        let practice = graded.practice.as_ref().unwrap();
        assert_eq!(practice.grade(), Some(Grade::Wrong));
        assert!(log::queue(&profile, NOW).unwrap().is_empty());

        let place = Some(Listed::Chat(CHAT.to_owned()));
        let case = |entry: &Entry, expected, gist: &str, grade| EvalCase {
            id: entry.id.clone(),
            at: NOW,
            place: place.clone(),
            topic: "payments-release".to_owned(),
            question: entry.question.clone(),
            expected,
            gist: gist.to_owned(),
            grade,
        };
        assert_eq!(
            cases(&profile).unwrap(),
            [
                case(&good, Decision::Answer, ANSWERED, Grade::Good),
                case(&edited, Decision::Answer, fixed, Grade::SmallEdits),
                case(
                    &wrong,
                    Decision::TakeMessage,
                    &format!("Wrong: {note}"),
                    Grade::Wrong
                ),
            ]
        );
        let again = grade(&profile, &good.id, &saving, NOW).unwrap_err();
        assert_eq!(refused_field(&again), "id");
        let error = log::mark(&profile, &good.id, Some(log::Mark::Right)).unwrap_err();
        assert!(
            format!("{error}").contains("grade its answer instead"),
            "{error}"
        );
    }
}
