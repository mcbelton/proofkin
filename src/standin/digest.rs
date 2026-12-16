//! The stand-in's digest for its owner (see docs/stand-in.md, "Back, and the digest"): what
//! happened while they were away, built from the stand-in's log, its poll times and the Work
//! IQ audit file alone, without the model.
//!
//! A digest holds the counts by decision; each answered question, with who asked, a short
//! gist of the question, the topic, the sources, its confidence score with how each signal
//! counted, and the owner's right or wrong mark on it, which the topic's next scores count
//! (see [`log::mark`]); each taken message from the period that still waits in the queue,
//! with whether a draft of its answer waits for the owner; the posts that failed; the times
//! the agent wasn't running when polls were due (its machine off or asleep); and the days the
//! stand-in's Work IQ budget was spent. It also has a section for each place the owner lists,
//! and one for everywhere else, counting what the stand-in decided there, with the share it
//! answered and the place's status (see [`places`]), and the knowledge gaps: the messages it
//! took because no source covered them, grouped by subject (see [`gaps`]). The questions are
//! untrusted text: the digest holds only a cleaned gist of each, its secrets redacted, and
//! nothing it holds is ever logged.
//!
//! While the agent runs, the [`Watcher`] notes when an away period starts (the stand-in on
//! and the owner away), and when the owner is back, it sends the digest of the period through
//! the profile's sign-off notice setting (see [`crate::workiq::notice`]): by mail to the
//! owner's own address, in full, under a heading for each section with the messages waiting
//! for them first, or in the chosen Teams chat, which may have other members,
//! with only the counts and a pointer to the web UI: no question, place or gap's subject.
//! Without a notice setting, it is in the web UI and `proofkin standin digest` only. With
//! `digest daily on`, it also sends one each morning at the start of the owner's working
//! hours while they are away. A digest is only sent after its attempt is saved, and an
//! interrupted or failed delivery is shown, not retried. Sends use the stand-in's own Work IQ
//! budget. [`FILE`] keeps only times and delivery results.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::{Datelike, Local, NaiveTime, TimeZone, Weekday};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::away::{self, Absence, Connect, Failure, Log, local, time_in};
use super::chats::{self, Hours};
use super::confidence::Confidence;
use super::drafts::Draft;
use super::log::{self, Entry, Mark, Posting, Who};
use super::polls::{self, Gap, Polls, span};
use super::reactions::Reaction;
use super::{Away, Decision, Source, StandIn};
use crate::plan::timeout_text;
use crate::profile::{Profile, WorkIqNotices};
use crate::redact::redact;
use crate::runs::one_line;
use crate::workiq::audit::{self, CallContext, Clock, Purpose, SystemClock};
use crate::workiq::client::{Client, WorkIqError};
use crate::workiq::document::number;
use crate::workiq::notice::{self, Notifier};

pub mod gaps;
pub mod places;

pub use gaps::{GapQuestion, KnowledgeGap};
pub use places::{PlaceCounts, PlaceDigest};

/// The file in the profile's folder that keeps when the current away period started and
/// where the last digest went: times and results only, never a digest's text.
pub const FILE: &str = "standin-digest.json";
/// How often the watcher looks whether the owner is back or a daily digest is due.
const LOOK_EVERY: Duration = Duration::from_secs(60);
/// The most characters of a question the digest holds.
const GIST_CHARS: usize = 120;
/// How often the working hours are read for the daily digest: once a day.
const HOURS_EVERY_SECS: i64 = 24 * 60 * 60;
/// How soon a failed read of the working hours is tried again: an hour.
const HOURS_RETRY_SECS: i64 = 60 * 60;
/// Where the details are, for a digest that holds only the counts.
const DETAILS: &str = "The details are only in Proofkin's web UI (the Stand-in card) and with: \
                       proofkin standin digest";

/// Where `profile` keeps what its digests need between runs.
pub fn path(profile: &Profile) -> PathBuf {
    profile.dir.join(FILE)
}

/// What [`FILE`] keeps, in seconds since the Unix epoch.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    /// When the away period in progress started, if one is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub away_since: Option<i64>,
    /// When the last away period started and ended, once the owner was back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_away: Option<Span>,
    /// The last digest the watcher recorded, and its delivery result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<Sent>,
    /// When the last daily digest of the period in progress was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_at: Option<i64>,
}

/// A time span, in seconds since the Unix epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    pub from: i64,
    pub to: i64,
}

/// A digest the watcher made: which, what it covers, when, and where it went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sent {
    pub kind: Kind,
    pub from: i64,
    pub to: i64,
    pub at: i64,
    pub delivery: Delivery,
}

/// Why the watcher made a digest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// The owner is back: it covers the whole away period.
    Back,
    /// The morning's digest while the owner is away: it covers the time since the last one.
    Daily,
}

/// Where a digest went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "to", rename_all = "kebab-case")]
pub enum Delivery {
    /// By mail to the owner's own address, in full.
    Mail,
    /// In the chosen Teams chat, with only the counts.
    Teams,
    /// Nowhere but the web UI and `proofkin standin digest`: no notices are set.
    WebOnly,
    /// Sending it failed or was interrupted; why, without what Work IQ said.
    Failed { why: String },
}

impl Delivery {
    /// Where it went, in words, after "the digest".
    pub fn describe(&self) -> String {
        match self {
            Self::Mail => "went by mail to your own address".to_owned(),
            Self::Teams => "went to your Teams chat, with only the counts".to_owned(),
            Self::WebOnly => {
                "is in the web UI only, as no sign-off notices are set to send it".to_owned()
            }
            Self::Failed { why } => format!("couldn't be sent ({why}), and isn't sent again"),
        }
    }

    fn name(&self) -> &'static str {
        match self {
            Self::Mail => "mail",
            Self::Teams => "teams",
            Self::WebOnly => "web-only",
            Self::Failed { .. } => "failed",
        }
    }
}

impl Sent {
    /// The digest in words, with times in `tz`: which, what it covers, and where it went.
    pub fn describe<Tz: TimeZone>(&self, tz: &Tz) -> String {
        let kind = match self.kind {
            Kind::Back => "digest, when you were back,",
            Kind::Daily => "daily digest",
        };
        format!(
            "{kind} from {} to {} {}",
            time_in(self.from, tz),
            time_in(self.to, tz),
            self.delivery.describe()
        )
    }

    /// As the web UI's API gives it, with times in milliseconds.
    pub fn to_json(&self) -> Value {
        let why = match &self.delivery {
            Delivery::Failed { why } => Some(why.as_str()),
            _ => None,
        };
        json!({
            "kind": self.kind,
            "from": ms(self.from),
            "to": ms(self.to),
            "at": ms(self.at),
            "delivery": self.delivery.name(),
            "why": why,
        })
    }
}

impl State {
    /// The state at `path`, or nothing yet when there is no file.
    pub fn load(path: &Path) -> Result<Self> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    /// Writes the state to `path` atomically, readable by the owner only.
    pub fn save(&self, path: &Path) -> Result<()> {
        let mut text = serde_json::to_string_pretty(self)?;
        text.push('\n');
        crate::store::write_atomic_private(path, text.as_bytes())
    }
}

/// How many questions the stand-in decided each way.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub answered: usize,
    pub taken: usize,
    pub skipped: usize,
    /// The questions it asked a clarifying question about (see [`Decision::Clarify`]).
    pub clarified: usize,
}

impl Counts {
    pub fn total(&self) -> usize {
        self.answered + self.taken + self.skipped + self.clarified
    }

    /// "3 questions: 1 answered, 1 message taken, 1 skipped", then ", 1 clarifying question
    /// asked" when it asked any, or "no questions".
    pub fn describe(&self) -> String {
        let clarified = match self.clarified {
            0 => String::new(),
            n => format!(
                ", {} asked",
                plural(n, "clarifying question", "clarifying questions")
            ),
        };
        match self.total() {
            0 => "no questions".to_owned(),
            total => format!(
                "{}: {} answered, {}, {} skipped{clarified}",
                plural(total, "question", "questions"),
                self.answered,
                plural(self.taken, "message taken", "messages taken"),
                self.skipped
            ),
        }
    }
}

/// A question as the digest holds it: its ID in the log, when it was asked, who asked, a
/// cleaned gist of it, and for an answer, the topic, the sources, whether the reply was only a
/// dry run, its confidence score with how each signal counted, and the owner's mark on it;
/// for a taken message, the draft held for the owner, if any; and for a question that
/// mentions the owner, the reaction the stand-in suggested or added, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub at: i64,
    pub asker: Who,
    /// Where it was asked, named, never by a raw Teams ID (see [`Entry::chat_shown`]).
    pub chat: String,
    pub gist: String,
    pub topic: Option<String>,
    pub sources: Vec<Source>,
    pub dry_run: bool,
    /// Whether it was asked where the stand-in practices, so its reply wasn't posted.
    pub practice: bool,
    pub confidence: Option<Confidence>,
    pub mark: Option<Mark>,
    /// Whether a draft of the answer waits for the owner.
    pub draft_held: bool,
    /// The reaction the stand-in suggested or added (see [`super::reactions`]).
    pub reaction: Option<Reaction>,
}

impl Item {
    fn of(entry: &Entry) -> Self {
        Self {
            id: entry.id.clone(),
            at: secs(entry.at),
            asker: Who {
                id: notice::clean(&entry.asker.id),
                name: notice::clean(&entry.asker.name),
            },
            chat: notice::clean(&entry.chat_shown()),
            gist: notice::clean_to(&entry.question, GIST_CHARS),
            topic: entry.topic.as_deref().map(notice::clean),
            sources: entry.sources.clone(),
            dry_run: matches!(entry.posting, Some(Posting::DryRun)),
            practice: matches!(entry.posting, Some(Posting::Practice)),
            confidence: entry.confidence.clone(),
            mark: entry.mark,
            draft_held: entry.draft.as_ref().is_some_and(Draft::held),
            reaction: entry.reaction.clone(),
        }
    }

    /// The question as the digest prints it, with times in `tz`.
    fn describe<Tz: TimeZone>(&self, tz: &Tz) -> String {
        let mut text = format!(
            "  {}  {}  {} ({})\n    \"{}\"\n",
            self.id,
            time_in(self.at, tz),
            self.asker.name,
            self.asker.id,
            self.gist
        );
        for (label, value) in self.details() {
            text.push_str(&format!("    {label}: {value}\n"));
        }
        text
    }

    /// What the digest says of the question after who asked and its gist, each with its label:
    /// where it was asked, the topic, the sources, the confidence, a draft held, the mark, the
    /// reaction and why the reply wasn't posted.
    fn details(&self) -> Vec<(&'static str, String)> {
        let mut details = vec![("in", self.chat.clone())];
        if let Some(topic) = &self.topic {
            details.push(("topic", topic.clone()));
        }
        let topic = self.topic.as_deref().unwrap_or_default();
        for source in &self.sources {
            details.push(("source", notice::clean(&source.describe(topic))));
        }
        if let Some(confidence) = &self.confidence {
            let score = format!("{} of 100 ({})", confidence.score, confidence.points());
            details.push(("confidence", score));
        }
        if self.draft_held {
            let draft = "the stand-in's answer waits for you to send, edit or discard it";
            details.push(("draft", draft.to_owned()));
        }
        if let Some(mark) = self.mark {
            details.push(("marked", mark.name().to_owned()));
        }
        if let Some(reaction) = &self.reaction {
            details.push(("reaction", notice::clean(&reaction.describe())));
        }
        if self.dry_run {
            let why = "a dry run, as Teams replies are off";
            details.push(("not posted", why.to_owned()));
        }
        if self.practice {
            let why = "the stand-in practices where it was asked";
            details.push(("not posted", why.to_owned()));
        }
        details
    }

    /// The question as the digest by mail lists it, one labeled line each, with times in
    /// `tz`: its gist first, who asked and when, the details, and its ID last.
    fn mail_fields<Tz: TimeZone>(&self, tz: &Tz) -> Vec<(&'static str, String)> {
        let mut fields = vec![
            ("question", format!("\"{}\"", self.gist)),
            ("from", format!("{} ({})", self.asker.name, self.asker.id)),
            ("asked", time_in(self.at, tz)),
        ];
        fields.extend(self.details());
        fields.push(("ID", self.id.clone()));
        fields
    }

    fn to_json(&self) -> Value {
        let mut value = json!({
            "id": self.id,
            "at": ms(self.at),
            "asker": self.asker,
            "chat_name": self.chat,
            "gist": self.gist,
            "topic": self.topic,
            "sources": self.sources,
            "dry_run": self.dry_run,
            "practice": self.practice,
            "confidence": self.confidence,
            "mark": self.mark,
            "draft_held": self.draft_held,
        });
        if let Some(reaction) = &self.reaction {
            value["reaction"] = json!(reaction);
            value["reaction_shown"] = json!(reaction.describe());
        }
        value
    }
}

/// A reply whose post failed: its question, and when and why it failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedPost {
    pub question: Item,
    pub at: i64,
    pub error: String,
}

/// What happened while the owner was away, from `from` to `to`, in seconds since the Unix
/// epoch (see the module's documentation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Digest {
    pub from: i64,
    pub to: i64,
    pub counts: Counts,
    /// The questions answered, oldest first.
    pub answered: Vec<Item>,
    /// The taken messages that still wait in the queue, oldest first.
    pub waiting: Vec<Item>,
    /// The replies whose post failed.
    pub failed: Vec<FailedPost>,
    /// The times the agent wasn't running when polls were due.
    pub not_running: Vec<Gap>,
    /// When a poll was due that hasn't come yet, if one is overdue: the agent isn't running.
    pub not_running_since: Option<i64>,
    /// When the stand-in's daily Work IQ budget was spent, once a day it was.
    pub budget_spent: Vec<i64>,
    /// The questions that mention the owner with a reaction the stand-in suggested or added,
    /// oldest first.
    pub reactions: Vec<Item>,
    /// How it did in each place the owner lists, and everywhere else (see [`places`]).
    pub places: Vec<PlaceDigest>,
    /// The questions it took a message for because no source covered them, grouped by
    /// subject, the largest group first (see [`gaps`]).
    pub gaps: Vec<KnowledgeGap>,
}

impl Digest {
    /// The digest of `profile`'s stand-in from `from` to `to`, with the taken messages asked
    /// since `waiting_from` that still wait at `now`, and days in `tz`.
    pub fn build<Tz: TimeZone>(
        profile: &Profile,
        from: i64,
        to: i64,
        waiting_from: i64,
        now: i64,
        tz: &Tz,
    ) -> Result<Self> {
        let standin = StandIn::load(&profile.standin_path())?;
        let now_secs = u64::try_from(now).unwrap_or_default();
        let entries = log::entries(profile, now_secs, standin.retention_secs(), None)?;
        let mut digest = Self {
            from,
            to,
            counts: Counts::default(),
            answered: Vec::new(),
            waiting: Vec::new(),
            failed: Vec::new(),
            not_running: Vec::new(),
            not_running_since: None,
            budget_spent: Vec::new(),
            reactions: Vec::new(),
            places: Vec::new(),
            gaps: Vec::new(),
        };
        let mut in_period: Vec<&Entry> = Vec::new();
        for entry in &entries {
            let at = secs(entry.at);
            if (from..=to).contains(&at) {
                in_period.push(entry);
                if entry.reaction.is_some() {
                    digest.reactions.push(Item::of(entry));
                }
                match entry.decision {
                    Decision::Answer => {
                        digest.counts.answered += 1;
                        digest.answered.push(Item::of(entry));
                    }
                    Decision::TakeMessage => digest.counts.taken += 1,
                    Decision::Skip => digest.counts.skipped += 1,
                    Decision::Clarify => digest.counts.clarified += 1,
                    Decision::AnswerCandidate => {}
                }
                if let Some(Posting::Failed { at, error }) = &entry.posting {
                    digest.failed.push(FailedPost {
                        question: Item::of(entry),
                        at: secs(*at),
                        error: notice::clean(error),
                    });
                }
            }
            let taken = entry.decision == Decision::TakeMessage;
            if taken && (waiting_from..=to).contains(&at) && entry.waits(now_secs) {
                digest.waiting.push(Item::of(entry));
            }
        }
        digest.places = places::of(&standin, &in_period);
        let mut owner = vec![super::owner_name(profile)];
        owner.extend(standin.mention_names.iter().cloned());
        digest.gaps = gaps::of(&in_period, &owner, now_secs);
        let polls = Polls::load(&polls::path(profile))?;
        digest.not_running = polls
            .gaps
            .iter()
            .filter(|gap| gap.to >= from && gap.from <= to)
            .copied()
            .collect();
        digest.not_running_since = polls.overdue(now).filter(|&due| due <= to);
        let audit_path = profile.dir.join(audit::FILE);
        let calls = audit::read(&audit_path)
            .with_context(|| format!("reading {}", audit_path.display()))?;
        let mut days = HashSet::new();
        for call in calls {
            let at = call.ts_ms.div_euclid(1000);
            let refused = call.purpose == "stand-in" && call.outcome == "refused";
            if refused && (from..=to).contains(&at) && days.insert(local(at, tz).map(|t| t.date()))
            {
                digest.budget_spent.push(at);
            }
        }
        Ok(digest)
    }

    /// "3 questions, 1 waiting for you".
    pub fn summary(&self) -> String {
        let questions = match self.counts.total() {
            0 => "no questions".to_owned(),
            total => plural(total, "question", "questions"),
        };
        format!("{questions}, {} waiting for you", self.waiting.len())
    }

    /// The subject of the digest by mail.
    pub fn subject(&self) -> String {
        format!("Proofkin: your stand-in's digest: {}", self.summary())
    }

    /// The digest in full, as `proofkin standin digest` prints it (the mail holds it as
    /// [`Self::mail_text`] lays it out), for the stand-in of the owner called `owner` (see
    /// [`super::owner_name`]) of the profile `profile`, whose name only its commands give,
    /// with times in `tz`.
    pub fn describe<Tz: TimeZone>(&self, owner: &str, profile: &str, tz: &Tz) -> String {
        let mut text = format!(
            "{owner}'s stand-in: the digest from {} to {}\n  {}\n  {}\n",
            time_in(self.from, tz),
            time_in(self.to, tz),
            self.counts.describe(),
            self.waiting_line()
        );
        if !self.places.is_empty() {
            text.push_str("\nplaces:\n");
            for place in &self.places {
                text.push_str(&place.describe());
            }
        }
        if !self.answered.is_empty() {
            text.push_str(&format!(
                "\nanswered (mark one right or wrong, which the confidence of its topic's next \
                 answers counts: proofkin standin mark <id> right --profile {profile}):\n"
            ));
            for item in &self.answered {
                text.push_str(&item.describe(tz));
            }
        }
        if !self.waiting.is_empty() {
            text.push_str(&format!(
                "\nwaiting for you (once you have answered one: proofkin standin queue done <id> \
                 --profile {profile}):\n"
            ));
            for item in &self.waiting {
                text.push_str(&item.describe(tz));
            }
        }
        if !self.gaps.is_empty() {
            text.push_str(&format!(
                "\nknowledge gaps: messages taken because no source covered them (add a source \
                 to a topic: proofkin standin source add <topic> --profile {profile}; or answer \
                 one and save it as an FAQ entry: proofkin standin queue answer <id> --text \
                 <answer> --save-to <topic> --profile {profile}):\n"
            ));
            for gap in &self.gaps {
                text.push_str(&gap.describe(tz));
            }
        }
        if !self.failed.is_empty() {
            text.push_str("\nreplies whose post failed (never retried):\n");
            for failed in &self.failed {
                text.push_str(&failed.question.describe(tz));
                text.push_str(&format!(
                    "    failed {}: {}\n",
                    time_in(failed.at, tz),
                    failed.error
                ));
            }
        }
        if !self.reactions.is_empty() {
            text.push_str("\nreactions to questions that mention you (suggested or added):\n");
            for item in &self.reactions {
                text.push_str(&item.describe(tz));
            }
        }
        if !self.not_running.is_empty() || self.not_running_since.is_some() {
            text.push_str(
                "\nthe agent wasn't running when polls were due (its machine off or asleep), so \
                 nothing was answered:\n",
            );
            for gap in &self.not_running {
                text.push_str(&format!(
                    "  {} to {} ({})\n",
                    time_in(gap.from, tz),
                    time_in(gap.to, tz),
                    span(gap.to - gap.from)
                ));
            }
            if let Some(due) = self.not_running_since {
                text.push_str(&format!(
                    "  since {}: no poll has come since\n",
                    time_in(due, tz)
                ));
            }
        }
        if !self.budget_spent.is_empty() {
            text.push_str(
                "\nthe stand-in's daily Work IQ budget was spent, so polling paused until \
                 midnight:\n",
            );
            for at in &self.budget_spent {
                text.push_str(&format!("  {}\n", time_in(*at, tz)));
            }
        }
        text
    }

    /// The digest by mail to the owner's own address, in full, for the stand-in of the owner
    /// called `owner` of the profile `profile`, with times in `tz`: what [`Self::describe`]
    /// holds, laid out to scan. Each section has a heading, underlined, with how many items it
    /// lists; the messages waiting for the owner come first, after the summary; each item is
    /// numbered, a blank line apart, with a label on each line: the question's cleaned gist
    /// first, then who asked, when, the details and its ID. Plain text, as the mail is.
    pub fn mail_text<Tz: TimeZone>(&self, owner: &str, profile: &str, tz: &Tz) -> String {
        let mut text = format!(
            "{owner}'s stand-in: the digest from {} to {}\n",
            time_in(self.from, tz),
            time_in(self.to, tz)
        );
        mail_heading(&mut text, "Summary", None, None);
        text.push_str(&format!("- {}\n", self.counts.describe()));
        text.push_str(&format!("- {}\n", self.waiting_line()));
        if !self.waiting.is_empty() {
            let hint = format!(
                "Once you have answered one: proofkin standin queue done <id> --profile {profile}"
            );
            let waiting = Some(self.waiting.len());
            mail_heading(&mut text, "Waiting for you", waiting, Some(&hint));
            for (n, item) in self.waiting.iter().enumerate() {
                push_fields(&mut text, &format!("{}. ", n + 1), &item.mail_fields(tz));
            }
        }
        if !self.failed.is_empty() {
            let hint = "They are never retried.";
            let failed = Some(self.failed.len());
            mail_heading(&mut text, "Replies whose post failed", failed, Some(hint));
            for (n, failed) in self.failed.iter().enumerate() {
                let mut fields = failed.question.mail_fields(tz);
                let when = format!("{}: {}", time_in(failed.at, tz), failed.error);
                fields.push(("failed", when));
                push_fields(&mut text, &format!("{}. ", n + 1), &fields);
            }
        }
        if !self.gaps.is_empty() {
            let hint = format!(
                "Messages taken because no source covered them. Add a source to a topic: \
                 proofkin standin source add <topic> --profile {profile}; or answer one and \
                 save it as an FAQ entry: proofkin standin queue answer <id> --text <answer> \
                 --save-to <topic> --profile {profile}"
            );
            mail_heading(
                &mut text,
                "Knowledge gaps",
                Some(self.gaps.len()),
                Some(&hint),
            );
            for (n, gap) in self.gaps.iter().enumerate() {
                let mut fields = vec![("gap", gap.shown())];
                if let Some(topic) = &gap.topic {
                    fields.push(("topic", topic.clone()));
                }
                push_fields(&mut text, &format!("{}. ", n + 1), &fields);
                for asked in &gap.questions {
                    let mut fields = asked.question.mail_fields(tz);
                    let status = if asked.waiting {
                        "waits for you"
                    } else {
                        "no longer waits"
                    };
                    fields.push(("status", status.to_owned()));
                    push_fields(&mut text, "   - ", &fields);
                }
            }
        }
        if !self.answered.is_empty() {
            let hint = format!(
                "Mark one right or wrong, which the confidence of its topic's next answers \
                 counts: proofkin standin mark <id> right --profile {profile}"
            );
            let answered = Some(self.answered.len());
            mail_heading(&mut text, "Answered", answered, Some(&hint));
            for (n, item) in self.answered.iter().enumerate() {
                push_fields(&mut text, &format!("{}. ", n + 1), &item.mail_fields(tz));
            }
        }
        if !self.reactions.is_empty() {
            let title = "Reactions to questions that mention you";
            let hint = "Suggested or added by the stand-in.";
            mail_heading(&mut text, title, Some(self.reactions.len()), Some(hint));
            for (n, item) in self.reactions.iter().enumerate() {
                push_fields(&mut text, &format!("{}. ", n + 1), &item.mail_fields(tz));
            }
        }
        if !self.places.is_empty() {
            mail_heading(&mut text, "By place", Some(self.places.len()), None);
            for place in &self.places {
                text.push_str(&format!("- {}\n", place.describe().trim()));
            }
        }
        let stops = self.not_running.len() + usize::from(self.not_running_since.is_some());
        if stops > 0 {
            let hint = "The agent wasn't running when polls were due (its machine off or \
                        asleep), so nothing was answered.";
            mail_heading(&mut text, "Agent not running", Some(stops), Some(hint));
            for gap in &self.not_running {
                text.push_str(&format!(
                    "- {} to {} ({})\n",
                    time_in(gap.from, tz),
                    time_in(gap.to, tz),
                    span(gap.to - gap.from)
                ));
            }
            if let Some(due) = self.not_running_since {
                let since = time_in(due, tz);
                text.push_str(&format!("- since {since}: no poll has come since\n"));
            }
        }
        if !self.budget_spent.is_empty() {
            let hint = "The stand-in's daily Work IQ budget was spent, so polling paused until \
                        midnight.";
            let days = Some(self.budget_spent.len());
            mail_heading(&mut text, "Work IQ budget spent", days, Some(hint));
            for at in &self.budget_spent {
                text.push_str(&format!("- {}\n", time_in(*at, tz)));
            }
        }
        text
    }

    /// "1 message waits for you in the queue", or that none does.
    fn waiting_line(&self) -> String {
        match self.waiting.len() {
            0 => "no messages wait for you".to_owned(),
            1 => "1 message waits for you in the queue".to_owned(),
            n => format!("{n} messages wait for you in the queue"),
        }
    }

    /// The digest for a Teams chat, which may have other members: only the counts, and where
    /// the details are; no askers, no questions, no places and no subjects. It names the
    /// stand-in by its owner, `owner`, and the profile `profile` only in its command.
    pub fn teams_text<Tz: TimeZone>(&self, owner: &str, profile: &str, tz: &Tz) -> String {
        let mut parts = vec![self.counts.describe(), self.summary_waiting()];
        let no_source: usize = self.gaps.iter().map(|gap| gap.questions.len()).sum();
        if no_source > 0 {
            parts.push(format!(
                "{} no source",
                plural(no_source, "message taken had", "messages taken had")
            ));
        }
        if !self.failed.is_empty() {
            parts.push(plural(
                self.failed.len(),
                "reply whose post failed",
                "replies whose post failed",
            ));
        }
        let stops = self.not_running.len() + usize::from(self.not_running_since.is_some());
        if stops > 0 {
            parts.push(format!(
                "the agent wasn't running when polls were due {}",
                plural(stops, "time", "times")
            ));
        }
        if !self.budget_spent.is_empty() {
            parts.push(format!(
                "its Work IQ budget was spent on {}",
                plural(self.budget_spent.len(), "day", "days")
            ));
        }
        format!(
            "Proofkin: the digest of {owner}'s stand-in from {} to {}: {}. {DETAILS} --profile \
             {profile}",
            time_in(self.from, tz),
            time_in(self.to, tz),
            parts.join("; ")
        )
    }

    fn summary_waiting(&self) -> String {
        match self.waiting.len() {
            1 => "1 message waits for you".to_owned(),
            n => format!("{n} messages wait for you"),
        }
    }

    /// As the web UI's API gives it, with times in milliseconds.
    pub fn to_json(&self) -> Value {
        let items = |items: &[Item]| items.iter().map(Item::to_json).collect::<Vec<_>>();
        let failed: Vec<Value> = self
            .failed
            .iter()
            .map(|failed| {
                let mut value = failed.question.to_json();
                value["failed_at"] = json!(ms(failed.at));
                value["error"] = json!(failed.error);
                value
            })
            .collect();
        let gaps: Vec<Value> = self
            .not_running
            .iter()
            .map(|gap| json!({ "from": ms(gap.from), "to": ms(gap.to) }))
            .collect();
        let mut counts = json!({
            "answered": self.counts.answered,
            "taken": self.counts.taken,
            "skipped": self.counts.skipped,
        });
        if self.counts.clarified > 0 {
            counts["clarified"] = json!(self.counts.clarified);
        }
        let mut value = json!({
            "from": ms(self.from),
            "to": ms(self.to),
            "counts": counts,
            "answered": items(&self.answered),
            "waiting": items(&self.waiting),
            "failed": failed,
            "not_running": gaps,
            "not_running_since": self.not_running_since.map(ms),
            "budget_spent": self.budget_spent.iter().copied().map(ms).collect::<Vec<_>>(),
            "places": self.places.iter().map(PlaceDigest::to_json).collect::<Vec<_>>(),
            "gaps": self.gaps.iter().map(KnowledgeGap::to_json).collect::<Vec<_>>(),
        });
        if !self.reactions.is_empty() {
            value["reactions"] = json!(items(&self.reactions));
        }
        value
    }
}

/// What a digest shown on demand covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Period {
    /// The away period in progress, so far.
    Away,
    /// The last away period, once the owner was back.
    Last,
    /// The last this many seconds.
    Since(u64),
}

/// The digest `proofkin standin digest` and the web UI show, and the last one the watcher
/// made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    /// What the digest covers; none when there was no away period yet and no `--since`.
    pub period: Option<Period>,
    pub digest: Option<Digest>,
    pub last: Option<Sent>,
}

impl View {
    /// The digest of `profile`'s stand-in at `now`, with days in `tz`: of the last `since`
    /// seconds, if given; else of the away period in progress, so far; else of the last one.
    pub fn of<Tz: TimeZone>(
        profile: &Profile,
        now: i64,
        since: Option<u64>,
        tz: &Tz,
    ) -> Result<Self> {
        let state = State::load(&path(profile))?;
        let span = match since {
            Some(secs) => {
                let from = now.saturating_sub(i64::try_from(secs).unwrap_or(i64::MAX));
                Some((Period::Since(secs), from, now))
            }
            None => match state.away_since.or_else(|| away_now(profile, now, tz)) {
                Some(from) => Some((Period::Away, from, now)),
                None => state
                    .last_away
                    .map(|last| (Period::Last, last.from, last.to)),
            },
        };
        let (period, digest) = match span {
            Some((period, from, to)) => {
                let digest = Digest::build(profile, from, to, from, now, tz)?;
                (Some(period), Some(digest))
            }
            None => (None, None),
        };
        Ok(Self {
            period,
            digest,
            last: state.last,
        })
    }

    /// What `proofkin standin digest` prints for the stand-in of the owner called `owner` (see
    /// [`super::owner_name`]) of the profile `profile`, with times in `tz`.
    pub fn describe<Tz: TimeZone>(&self, owner: &str, profile: &str, tz: &Tz) -> String {
        let mut text = match (&self.digest, self.period) {
            (Some(digest), Some(period)) => {
                let covers = match period {
                    Period::Away => "you are away: it covers your time away so far".to_owned(),
                    Period::Last => "it covers your last time away".to_owned(),
                    Period::Since(secs) => format!("it covers the last {}", timeout_text(secs)),
                };
                format!("{}{covers}\n", digest.describe(owner, profile, tz))
            }
            _ => format!(
                "{owner}'s stand-in: no time away yet: the digest covers one once the stand-in \
                 is on and you are away; for the last 7 days: proofkin standin digest --since 7d \
                 --profile {profile}\n"
            ),
        };
        if let Some(last) = &self.last {
            text.push_str(&format!("the last {}\n", last.describe(tz)));
        }
        text
    }

    /// As the web UI's API gives it, with times in milliseconds.
    pub fn to_json(&self) -> Value {
        let period = self.period.map(|period| match period {
            Period::Away => "away",
            Period::Last => "last",
            Period::Since(_) => "since",
        });
        json!({
            "period": period,
            "digest": self.digest.as_ref().map(Digest::to_json),
            "last": self.last.as_ref().map(Sent::to_json),
        })
    }
}

/// When the away period in progress at `now` started, if the stand-in is on and its owner
/// away, as the files say, for when the watcher hasn't noted it yet.
fn away_now<Tz: TimeZone>(profile: &Profile, now: i64, tz: &Tz) -> Option<i64> {
    let standin = StandIn::load(&profile.standin_path()).ok()?;
    let state = away::State::load(&away::path(profile)).unwrap_or_default();
    let absence = Absence::at(standin.away, &state, now, tz);
    (standin.enabled && absence.away).then(|| chats::away_since(standin.away, &state, now))
}

/// The `digest` row of `proofkin standin show`: when the digest is made, where it goes, and
/// where the last one went.
pub fn describe_setting(standin: &StandIn, profile: &Profile) -> String {
    let setting = notice::Setting::of(profile);
    let goes = match &setting.to {
        None => "is in the web UI and proofkin standin digest only, as no sign-off notices are \
                 set (proofkin workiq notices mail|teams)"
            .to_owned(),
        Some(WorkIqNotices::Mail) => format!(
            "goes by mail to {}, in full",
            setting
                .address
                .as_deref()
                .unwrap_or("your account's address")
        ),
        Some(WorkIqNotices::Teams { chat }) => {
            let listed = standin
                .chats
                .iter()
                .find(|listed| super::channels::same_id(&listed.id, chat))
                .map(|listed| super::channels::clean(&listed.name))
                .filter(|name| !name.is_empty());
            match listed {
                Some(name) => format!("goes to the Teams chat \"{name}\", with only the counts"),
                None => "goes to the Teams chat you chose for sign-off notices, with only the \
                         counts"
                    .to_owned(),
            }
        }
    };
    let mut text = if standin.digest_daily {
        format!(
            "daily: when you are back, and each morning at the start of your working hours \
             while you are away, the digest of your time away {goes}"
        )
    } else {
        format!(
            "when you are back, the digest of your time away {goes}; to also get one each \
             morning while you are away: proofkin standin digest daily on --profile {}",
            profile.name
        )
    };
    match State::load(&path(profile)) {
        Ok(State {
            last: Some(last), ..
        }) => text.push_str(&format!("; the last {}", last.describe(&Local))),
        Ok(_) => {}
        Err(e) => text.push_str(&format!("; {e:#}")),
    }
    text
}

/// Notes the owner's away periods while the agent runs, and sends the digest when they are
/// back, and with `digest daily on`, each morning while they are away (see the module's
/// documentation). It keeps its Work IQ client while calls succeed.
pub struct Watcher<Tz: TimeZone> {
    profile: Profile,
    state_path: PathBuf,
    connect: Connect,
    clock: Arc<dyn Clock>,
    tz: Tz,
    log: Log,
    client: Option<Arc<Client>>,
    /// The days of the owner's working hours and when they start, once read.
    hours: Option<(Vec<Weekday>, NaiveTime)>,
    /// When the working hours are to be read next.
    hours_due: Option<i64>,
    /// The last line logged about reading the working hours.
    hours_line: Option<String>,
}

impl<Tz: TimeZone> Watcher<Tz> {
    /// A watcher for `profile` that connects with `connect`, goes by `clock`, shows times in
    /// `tz` and logs to `log`.
    pub fn new(
        profile: &Profile,
        connect: Connect,
        clock: Arc<dyn Clock>,
        tz: Tz,
        log: Log,
    ) -> Self {
        Self {
            profile: profile.clone(),
            state_path: path(profile),
            connect,
            clock,
            tz,
            log,
            client: None,
            hours: None,
            hours_due: None,
            hours_line: None,
        }
    }

    /// Notes when an away period starts; sends the digest when the owner is back, or the
    /// daily digest when it is due.
    pub async fn tick(&mut self) {
        let now = self.clock.now().timestamp();
        let Ok(standin) = StandIn::load(&self.profile.standin_path()) else {
            return;
        };
        let away_state = away::State::load(&away::path(&self.profile)).unwrap_or_default();
        let absence = Absence::at(standin.away, &away_state, now, &self.tz);
        let active = standin.enabled && absence.away;
        let mut state = match State::load(&self.state_path) {
            Ok(state) => state,
            Err(e) => {
                (self.log)(&format!("stand-in: {e:#}; the digest starts over"));
                State::default()
            }
        };
        let due = match (state.away_since, active) {
            (None, false) => return,
            (None, true) => {
                state.away_since = Some(chats::away_since(standin.away, &away_state, now));
                None
            }
            (Some(since), true) => {
                if !standin.digest_daily || !self.daily_due(&state, since, now).await {
                    return;
                }
                let from = state.daily_at.filter(|&at| at >= since).unwrap_or(since);
                state.daily_at = Some(now);
                Some((Kind::Daily, from, since))
            }
            (Some(since), false) => {
                // Only a return that is certain: not one from a read of the automatic replies
                // too old to hold, as after the agent slept or was off.
                let fresh = away_state
                    .read
                    .is_some_and(|read| now - read.at < away::HOLD_SECS);
                if standin.enabled && standin.away == Away::Auto && !fresh {
                    return;
                }
                state.away_since = None;
                state.daily_at = None;
                state.last_away = Some(Span {
                    from: since,
                    to: now,
                });
                Some((Kind::Back, since, since))
            }
        };
        if let Some((kind, from, _)) = due {
            // Consume the digest before sending so an interruption can't cause a duplicate.
            state.last = Some(Sent {
                kind,
                from,
                to: now,
                at: now,
                delivery: Delivery::Failed {
                    why: "interrupted before delivery was confirmed".to_owned(),
                },
            });
        }
        if let Err(e) = state.save(&self.state_path) {
            (self.log)(&format!("stand-in: couldn't save the digest state: {e:#}"));
            return;
        }
        if let Some((kind, from, waiting_from)) = due {
            state.last = Some(self.deliver(kind, from, waiting_from, now).await);
            if let Err(e) = state.save(&self.state_path) {
                (self.log)(&format!(
                    "stand-in: couldn't save the digest delivery result: {e:#}"
                ));
            }
        }
    }

    /// Whether the daily digest is due at `now`, in an away period that started at `since`:
    /// today is a working day, its working hours have started, after the period did, and no
    /// daily digest was recorded since they started.
    async fn daily_due(&mut self, state: &State, since: i64, now: i64) -> bool {
        let (days, start) = self.working_hours(now).await;
        let Some(today) = local(now, &self.tz) else {
            return false;
        };
        if !days.contains(&today.weekday()) {
            return false;
        }
        let Some(start_at) = self
            .tz
            .from_local_datetime(&today.date().and_time(start))
            .earliest()
            .map(|start| start.timestamp())
        else {
            return false;
        };
        now >= start_at && start_at > since && state.daily_at.is_none_or(|at| at < start_at)
    }

    /// The days of the owner's working hours and their start: read from their mailbox
    /// settings once a day, or Monday to Friday from 08:00 while they can't be read.
    async fn working_hours(&mut self, now: i64) -> (Vec<Weekday>, NaiveTime) {
        if self.hours_due.is_none_or(|due| now >= due) {
            match self.read_hours().await {
                Ok(hours) => {
                    self.hours = Some(hours);
                    self.hours_due = Some(now + HOURS_EVERY_SECS);
                    self.hours_line = None;
                }
                Err(why) => {
                    self.hours_due = Some(now + HOURS_RETRY_SECS);
                    let why = match why {
                        Failure::Unreadable => {
                            "Work IQ's answer has no working hours Proofkin can read".to_owned()
                        }
                        why => why.describe(),
                    };
                    let line = format!(
                        "stand-in: couldn't read your working hours for the daily digest ({why}); \
                         it goes at the start of the last ones read, or else at 08:00 Monday to \
                         Friday"
                    );
                    if self.hours_line.as_deref() != Some(line.as_str()) {
                        (self.log)(&line);
                        self.hours_line = Some(line);
                    }
                }
            }
        }
        self.hours.clone().unwrap_or_else(|| {
            let weekdays = [
                Weekday::Mon,
                Weekday::Tue,
                Weekday::Wed,
                Weekday::Thu,
                Weekday::Fri,
            ];
            (
                weekdays.to_vec(),
                NaiveTime::from_hms_opt(8, 0, 0).unwrap_or_default(),
            )
        })
    }

    /// Reads the owner's working hours from their mailbox settings, keeping nothing else of
    /// them.
    async fn read_hours(&mut self) -> Result<(Vec<Weekday>, NaiveTime), Failure> {
        let client = self.client()?;
        let context = CallContext::local(Purpose::StandIn);
        let read = match client.fetch_in(&context, &[away::MAILBOX_SETTINGS]).await {
            Ok(result) => {
                let (answer, _) = result.answer_with_status();
                let status = number(answer.pointer("/results/0/statusCode"));
                match status {
                    Some(200) => answer
                        .pointer("/results/0/data")
                        .and_then(Hours::of)
                        .map(|hours| (hours.days, hours.start))
                        .ok_or(Failure::Unreadable),
                    Some(status) => Err(Failure::Status(u16::try_from(status).unwrap_or(u16::MAX))),
                    None => Err(Failure::Unreadable),
                }
            }
            Err(e) => Err(Failure::of(&e)),
        };
        if read.is_ok() {
            self.client = Some(client);
        }
        read
    }

    /// The Work IQ client: the one kept, or a new connection.
    fn client(&mut self) -> Result<Arc<Client>, Failure> {
        match self.client.take() {
            Some(client) => Ok(client),
            None => (self.connect)().map(Arc::new).map_err(|_| Failure::Connect),
        }
    }

    /// Builds the digest from `from` to `now`, with the taken messages asked since
    /// `waiting_from` that still wait, and sends it through the profile's notice setting.
    /// Logs where it went, never what it holds.
    async fn deliver(&mut self, kind: Kind, from: i64, waiting_from: i64, now: i64) -> Sent {
        let what = match kind {
            Kind::Back => "you are back: the digest of your time away",
            Kind::Daily => "the daily digest of your time away",
        };
        let built = Digest::build(&self.profile, from, now, waiting_from, now, &self.tz);
        let (delivery, summary) = match built {
            Ok(digest) => (self.send(&digest).await, digest.summary()),
            Err(e) => {
                let why = format!("{e:#}");
                (Delivery::Failed { why }, "not built".to_owned())
            }
        };
        let mut line = format!("stand-in: {what} ({summary}) {}", delivery.describe());
        if delivery != Delivery::WebOnly {
            let shown = "; it is in the web UI's Stand-in card and with proofkin standin digest";
            line.push_str(shown);
        }
        (self.log)(&line);
        Sent {
            kind,
            from,
            to: now,
            at: now,
            delivery,
        }
    }

    /// Sends `digest` where the profile's notice setting says, as the profile is saved now:
    /// in full by mail, only the counts in Teams; none without a setting.
    async fn send(&mut self, digest: &Digest) -> Delivery {
        let profile = self
            .profile
            .reload()
            .unwrap_or_else(|_| self.profile.clone());
        if notice::Setting::of(&profile).to.is_none() {
            return Delivery::WebOnly;
        }
        let client = match self.client() {
            Ok(client) => client,
            Err(why) => {
                return Delivery::Failed {
                    why: why.describe(),
                };
            }
        };
        let Some(notifier) = Notifier::with_client(&profile, client.clone()) else {
            return Delivery::WebOnly;
        };
        let (owner, name) = (super::owner_name(&profile), &profile.name);
        let sent = notifier
            .send_standin_digest(
                &digest.subject(),
                &digest.mail_text(&owner, name, &self.tz),
                &digest.teams_text(&owner, name, &self.tz),
            )
            .await;
        match sent {
            Ok(()) => {
                self.client = Some(client);
                match notifier.setting() {
                    WorkIqNotices::Mail => Delivery::Mail,
                    WorkIqNotices::Teams { .. } => Delivery::Teams,
                }
            }
            Err(e) => Delivery::Failed { why: why_of(&e) },
        }
    }
}

/// Why sending failed, without what Work IQ said: from a Work IQ error, only its class;
/// Proofkin's own errors, on one line, redacted.
fn why_of(error: &anyhow::Error) -> String {
    if error.downcast_ref::<WorkIqError>().is_some() {
        Failure::of(error).describe()
    } else {
        redact(&one_line(&format!("{error:#}"))).0
    }
}

/// Watches `profile`'s away periods in the background and sends their digests (see
/// [`Watcher`]), by the machine's clock and in its time zone, logging to `log`. Each
/// connection to Work IQ uses the profile as saved then, and records its calls in the
/// profile's audit file, where the stand-in's own budget counts them.
pub fn spawn(profile: &Profile, log: Log) {
    let connect = away::connect(profile);
    let mut watcher = Watcher::new(profile, connect, Arc::new(SystemClock), Local, log);
    tokio::spawn(async move {
        loop {
            watcher.tick().await;
            tokio::time::sleep(LOOK_EVERY).await;
        }
    });
}

/// Starts a section of the digest by mail: a blank line, its title in capitals with how many
/// items it lists, if it counts them, underlined, and what to do about them, if anything.
fn mail_heading(text: &mut String, title: &str, count: Option<usize>, hint: Option<&str>) {
    let mut heading = title.to_uppercase();
    if let Some(count) = count {
        heading.push_str(&format!(" ({count})"));
    }
    let rule = "=".repeat(heading.chars().count());
    text.push_str(&format!("\n\n{heading}\n{rule}\n"));
    if let Some(hint) = hint {
        text.push_str(&format!("{hint}\n"));
    }
}

/// Writes an item of the digest by mail to `text` after a blank line: `fields`, one labeled
/// line each, the first after `first` (like "1. "), the rest indented to line up under it.
fn push_fields(text: &mut String, first: &str, fields: &[(&str, String)]) {
    let indent = " ".repeat(first.chars().count());
    text.push('\n');
    for (i, (label, value)) in fields.iter().enumerate() {
        let lead = if i == 0 { first } else { indent.as_str() };
        let mut chars = label.chars();
        let label: String = chars
            .next()
            .map(|c| c.to_uppercase().chain(chars).collect())
            .unwrap_or_default();
        text.push_str(&format!("{lead}{label}: {value}\n"));
    }
}

/// `n` and the noun: "1 question", "3 questions".
fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

/// `at`, in seconds since the Unix epoch, as a signed time.
fn secs(at: u64) -> i64 {
    i64::try_from(at).unwrap_or(i64::MAX)
}

/// `secs` in milliseconds, as the web UI takes times.
fn ms(secs: i64) -> i64 {
    secs.saturating_mul(1000)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

    use chrono::{DateTime, FixedOffset, NaiveDateTime};

    use super::*;
    use crate::profile::{WorkIqAccount, WorkIqConnection};
    use crate::standin::{Judgment, Question, Reply, parse_asker};
    use crate::workiq::audit::Audit;
    use crate::workiq::client::{
        Class, FixedToken, Incoming, Outgoing, RequestIds, Sleeper, Transport, WorkIqErrorKind,
    };

    /// A question no Teams chat and no log line may get.
    const SECRET_QUESTION: &str = "When does the payments release ship to Contoso Bank?";
    /// What Work IQ says when it refuses a call: no record may keep it.
    const QUOTED: &str = "QUOTED-TEXT of the refused mail";

    /// "2026-12-14 08:00", in UTC, in seconds since the Unix epoch (2026-12-14 is a Monday).
    fn utc(time: &str) -> i64 {
        NaiveDateTime::parse_from_str(&format!("{time}:00"), "%Y-%m-%d %H:%M:%S")
            .unwrap()
            .and_utc()
            .timestamp()
    }

    /// The owner's time zone in these tests: UTC+1.
    fn plus_one() -> FixedOffset {
        FixedOffset::east_opt(3_600).unwrap()
    }

    /// Microsoft Graph's mailbox settings as Work IQ's `fetch` gives them: working hours from
    /// 09:30 to 17:00, Monday to Friday, and an automatic reply's text, which nothing may
    /// keep.
    fn mailbox() -> Value {
        json!({ "results": [{
            "statusCode": 200,
            "data": {
                "automaticRepliesSetting": {
                    "status": "alwaysEnabled",
                    "internalReplyMessage": "INTERNAL-TEXT I'm away",
                },
                "workingHours": {
                    "daysOfWeek": ["monday", "tuesday", "wednesday", "thursday", "friday"],
                    "startTime": "09:30:00.0000000",
                    "endTime": "17:00:00.0000000",
                    "timeZone": { "name": "W. Europe Standard Time" },
                },
            },
        }]})
    }

    fn answer_of(answer: Value) -> Value {
        json!({
            "content": [{ "type": "text", "text": answer.to_string() }],
            "structuredContent": answer,
            "isError": false,
        })
    }

    /// Work IQ that answers each `fetch` of the mailbox settings with `mailbox`, and takes
    /// each `do_action` and `create_entity` call, keeping the state at send time and each
    /// call's tool and arguments; the next call fails as `fails` says, if it does.
    struct FakeWorkIq {
        calls: Mutex<Vec<(String, Value)>>,
        fails: Mutex<Option<WorkIqError>>,
        mailbox: Mutex<Value>,
        state_path: PathBuf,
        state_at_send: Mutex<Option<State>>,
    }

    #[async_trait::async_trait]
    impl Transport for FakeWorkIq {
        async fn send(&self, outgoing: Outgoing) -> Result<Incoming, WorkIqError> {
            let message = &outgoing.message;
            let result = match message["method"].as_str().unwrap() {
                "initialize" | "notifications/initialized" => json!({}),
                "tools/list" => json!({ "tools": [
                    { "name": "fetch" }, { "name": "do_action" }, { "name": "create_entity" },
                ]}),
                "tools/call" => {
                    let tool = message["params"]["name"].as_str().unwrap().to_owned();
                    let arguments = message["params"]["arguments"].clone();
                    if tool == "fetch" {
                        assert_eq!(arguments["entityUrls"], json!([away::MAILBOX_SETTINGS]));
                    }
                    if matches!(tool.as_str(), "do_action" | "create_entity") {
                        *self.state_at_send.lock().unwrap() =
                            Some(State::load(&self.state_path).unwrap());
                    }
                    self.calls.lock().unwrap().push((tool.clone(), arguments));
                    if let Some(error) = self.fails.lock().unwrap().take() {
                        return Err(error);
                    }
                    match tool.as_str() {
                        "fetch" => answer_of(self.mailbox.lock().unwrap().clone()),
                        "do_action" | "create_entity" => answer_of(json!({ "statusCode": 202 })),
                        tool => panic!("unexpected tool: {tool}"),
                    }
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

    struct FakeClock(AtomicI64);

    impl Clock for FakeClock {
        fn now(&self) -> DateTime<Local> {
            let now = self.0.load(Ordering::SeqCst);
            DateTime::from_timestamp(now, 0)
                .unwrap()
                .with_timezone(&Local)
        }
    }

    /// Alice's profile, signed in to Work IQ as alice@contoso.com with sign-off notices
    /// `notices`, her stand-in on with `away` set, and a digest watcher on fake Work IQ by a
    /// fake clock, showing times in UTC+1.
    struct Alice {
        _root: tempfile::TempDir,
        profile: Profile,
        work_iq: Arc<FakeWorkIq>,
        connects: Arc<AtomicUsize>,
        clock: Arc<FakeClock>,
        lines: Arc<Mutex<Vec<String>>>,
        watcher: Watcher<FixedOffset>,
    }

    impl Alice {
        fn new(notices: Option<WorkIqNotices>, away: Away) -> Self {
            let root = tempfile::tempdir().unwrap();
            let mut profile = Profile::open_in(root.path(), "alice").unwrap();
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
            profile.config.workiq_notices = notices;
            profile.save().unwrap();
            let work_iq = Arc::new(FakeWorkIq {
                calls: Mutex::new(Vec::new()),
                fails: Mutex::new(None),
                mailbox: Mutex::new(mailbox()),
                state_path: path(&profile),
                state_at_send: Mutex::new(None),
            });
            let connects = Arc::new(AtomicUsize::new(0));
            let clock = Arc::new(FakeClock(AtomicI64::new(0)));
            let lines = Arc::new(Mutex::new(Vec::new()));
            let connect: Connect = {
                let (profile, work_iq) = (profile.clone(), work_iq.clone());
                let (connects, clock) = (connects.clone(), clock.clone());
                Box::new(move || {
                    connects.fetch_add(1, Ordering::SeqCst);
                    let audit = Audit::for_profile(&profile).with_clock(clock.clone());
                    let tokens = Arc::new(FixedToken("token".to_owned()));
                    Ok(Client::with_transport(work_iq.clone(), tokens)
                        .with_audit(Arc::new(audit))
                        .with_sleeper(Arc::new(NoWait)))
                })
            };
            let log: Log = {
                let lines = lines.clone();
                Arc::new(move |line: &str| lines.lock().unwrap().push(line.to_owned()))
            };
            let watcher = Watcher::new(&profile, connect, clock.clone(), plus_one(), log);
            let alice = Self {
                _root: root,
                profile,
                work_iq,
                connects,
                clock,
                lines,
                watcher,
            };
            alice.set(away, false);
            alice
        }

        /// Sets `away`, and the daily digest on or off, with the stand-in on.
        fn set(&self, away: Away, daily: bool) {
            let standin = StandIn {
                enabled: true,
                away,
                digest_daily: daily,
                ..StandIn::default()
            };
            standin.save(&self.profile.standin_path()).unwrap();
        }

        /// The watcher's tick at `time` (see [`utc`]).
        async fn at(&mut self, time: &str) {
            self.clock.0.store(utc(time), Ordering::SeqCst);
            self.watcher.tick().await;
        }

        /// Logs `text`, asked by `asker` at `time` and decided `decision`, an answer from the
        /// payments-release topic, with its source.
        fn asked(&self, asker: &str, text: &str, time: &str, decision: Decision) -> Entry {
            let at = utc(time);
            let question = Question {
                id: format!("message-{at}"),
                text: text.to_owned(),
                asker: parse_asker(asker).unwrap(),
                chat: "19:chat@thread.v2".to_owned(),
                at: at as u64,
                outsiders: None,
                before: Vec::new(),
                after: Vec::new(),
                clarifies: None,
                chat_name: None,
                html: None,
            };
            let answer = decision == Decision::Answer;
            let sources = vec![Source {
                title: "Release plan".to_owned(),
                link: Some("https://wiki.contoso.com/release".to_owned()),
                section: None,
            }];
            let judged = Judgment {
                decision,
                rule: if answer { 8 } else { 6 },
                reason: "decided".to_owned(),
                reasons: vec!["decided".to_owned()],
                topic: answer.then(|| "payments-release".to_owned()),
                answer: answer.then(|| "On Dec 18.".to_owned()),
                sources: if answer { sources } else { Vec::new() },
                reply: (decision != Decision::Skip)
                    .then(|| Reply("Alice Smith's stand-in (AI): On Dec 18.".to_owned(), None)),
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
            log::record(&self.profile, &question, None, &judged).unwrap()
        }

        /// The Work IQ calls since the last call: each one's tool and arguments.
        fn calls(&self) -> Vec<(String, Value)> {
            std::mem::take(&mut *self.work_iq.calls.lock().unwrap())
        }

        fn state(&self) -> State {
            State::load(&path(&self.profile)).unwrap()
        }

        fn state_at_send(&self) -> State {
            self.work_iq.state_at_send.lock().unwrap().take().unwrap()
        }

        /// The lines logged since the last call.
        fn logged(&self) -> Vec<String> {
            std::mem::take(&mut *self.lines.lock().unwrap())
        }
    }

    /// A line of the Work IQ audit file: a call at `time` with `purpose` and `outcome`.
    fn audit_line(time: &str, purpose: &str, outcome: &str) -> String {
        json!({
            "ts_ms": utc(time) * 1000,
            "tool": "fetch",
            "purpose": purpose,
            "audience": "local",
            "query_sha256": "",
            "query_chars": 0,
            "outcome": outcome,
            "duration_ms": 0,
        })
        .to_string()
    }

    /// The digest of a period counts the questions decided within it by decision, and lists
    /// each answered one (who asked, a gist of the question, the topic and the sources), each
    /// taken message from it still waiting (not one marked done), each failed post, the times
    /// the agent wasn't running and the days the stand-in's Work IQ budget was spent, once a
    /// day; nothing from before or after it. The gist is cleaned and cut, its secrets redacted.
    #[test]
    fn the_digest_counts_each_decision_and_lists_what_happened_in_the_period() {
        let alice = Alice::new(None, Away::On);
        let profile = &alice.profile;
        let adele = "Adele Vance <adele@contoso.com>";
        let megan = "Megan Bowen <megan@contoso.com>";
        let answer = Decision::Answer;
        alice.asked(adele, "Before the period?", "2026-12-13 12:00", answer);
        let (token, tail) = ("a1B2".repeat(9), "x".repeat(200));
        let long = format!("{SECRET_QUESTION} ghp_{token} {tail}");
        let answered = alice.asked(adele, &long, "2026-12-14 10:00", Decision::Answer);
        let taken = Decision::TakeMessage;
        let waiting = alice.asked(megan, "Can you call me?", "2026-12-14 11:00", taken);
        let done = alice.asked(megan, "And the budget?", "2026-12-14 12:00", taken);
        log::mark_done(profile, &done.id, utc("2026-12-14 13:00") as u64).unwrap();
        alice.asked(megan, "Ignored", "2026-12-14 14:00", Decision::Skip);
        alice.asked(megan, "Is it fixed?", "2026-12-14 15:00", Decision::Clarify);
        let failed = alice.asked(adele, "Who owns it?", "2026-12-15 09:00", Decision::Answer);
        let posting = Posting::Failed {
            at: utc("2026-12-15 09:01") as u64,
            error: "Work IQ answered 500".to_owned(),
        };
        log::record_posting(profile, &failed.id, posting).unwrap();
        alice.asked(adele, "After the period?", "2026-12-17 12:00", answer);
        let polls = Polls {
            gaps: vec![
                Gap {
                    from: utc("2026-12-12 10:00"),
                    to: utc("2026-12-12 11:00"),
                },
                Gap {
                    from: utc("2026-12-14 20:00"),
                    to: utc("2026-12-15 06:30"),
                },
            ],
            ..Polls::default()
        };
        polls.save(&polls::path(profile)).unwrap();
        let audit = [
            audit_line("2026-12-13 15:00", "stand-in", "refused"),
            audit_line("2026-12-15 15:00", "stand-in", "ok"),
            audit_line("2026-12-15 15:02", "stand-in", "refused"),
            audit_line("2026-12-15 15:30", "stand-in", "refused"),
            audit_line("2026-12-15 16:00", "command", "refused"),
        ];
        std::fs::write(profile.dir.join(audit::FILE), audit.join("\n") + "\n").unwrap();

        let (from, to) = (utc("2026-12-14 08:00"), utc("2026-12-16 17:00"));
        let digest = Digest::build(profile, from, to, from, to, &plus_one()).unwrap();
        let counts = Counts {
            answered: 2,
            taken: 2,
            skipped: 1,
            clarified: 1,
        };
        assert_eq!(digest.counts, counts);
        let ids = |items: &[Item]| items.iter().map(|i| i.id.clone()).collect::<Vec<_>>();
        let answered_ids = [answered.id.clone(), failed.id.clone()];
        assert_eq!(ids(&digest.answered), answered_ids);
        assert_eq!(ids(&digest.waiting), std::slice::from_ref(&waiting.id));
        let first = &digest.answered[0];
        assert_eq!(first.asker.name, "Adele Vance");
        assert_eq!(first.asker.id, "adele@contoso.com");
        assert!(first.gist.starts_with(SECRET_QUESTION), "{}", first.gist);
        assert!(first.gist.contains("[REDACTED"), "{}", first.gist);
        assert!(!first.gist.contains("ghp_"), "{}", first.gist);
        assert_eq!(first.gist.chars().count(), GIST_CHARS);
        assert_eq!(first.topic.as_deref(), Some("payments-release"));
        assert_eq!(first.sources[0].title, "Release plan");
        assert_eq!(digest.failed.len(), 1);
        assert_eq!(digest.failed[0].question.id, failed.id);
        assert_eq!(digest.failed[0].error, "Work IQ answered 500");
        assert_eq!(digest.not_running, [polls.gaps[1]]);
        assert_eq!(digest.budget_spent, [utc("2026-12-15 15:02")]);

        let text = digest.describe("Alice Smith", "alice", &plus_one());
        let first_line = format!(
            "  {}  Mon 2026-12-14 11:00  Adele Vance (adele@contoso.com)\n",
            answered.id
        );
        for part in [
            "Alice Smith's stand-in: the digest from Mon 2026-12-14 09:00 to Wed 2026-12-16 \
             18:00\n  6 questions: 2 answered, 2 messages taken, 1 skipped, 1 clarifying \
             question asked\n  1 message waits for you in the queue\n",
            "\nanswered (mark one right or wrong, which the confidence of its topic's next \
             answers counts: proofkin standin mark <id> right --profile alice):\n",
            &first_line,
            "    topic: payments-release\n",
            "    in: a group chat with Adele Vance\n",
            "    source: payments-release: \"Release plan\" (https://wiki.contoso.com/release)\n",
            "\nwaiting for you (once you have answered one: proofkin standin queue done <id> \
             --profile alice):\n",
            "    \"Can you call me?\"\n",
            "\nreplies whose post failed (never retried):\n",
            "    failed Tue 2026-12-15 10:01: Work IQ answered 500\n",
            "  Mon 2026-12-14 21:00 to Tue 2026-12-15 07:30 (10 h 30 min)\n",
            "polling paused until midnight:\n  Tue 2026-12-15 16:02\n",
        ] {
            assert!(text.contains(part), "{part:?} is not in:\n{text}");
        }
        for absent in [
            "Before the period?",
            "After the period?",
            "And the budget?",
            "Ignored",
            "19:chat@thread.v2",
        ] {
            assert!(!text.contains(absent), "{absent:?} is in:\n{text}");
        }
        let json = digest.to_json();
        assert_eq!(
            json["answered"][0]["chat_name"],
            "a group chat with Adele Vance"
        );
    }

    /// The digest shows each answer's confidence score with how each signal counted, the
    /// owner's right or wrong mark on it, with how to mark one, and for a taken message whose
    /// answer waits as a draft, that it does; its JSON gives them too.
    #[test]
    fn the_digest_shows_each_answers_score_its_mark_and_a_draft_waiting() {
        use super::super::confidence::{self, Confidence};
        use super::super::drafts::Draft;
        let alice = Alice::new(None, Away::On);
        let profile = &alice.profile;
        let adele = "Adele Vance <adele@contoso.com>";
        let answered = alice.asked(adele, "When?", "2026-12-14 10:00", Decision::Answer);
        let held = alice.asked(adele, "Why?", "2026-12-14 11:00", Decision::TakeMessage);
        let score = Confidence::of(vec![
            confidence::routing(Some(90), None),
            confidence::coverage(false),
            confidence::grounding(3, 3),
        ]);
        let entries: Vec<Entry> = log::all(profile)
            .unwrap()
            .into_iter()
            .map(|mut entry| {
                if entry.id == answered.id {
                    entry.confidence = Some(score.clone());
                } else if entry.id == held.id {
                    let draft = Draft::of("payments-release", "Because.".into(), Vec::new(), None);
                    entry.draft = Some(draft);
                }
                entry
            })
            .collect();
        let lines: String = entries
            .iter()
            .map(|entry| format!("{}\n", serde_json::to_string(entry).unwrap()))
            .collect();
        std::fs::write(profile.standin_log_path(), lines).unwrap();
        log::mark(profile, &answered.id, Some(Mark::Right)).unwrap();

        let (from, to) = (utc("2026-12-14 08:00"), utc("2026-12-14 17:00"));
        let digest = Digest::build(profile, from, to, from, to, &plus_one()).unwrap();
        let text = digest.describe("Alice Smith", "alice", &plus_one());
        for part in [
            "proofkin standin mark <id> right --profile alice):\n",
            "    confidence: 74 of 100 (routing 14/15, coverage 20/20, grounding 40/40)\n",
            "    marked: right\n",
            "    draft: the stand-in's answer waits for you to send, edit or discard it\n",
        ] {
            assert!(text.contains(part), "{part:?} is not in:\n{text}");
        }
        let json = digest.answered[0].to_json();
        assert_eq!(json["confidence"]["score"], 74);
        assert_eq!(json["mark"], "right");
        assert_eq!(digest.waiting[0].to_json()["draft_held"], true);
    }

    /// The digest by mail gives each section a heading in capitals, underlined, with how many
    /// items it lists, the messages waiting for the owner first, and each item numbered, a
    /// blank line apart, with a label on each line. A question sent with paragraphs, numbered
    /// and bulleted lists and a table shows only as its cleaned gist, on one line and cut to
    /// 120 characters, its secrets redacted; the Teams digest of the same period still holds
    /// only the counts.
    #[test]
    fn the_digest_by_mail_has_headings_and_labeled_items_with_the_waiting_ones_first() {
        let alice = Alice::new(None, Away::On);
        let profile = &alice.profile;
        let adele = "Adele Vance <adele@contoso.com>";
        let megan = "Megan Bowen <megan@contoso.com>";
        let listed = "Two things on the release:\n\n\n1. Does it ship Friday?\n2. Who signs \
                      off?\n\n- staging\n- prod\n\n| Env | Date |\n| EU | Dec 18 |";
        let (token, tail) = ("a1B2".repeat(9), "word ".repeat(60));
        let long = format!("{SECRET_QUESTION}\n\nghp_{token}\n{tail}");
        let answered = alice.asked(adele, &long, "2026-12-14 10:00", Decision::Answer);
        let waiting = alice.asked(megan, listed, "2026-12-14 11:00", Decision::TakeMessage);
        let posting = Posting::Failed {
            at: utc("2026-12-14 10:01") as u64,
            error: "Work IQ answered 500".to_owned(),
        };
        log::record_posting(profile, &answered.id, posting).unwrap();
        let (from, to) = (utc("2026-12-14 08:00"), utc("2026-12-14 17:00"));
        let digest = Digest::build(profile, from, to, from, to, &plus_one()).unwrap();
        let text = digest.mail_text("Alice Smith", "alice", &plus_one());

        let gist = &digest.answered[0].gist;
        assert_eq!(gist.chars().count(), GIST_CHARS);
        assert!(gist.starts_with(SECRET_QUESTION), "{gist}");
        assert!(gist.contains("[REDACTED"), "{gist}");
        let listed_gist = &digest.waiting[0].gist;
        assert!(listed_gist.starts_with("Two things on the release: 1. Does it ship"));
        let summary = "Alice Smith's stand-in: the digest from Mon 2026-12-14 09:00 to Mon \
                       2026-12-14 18:00\n\n\nSUMMARY\n=======\n- 2 questions: 1 answered, 1 \
                       message taken, 0 skipped\n- 1 message waits for you in the queue\n";
        let waiting_section = format!(
            "\n\nWAITING FOR YOU (1)\n===================\nOnce you have answered one: \
             proofkin standin queue done <id> --profile alice\n\n1. Question: \
             \"{listed_gist}\"\n   From: Megan Bowen (megan@contoso.com)\n   Asked: Mon \
             2026-12-14 12:00\n   In: a group chat with Megan Bowen\n   ID: {}\n",
            waiting.id
        );
        let answered_section = format!(
            "\n\nANSWERED (1)\n============\nMark one right or wrong, which the confidence of \
             its topic's next answers counts: proofkin standin mark <id> right --profile \
             alice\n\n1. Question: \"{gist}\"\n   From: Adele Vance (adele@contoso.com)\n   \
             Asked: Mon 2026-12-14 11:00\n   In: a group chat with Adele Vance\n   Topic: \
             payments-release\n   Source: payments-release: \"Release plan\" \
             (https://wiki.contoso.com/release)\n   ID: {}\n",
            answered.id
        );
        assert!(text.starts_with(summary), "{text}");
        let failed_section = format!(
            "\n\nREPLIES WHOSE POST FAILED (1)\n=============================\nThey are never \
             retried.\n\n1. Question: \"{gist}\"\n"
        );
        let failed_at = "\n   Failed: Mon 2026-12-14 11:01: Work IQ answered 500\n";
        for part in [
            waiting_section.as_str(),
            answered_section.as_str(),
            &failed_section,
            failed_at,
        ] {
            assert!(text.contains(part), "{part:?} is not in:\n{text}");
        }
        let at = |part: &str| text.find(part).unwrap();
        assert!(at("WAITING FOR YOU") < at("REPLIES WHOSE"), "{text}");
        assert!(at("REPLIES WHOSE") < at("ANSWERED"), "{text}");
        for absent in [
            "ghp_".to_owned(),
            token.clone(),
            "\n2. Who signs off?".to_owned(),
            "\n- prod".to_owned(),
            "\n| EU".to_owned(),
            "word ".repeat(30),
        ] {
            assert!(!text.contains(&absent), "{absent:?} is in:\n{text}");
        }

        let teams = digest.teams_text("Alice Smith", "alice", &plus_one());
        assert_eq!(
            teams,
            "Proofkin: the digest of Alice Smith's stand-in from Mon 2026-12-14 09:00 to Mon \
             2026-12-14 18:00: 2 questions: 1 answered, 1 message taken, 0 skipped; 1 message \
             waits for you; 1 reply whose post failed. The details are only in Proofkin's web \
             UI (the Stand-in card) and with: proofkin standin digest --profile alice"
        );
        for absent in [
            "Adele",
            "Megan",
            "Question:",
            "Contoso",
            "ship",
            "REDACTED",
            "ghp_",
        ] {
            assert!(!teams.contains(absent), "{absent:?} is in: {teams}");
        }
    }

    /// When the owner is back, the digest of their whole time away goes once, by mail to their
    /// own address, in full: a `do_action` on /me/sendMail, audited with purpose stand-in so
    /// it counts toward the stand-in's own budget. The agent's log says where it went, never a
    /// question, and the digest's file keeps times only; noting the start of the period calls
    /// nothing.
    #[tokio::test]
    async fn when_the_owner_is_back_the_digest_goes_by_mail_in_full_once() {
        let mut alice = Alice::new(Some(WorkIqNotices::Mail), Away::On);
        alice.at("2026-12-14 08:00").await;
        assert_eq!(alice.state().away_since, Some(utc("2026-12-14 08:00")));
        let adele = "Adele Vance <adele@contoso.com>";
        alice.asked(adele, SECRET_QUESTION, "2026-12-14 10:00", Decision::Answer);
        alice.at("2026-12-15 08:00").await;
        assert!(alice.calls().is_empty());
        assert_eq!(alice.connects.load(Ordering::SeqCst), 0);

        alice.set(Away::Off, false);
        alice.at("2026-12-16 09:00").await;
        let calls = alice.calls();
        assert_eq!(calls.len(), 1, "{calls:?}");
        let (tool, arguments) = &calls[0];
        assert_eq!(tool, "do_action");
        assert_eq!(arguments["actionUrl"], "/me/sendMail");
        let message = &arguments["jsonBody"]["message"];
        assert_eq!(
            message["toRecipients"],
            json!([{ "emailAddress": { "address": "alice@contoso.com" } }])
        );
        assert_eq!(
            message["subject"],
            "Proofkin: your stand-in's digest: 1 question, 0 waiting for you"
        );
        let body = message["body"]["content"].as_str().unwrap();
        let period = "from Mon 2026-12-14 09:00 to Wed 2026-12-16 10:00";
        assert!(body.contains(period), "{body}");
        assert!(body.contains("Adele Vance (adele@contoso.com)"), "{body}");
        assert!(body.contains(SECRET_QUESTION), "{body}");
        let laid_out = "\n\nANSWERED (1)\n============\n";
        assert!(body.contains(laid_out), "{body}");
        let question = format!("\n1. Question: \"{SECRET_QUESTION}\"\n   From: Adele Vance");
        assert!(body.contains(&question), "{body}");
        let audited = audit::read(&alice.profile.dir.join(audit::FILE)).unwrap();
        let sent: Vec<_> = audited
            .iter()
            .filter(|call| call.tool == "do_action")
            .map(|call| (call.purpose.as_str(), call.outcome.as_str()))
            .collect();
        assert_eq!(sent, [("stand-in", "ok")]);
        assert_eq!(
            alice.logged(),
            [
                "stand-in: you are back: the digest of your time away (1 question, 0 waiting \
                 for you) went by mail to your own address; it is in the web UI's Stand-in card \
                 and with proofkin standin digest"
            ]
        );

        let state = alice.state();
        assert_eq!(state.away_since, None);
        let span = Span {
            from: utc("2026-12-14 08:00"),
            to: utc("2026-12-16 09:00"),
        };
        assert_eq!(state.last_away, Some(span));
        let last = state.last.unwrap();
        assert_eq!((last.kind, last.delivery), (Kind::Back, Delivery::Mail));
        let saved = std::fs::read_to_string(path(&alice.profile)).unwrap();
        assert!(!saved.contains("Adele"), "{saved}");
        assert!(!saved.contains("payments"), "{saved}");

        let at_send = alice.state_at_send();
        assert_eq!(at_send.away_since, None);
        assert_eq!(at_send.last_away, Some(span));
        let attempt = at_send.last.as_ref().unwrap();
        assert_eq!(
            (attempt.kind, attempt.from, attempt.to),
            (Kind::Back, span.from, span.to)
        );
        assert!(
            matches!(&attempt.delivery, Delivery::Failed { why } if why.contains("interrupted"))
        );
        // Resume with the state that would survive if the result had not been saved.
        at_send.save(&path(&alice.profile)).unwrap();
        alice.at("2026-12-16 09:01").await;
        alice.at("2026-12-17 09:00").await;
        assert!(alice.calls().is_empty());
        assert!(alice.logged().is_empty());
        let now = utc("2026-12-17 09:00");
        let shown = View::of(&alice.profile, now, None, &plus_one()).unwrap();
        assert_eq!(shown.period, Some(Period::Last));
        assert_eq!(shown.digest.unwrap().counts.answered, 1);
    }

    /// In a Teams chat, which may have other members, the digest has only the counts and
    /// where the details are: no askers, no questions, no places and no knowledge gaps'
    /// subjects, only how many messages taken had no source. It names the stand-in by its
    /// owner's name, and the profile only in the command it gives.
    #[tokio::test]
    async fn in_a_teams_chat_the_digest_has_only_the_counts() {
        use super::super::Lacking;
        use super::super::listening::{ChatType, ListenedChat};
        use super::places::tests::{DESIGN, Decided, logged};
        let chat = "19:crew_1@thread.v2".to_owned();
        let mut alice = Alice::new(Some(WorkIqNotices::Teams { chat }), Away::On);
        alice.at("2026-12-14 08:00").await;
        let adele = "Adele Vance <adele@contoso.com>";
        let taken = Decision::TakeMessage;
        alice.asked(adele, SECRET_QUESTION, "2026-12-14 10:00", Decision::Answer);
        alice.asked(adele, "Can you call me?", "2026-12-14 11:00", taken);
        let gap = "How do I fix the ingestion lag on the EU cluster?";
        let no_source = Decided::Lacked(Lacking::Knowledge);
        let design = (DESIGN, None);
        let at = "2026-12-14 12:00";
        logged(&alice.profile, gap, at, design, no_source, Some("platform"));
        alice.set(Away::Off, false);
        let mut standin = StandIn::load(&alice.profile.standin_path()).unwrap();
        standin.chats = vec![ListenedChat {
            id: DESIGN.to_owned(),
            name: "Design review".to_owned(),
            kind: ChatType::Group,
            ..ListenedChat::default()
        }];
        standin.save(&alice.profile.standin_path()).unwrap();
        alice.at("2026-12-16 09:00").await;
        let calls = alice.calls();
        assert_eq!(calls.len(), 1, "{calls:?}");
        let (tool, arguments) = &calls[0];
        assert_eq!(tool, "create_entity");
        let parent = "/chats/19:crew_1@thread.v2/messages";
        assert_eq!(arguments["parentUrl"], parent);
        let text = arguments["jsonBody"]["body"]["content"].as_str().unwrap();
        assert_eq!(
            text,
            "Proofkin: the digest of Alice Smith's stand-in from Mon 2026-12-14 09:00 to Wed \
             2026-12-16 10:00: 3 questions: 1 answered, 2 messages taken, 0 skipped; 2 messages \
             wait for you; 1 message taken had no source. The details are only in Proofkin's \
             web UI (the Stand-in card) and with: proofkin standin digest --profile alice"
        );
        for absent in [
            "Adele",
            "adele@",
            SECRET_QUESTION,
            "Can you call me",
            "payments",
            gap,
            "ingestion",
            "lag",
            "EU",
            "platform",
            "Design",
            DESIGN,
            "everywhere else",
        ] {
            assert!(!text.contains(absent), "{absent:?} is in: {text}");
        }
        assert_eq!(alice.state().last.unwrap().delivery, Delivery::Teams);
        // The web UI and the mail have the detail.
        let now = utc("2026-12-16 10:00");
        let view = View::of(&alice.profile, now, None, &plus_one()).unwrap();
        let digest = view.digest.unwrap();
        assert_eq!(digest.gaps[0].subject, "ingestion lag EU cluster");
        assert_eq!(digest.places[0].name, "the group chat \"Design review\"");
    }

    /// Without a notice setting, the digest is in the web UI and `proofkin standin digest`
    /// only: nothing connects to Work IQ, and the record says so. Shown on demand, it covers
    /// the time away so far while the owner is away, and then their last time away.
    #[tokio::test]
    async fn without_a_notice_setting_the_digest_is_in_the_web_ui_only() {
        let mut alice = Alice::new(None, Away::On);
        alice.at("2026-12-14 08:00").await;
        let adele = "Adele Vance <adele@contoso.com>";
        alice.asked(adele, "Hi?", "2026-12-14 10:00", Decision::Skip);
        let now = utc("2026-12-15 08:00");
        let view = View::of(&alice.profile, now, None, &plus_one()).unwrap();
        assert_eq!(view.period, Some(Period::Away));
        let shown = view.describe("Alice Smith", "alice", &plus_one());
        let so_far = "you are away: it covers your time away so far";
        assert!(shown.contains(so_far), "{shown}");

        alice.set(Away::Off, false);
        alice.at("2026-12-16 09:00").await;
        assert_eq!(alice.connects.load(Ordering::SeqCst), 0);
        assert!(alice.calls().is_empty());
        assert_eq!(alice.state().last.unwrap().delivery, Delivery::WebOnly);
        let now = utc("2026-12-16 10:00");
        let view = View::of(&alice.profile, now, None, &plus_one()).unwrap();
        let shown = view.describe("Alice Smith", "alice", &plus_one());
        assert!(shown.contains("it covers your last time away"), "{shown}");
        let last = "the last digest, when you were back, from Mon 2026-12-14 09:00 to Wed \
                    2026-12-16 10:00 is in the web UI only, as no sign-off notices are set to \
                    send it";
        assert!(shown.contains(last), "{shown}");
        let json = view.to_json();
        assert_eq!(json["period"], "last");
        assert_eq!(json["last"]["delivery"], "web-only");
        assert_eq!(json["digest"]["counts"]["skipped"], 1);
        assert_eq!(json["digest"]["from"], utc("2026-12-14 08:00") * 1000);
    }

    /// A digest whose send fails is recorded with why, from the error's class only, never
    /// what Work IQ said, and isn't sent again.
    #[tokio::test]
    async fn a_digest_that_fails_to_send_is_recorded_and_not_retried() {
        let mut alice = Alice::new(Some(WorkIqNotices::Mail), Away::On);
        alice.at("2026-12-14 08:00").await;
        *alice.work_iq.fails.lock().unwrap() = Some(WorkIqError::new(
            WorkIqErrorKind::Http(403),
            Class::DeniedByPolicy,
            format!("the server answered 403 Forbidden: {QUOTED}"),
            RequestIds::default(),
        ));
        alice.set(Away::Off, false);
        alice.at("2026-12-16 09:00").await;
        assert_eq!(alice.calls().len(), 1);
        let why = "a policy denies the call".to_owned();
        assert_eq!(
            alice.state().last.unwrap().delivery,
            Delivery::Failed { why }
        );
        let logged = alice.logged().join("\n");
        let failed = "couldn't be sent (a policy denies the call)";
        assert!(logged.contains(failed), "{logged}");
        let saved = std::fs::read_to_string(path(&alice.profile)).unwrap();
        assert!(!logged.contains(QUOTED), "{logged}");
        assert!(!saved.contains(QUOTED), "{saved}");

        alice.at("2026-12-16 09:01").await;
        alice.at("2026-12-16 12:00").await;
        assert!(alice.calls().is_empty());
    }

    #[tokio::test]
    async fn a_digest_is_not_sent_when_its_state_cannot_be_saved() {
        for kind in [Kind::Back, Kind::Daily] {
            let mut alice = Alice::new(Some(WorkIqNotices::Mail), Away::On);
            alice.at("2026-12-14 10:00").await;
            match kind {
                Kind::Back => alice.set(Away::Off, false),
                Kind::Daily => alice.set(Away::On, true),
            }

            // The state is readable, but the longer name for an atomic write won't fit.
            let before = alice.state();
            let state_path = alice.profile.dir.join("x".repeat(255));
            std::fs::copy(path(&alice.profile), &state_path).unwrap();
            alice.watcher.state_path = state_path;

            for time in ["2026-12-15 08:30", "2026-12-15 08:31"] {
                alice.at(time).await;
                assert!(mails(&alice.calls()).is_empty(), "{kind:?} at {time}");
                let lines = alice.logged();
                assert!(
                    lines
                        .iter()
                        .any(|line| line.contains("couldn't save the digest state")),
                    "{kind:?} at {time}: {lines:?}"
                );
                assert_eq!(State::load(&alice.watcher.state_path).unwrap(), before);
            }
        }
    }

    /// With `away auto`, a read of the automatic replies too old to hold, as after the agent
    /// slept or was off, is no return: the digest waits for a read that holds.
    #[tokio::test]
    async fn a_stale_read_of_the_automatic_replies_is_no_return() {
        let mut alice = Alice::new(Some(WorkIqNotices::Mail), Away::Auto);
        let away_path = away::path(&alice.profile);
        let mut state = away::State::default();
        state.record(utc("2026-12-14 08:00"), Ok(away::Replies::AlwaysEnabled));
        state.save(&away_path).unwrap();
        alice.at("2026-12-14 08:10").await;
        assert_eq!(alice.state().away_since, Some(utc("2026-12-14 08:10")));

        alice.at("2026-12-14 12:00").await;
        assert!(alice.calls().is_empty());
        assert_eq!(alice.state().away_since, Some(utc("2026-12-14 08:10")));

        state.record(utc("2026-12-14 12:05"), Ok(away::Replies::Disabled));
        state.save(&away_path).unwrap();
        alice.at("2026-12-14 12:06").await;
        assert_eq!(alice.calls().len(), 1);
        assert_eq!(alice.state().away_since, None);
    }

    /// The bodies of the digests by mail in `calls`.
    fn mails(calls: &[(String, Value)]) -> Vec<String> {
        calls
            .iter()
            .filter(|(tool, _)| tool == "do_action")
            .map(|(_, arguments)| arguments["jsonBody"]["message"]["body"]["content"].clone())
            .map(|body| body.as_str().unwrap().to_owned())
            .collect()
    }

    /// How many reads of the mailbox settings `calls` has.
    fn fetches(calls: &[(String, Value)]) -> usize {
        calls.iter().filter(|(tool, _)| tool == "fetch").count()
    }

    /// With `digest daily on`, a digest also goes each working day at the start of the
    /// owner's working hours (read from their mailbox settings once a day) while they are
    /// away: not on the day the period started after they did, nor before they start, nor
    /// twice a day, nor at the weekend. Each covers the time since the one before, with every
    /// message still waiting since the period started; the one when they are back covers it
    /// all.
    #[tokio::test]
    async fn the_daily_digest_goes_each_working_morning_while_away() {
        let mut alice = Alice::new(Some(WorkIqNotices::Mail), Away::On);
        alice.set(Away::On, true);
        let adele = "Adele Vance <adele@contoso.com>";
        alice.at("2026-12-14 10:00").await;
        alice.at("2026-12-14 10:01").await;
        let calls = alice.calls();
        assert_eq!((fetches(&calls), mails(&calls).len()), (1, 0));
        alice.asked(
            adele,
            "Monday's question?",
            "2026-12-14 12:00",
            Decision::Answer,
        );
        alice.asked(adele, "Call me?", "2026-12-14 12:30", Decision::TakeMessage);

        alice.at("2026-12-15 08:29").await;
        assert!(mails(&alice.calls()).is_empty());
        alice.at("2026-12-15 08:30").await;
        let tuesday = mails(&alice.calls());
        assert_eq!(tuesday.len(), 1);
        let period = "from Mon 2026-12-14 11:00 to Tue 2026-12-15 09:30";
        assert!(tuesday[0].contains(period), "{}", tuesday[0]);
        assert!(tuesday[0].contains("Monday's question?"), "{}", tuesday[0]);
        let last = alice.state().last.unwrap();
        assert_eq!((last.kind, last.delivery), (Kind::Daily, Delivery::Mail));
        let at_send = alice.state_at_send();
        assert_eq!(at_send.daily_at, Some(utc("2026-12-15 08:30")));
        at_send.save(&path(&alice.profile)).unwrap();
        alice.at("2026-12-15 08:31").await;
        alice.at("2026-12-15 16:00").await;
        let calls = alice.calls();
        assert_eq!((fetches(&calls), mails(&calls).len()), (1, 0));

        alice.at("2026-12-16 08:30").await;
        let wednesday = mails(&alice.calls());
        assert_eq!(wednesday.len(), 1);
        let text = &wednesday[0];
        assert!(text.contains("from Tue 2026-12-15 09:30"), "{text}");
        assert!(!text.contains("Monday's question?"), "{text}");
        assert!(text.contains("\"Call me?\""), "{text}");

        alice.at("2026-12-19 08:30").await;
        alice.at("2026-12-19 12:00").await;
        assert!(mails(&alice.calls()).is_empty());

        alice.set(Away::Off, true);
        alice.at("2026-12-19 12:01").await;
        let back = mails(&alice.calls());
        assert_eq!(back.len(), 1);
        assert!(back[0].contains("from Mon 2026-12-14 11:00"), "{}", back[0]);
        assert!(back[0].contains("Monday's question?"), "{}", back[0]);
        let state = alice.state();
        assert_eq!(state.daily_at, None);
        assert_eq!(state.last.unwrap().kind, Kind::Back);
    }

    /// When the working hours can't be read, the daily digest goes at 08:00 Monday to
    /// Friday; the log says why once, never what Work IQ sent, and the read is tried again an
    /// hour later.
    #[tokio::test]
    async fn without_working_hours_the_daily_digest_goes_at_eight() {
        let mut alice = Alice::new(Some(WorkIqNotices::Mail), Away::On);
        alice.set(Away::On, true);
        *alice.work_iq.mailbox.lock().unwrap() = json!({ "results": [{
            "statusCode": 200,
            "data": {
                "automaticRepliesSetting": { "internalReplyMessage": "INTERNAL-TEXT" },
                "workingHours": {},
            },
        }]});
        alice.at("2026-12-14 10:00").await;
        alice.at("2026-12-14 10:30").await;
        alice.at("2026-12-14 11:00").await;
        alice.at("2026-12-14 11:30").await;
        assert_eq!(fetches(&alice.calls()), 2);
        let logged = alice.logged();
        assert_eq!(logged.len(), 1, "{logged:?}");
        assert!(
            logged[0].contains("couldn't read your working hours"),
            "{}",
            logged[0]
        );
        assert!(!logged[0].contains("INTERNAL-TEXT"), "{}", logged[0]);

        alice.at("2026-12-15 06:59").await;
        assert!(mails(&alice.calls()).is_empty());
        alice.at("2026-12-15 07:00").await;
        assert_eq!(mails(&alice.calls()).len(), 1);
    }
}
